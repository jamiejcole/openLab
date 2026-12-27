// SPDX-License-Identifier: GPL-3.0-or-later

//! A joined computer's link, on the show computer: the pings that keep it, and the show between
//! the guest and its place at it (`control::guests`). What the guest sends goes to its
//! [`GuestLine`], which is dropped with the link; what it is sent comes from its [`GuestFeed`]
//! and the broadcasts, in the order an app here is sent them ([`Order`]).

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use openlab_core::CollabKey;
use openlab_core::protocol::{
    ClientMessage, OkBody, Outcome, RemoteEnd, Request, RequestId, ResultData, ServerMessage,
    decode_client, encode_server,
};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, sleep_until};

use super::broadcasts::{Broadcasts, Subscription};
use super::link::LinkError;
use super::listener::ListenerConfig;
use super::wire::{Bye, Cut, End, FromGuest, FromHost, Parts, Stream, WireError};
use super::wires::{Moved, Wires};
use crate::control::Outgoing;
use crate::control::guests::{
    GuestDoor, GuestFeed, GuestLine, GuestNotice, GuestOutput, JoinAnswer, JoinRequest, Joining,
};
use crate::net::hub::Kind;
use crate::net::liveness::Liveness;
use crate::net::order::Order;

/// How long a `result` waits for the `model_changed` that precedes it.
const REVISION_WAIT: Duration = Duration::from_secs(2);
/// Refusals and small frames a guest has not read yet; one that sends on and reads nothing is cut
/// off.
const MAX_UNREAD: usize = 64;
/// The id of the answer to a guest's `Join`, which has none.
const JOIN_ID: RequestId = RequestId(0);

/// Where a joined computer's messages go and what it is sent.
#[derive(Clone)]
pub struct Shows {
    pub door: GuestDoor,
    pub broadcasts: Broadcasts,
}

/// The computer at the other end.
pub(super) struct Who {
    pub key: CollabKey,
    pub name: String,
    pub from: IpAddr,
}

/// Why a link is over: for the log, and what the guest is still told.
pub(super) struct Over {
    pub why: String,
    pub farewell: Farewell,
}

pub(super) enum Farewell {
    /// It is gone, or not worth a word.
    None,
    /// What it was sent still has to arrive.
    Close,
    Bye(Bye),
}

impl Over {
    fn because(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            farewell: Farewell::None,
        }
    }
}

impl From<LinkError> for Over {
    fn from(error: LinkError) -> Self {
        Self::because(error.to_string())
    }
}

impl From<WireError> for Over {
    fn from(error: WireError) -> Self {
        LinkError::from(error).into()
    }
}

/// A guest's place at a show.
struct Place {
    line: GuestLine,
    feed: GuestFeed,
    broadcasts: Subscription,
    order: Order,
    /// Its `snapshot` requests without a `result` yet. Broadcasts wait meanwhile: one made after
    /// the snapshot was taken must not reach the guest before it.
    snapshots: Vec<RequestId>,
    /// It was sent a snapshot: what comes before the first means nothing to it.
    started: bool,
}

enum At {
    /// It has not asked for a show.
    Door,
    Asking(Joining),
    Show(Box<Place>),
    /// It got no place: the link ends once it was told.
    Turned,
}

struct Session<'a> {
    config: &'a ListenerConfig,
    who: &'a Who,
    at: At,
    /// Frames that go between the parts of a message.
    small: VecDeque<Vec<u8>>,
    /// Answers that need no order, before what comes from the show.
    answers: VecDeque<ServerMessage>,
    /// The message being sent.
    sending: Option<Cut>,
    ordered: Parts,
    urgent: Parts,
    ping: Interval,
    liveness: Liveness,
    sent: u64,
    answered: u64,
}

/// Runs an accepted link until it ends.
pub(super) async fn run(wires: &mut Wires, config: &ListenerConfig, who: &Who) -> Over {
    let mut ping = interval_at(Instant::now() + config.ping_interval, config.ping_interval);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut session = Session {
        config,
        who,
        at: At::Door,
        small: VecDeque::new(),
        answers: VecDeque::new(),
        sending: None,
        ordered: Parts::of_guest(),
        urgent: Parts::of_guest(),
        ping,
        liveness: Liveness::new(config.ping_interval, config.dead_after),
        sent: 0,
        answered: 0,
    };
    loop {
        if let Err(over) = session.turn(wires).await {
            return over;
        }
    }
}

/// What woke a turn.
enum Woke {
    Ping,
    Moved(Moved),
    Answer(JoinAnswer),
    /// Its operator is asked first.
    Asked,
    Given(Option<GuestOutput>),
    Broadcast(Arc<Outgoing>),
    Late,
}

impl Session<'_> {
    async fn turn(&mut self, wires: &mut Wires) -> Result<(), Over> {
        if wires.room()
            && let Some(frame) = self.next_frame()?
        {
            wires.put(frame);
        }
        // The next message is taken only once the one before is on its way, so what a slow guest
        // is behind with waits in its bounded queues.
        let free = self.sending.is_none() && self.answers.is_empty();
        if matches!(self.at, At::Turned) && free && wires.idle() {
            return Err(Over {
                why: "it got no place at a show".into(),
                farewell: Farewell::Close,
            });
        }
        let woke = match &mut self.at {
            At::Door | At::Turned => tokio::select! {
                _ = self.ping.tick() => Woke::Ping,
                moved = wires.next() => Woke::Moved(moved?),
            },
            At::Asking(joining) => tokio::select! {
                _ = self.ping.tick() => Woke::Ping,
                moved = wires.next() => Woke::Moved(moved?),
                Ok(()) = &mut joining.asked, if !joining.asked.is_terminated() => Woke::Asked,
                answer = &mut joining.answer => match answer {
                    Ok(answer) => Woke::Answer(answer),
                    Err(_) => return Err(stopping()),
                },
            },
            At::Show(place) => {
                let held = place
                    .order
                    .deadline()
                    .filter(|_| place.snapshots.is_empty());
                let current = place.started && place.snapshots.is_empty();
                tokio::select! {
                    _ = self.ping.tick() => Woke::Ping,
                    moved = wires.next() => Woke::Moved(moved?),
                    given = place.feed.next(), if free => Woke::Given(given),
                    out = place.broadcasts.next(free && current) => match out {
                        Some(out) => Woke::Broadcast(out),
                        None => return Err(Over::because("it did not keep up with the show")),
                    },
                    () = sleep_until(held.unwrap_or_else(Instant::now)), if free && held.is_some() => {
                        Woke::Late
                    }
                }
            }
        };
        match woke {
            Woke::Ping => self.ping(),
            Woke::Moved(Moved::Room) => Ok(()),
            Woke::Moved(Moved::Heard(body)) => self.heard(&body),
            Woke::Answer(answer) => self.placed(answer),
            Woke::Asked => {
                self.small.push_back(FromHost::Asked.encode());
                Ok(())
            }
            Woke::Given(given) => self.given(given),
            Woke::Broadcast(out) => {
                self.broadcast(&out);
                Ok(())
            }
            Woke::Late => {
                self.release(true);
                Ok(())
            }
        }
    }

    /// The next frame to send, if any.
    fn next_frame(&mut self) -> Result<Option<Vec<u8>>, Over> {
        if let Some(frame) = self.small.pop_front() {
            return Ok(Some(frame));
        }
        if self.sending.is_none()
            && let Some(message) = self.answers.pop_front()
        {
            // One too long for the wire leaves the guest with a show that is not the one here.
            let text = encode_server(&message)
                .map_err(|_| Over::because("a message for it is too long to send"))?;
            self.sending = Some(Cut::new(text));
        }
        let Some(cut) = &mut self.sending else {
            return Ok(None);
        };
        let (end, bytes) = cut.next_part();
        if end != End::More {
            self.sending = None;
        }
        Ok(Some(FromHost::Part { end, bytes }.encode()))
    }

    fn ping(&mut self) -> Result<(), Over> {
        if matches!(self.at, At::Door) && self.sent > 0 && self.config.shows.is_some() {
            return Err(Over::because("it asked for no show"));
        }
        if !self.liveness.ping_due() {
            let left = self.liveness.unanswered();
            return Err(Over::because(format!("it left {left} pings unanswered")));
        }
        self.sent += 1;
        let clock_ms = u64::try_from((self.config.clock)().as_millis()).unwrap_or(u64::MAX);
        self.small.push_back(
            FromHost::Ping {
                seq: self.sent,
                clock_ms,
            }
            .encode(),
        );
        Ok(())
    }

    fn heard(&mut self, body: &[u8]) -> Result<(), Over> {
        match (FromGuest::decode(body)?, &mut self.at) {
            // Each ping is answered once: a flood of answers is not an answer.
            (FromGuest::Pong { seq }, _) if seq > self.answered && seq <= self.sent => {
                self.answered = seq;
                self.liveness.heard();
                Ok(())
            }
            (FromGuest::Bye, _) => Err(Over::because("it disconnected")),
            (FromGuest::Join { workspace }, at @ At::Door) => {
                let Some(shows) = &self.config.shows else {
                    return Err(out_of_turn());
                };
                *at = At::Asking(shows.door.join(JoinRequest {
                    key: self.who.key.clone(),
                    name: self.who.name.clone(),
                    address: self.who.from.to_string(),
                    workspace,
                }));
                Ok(())
            }
            (
                FromGuest::Part {
                    stream,
                    end,
                    sent,
                    bytes,
                },
                At::Show(_),
            ) => {
                let parts = match stream {
                    Stream::Ordered => &mut self.ordered,
                    Stream::Urgent => &mut self.urgent,
                };
                match parts.add(end, &bytes)? {
                    Some(text) => self.asked(&text, sent),
                    None => Ok(()),
                }
            }
            _ => Err(out_of_turn()),
        }
    }

    /// The guest sent a whole message. Its engine checked it already, so one that cannot be read
    /// ends the link.
    fn asked(&mut self, text: &str, sent: Option<u64>) -> Result<(), Over> {
        let At::Show(place) = &mut self.at else {
            return Err(out_of_turn());
        };
        let message = decode_client(text).map_err(|_| Over::from(WireError::Message))?;
        let snapshot = match &message {
            ClientMessage::Request {
                id,
                request: Request::Snapshot,
            } => Some(*id),
            _ => None,
        };
        place.snapshots.extend(snapshot);
        if let Err(refused) = place.line.send(message, sent) {
            if snapshot.is_some() {
                place.snapshots.pop();
            }
            if self.answers.len() >= MAX_UNREAD {
                return Err(Over::because("it sends on and reads no answer"));
            }
            self.answers.push_back(refused);
        }
        Ok(())
    }

    /// The control loop's answer to its `Join`.
    fn placed(&mut self, answer: JoinAnswer) -> Result<(), Over> {
        let (at, outcome) = match answer {
            JoinAnswer::Joined(line, feed, rights) => {
                let Some(shows) = &self.config.shows else {
                    return Err(out_of_turn());
                };
                // Small frames go before answers: it has its rights before it has the show, and never
                // takes itself for a new guest with View alone.
                self.small.push_back(FromHost::Rights(rights).encode());
                // From before its first snapshot is asked for, so nothing in between is missed.
                let broadcasts = shows.broadcasts.subscribe(feed.doc());
                let place = Place {
                    line,
                    feed,
                    broadcasts,
                    order: Order::default(),
                    snapshots: Vec::new(),
                    started: false,
                };
                (At::Show(Box::new(place)), Outcome::Ok(OkBody::default()))
            }
            JoinAnswer::Shows(shows) => {
                let data = Some(ResultData::SharedShows { shows });
                let revision = None;
                (At::Turned, Outcome::Ok(OkBody { revision, data }))
            }
            JoinAnswer::Refused(error) => (At::Turned, Outcome::Error(error)),
        };
        self.at = at;
        self.answers.push_back(ServerMessage::Result {
            id: JOIN_ID,
            outcome,
        });
        // With the time here, by which it dates what it sends from now on.
        self.ping()
    }

    /// From the guest's feed: its answers in order, then notices.
    fn given(&mut self, given: Option<GuestOutput>) -> Result<(), Over> {
        let message = match given {
            None => return Err(stopping()),
            Some(GuestOutput::Notice(GuestNotice::Rights(rights))) => {
                self.small.push_back(FromHost::Rights(rights).encode());
                return Ok(());
            }
            Some(GuestOutput::Notice(GuestNotice::Ended(end))) => {
                let (bye, why) = match end {
                    RemoteEnd::ShowClosed => (Bye::ShowClosed, "the show was closed"),
                    RemoteEnd::Forgotten => (Bye::Forgotten, "it was forgotten"),
                    // The others are a guest's own findings.
                    _ => (Bye::AccessEnded, "it may not see the show any more"),
                };
                return Err(Over {
                    why: why.to_owned(),
                    farewell: Farewell::Bye(bye),
                });
            }
            Some(GuestOutput::Message(message)) => *message,
        };
        let At::Show(place) = &mut self.at else {
            return Ok(());
        };
        match &message {
            ServerMessage::Snapshot { snapshot } => {
                place.started = true;
                place.order.restart(snapshot.revision, snapshot.runtime_seq);
                self.answers.push_back(message);
                self.release(false);
            }
            ServerMessage::Result { id, .. } => {
                if let Some(i) = place.snapshots.iter().position(|waits| waits == id) {
                    place.snapshots.swap_remove(i);
                }
                let deadline = Instant::now() + REVISION_WAIT;
                self.answers.extend(place.order.hold(message, deadline));
            }
            _ => self.answers.push_back(message),
        }
        Ok(())
    }

    fn broadcast(&mut self, out: &Outgoing) {
        let At::Show(place) = &mut self.at else {
            return;
        };
        let kind = Kind::of(&out.message);
        // The feed says that it is over, and why.
        if kind == Kind::Closed || !place.order.admit(kind) {
            return;
        }
        self.answers.extend(place.feed.broadcast(out));
        if matches!(kind, Kind::Revision(_) | Kind::Snapshot { .. }) {
            self.release(false);
        }
    }

    /// Sends the held results whose `model_changed` was sent; `late`: also those that waited
    /// long enough for one that was lost.
    fn release(&mut self, late: bool) {
        let At::Show(place) = &mut self.at else {
            return;
        };
        let late = late.then(Instant::now);
        while let Some(result) = place.order.release(late) {
            self.answers.push_back(result);
        }
    }
}

fn out_of_turn() -> Over {
    Over::because("it sent something out of turn")
}

fn stopping() -> Over {
    Over {
        why: "the engine is stopping".into(),
        farewell: Farewell::Bye(Bye::Off),
    }
}
