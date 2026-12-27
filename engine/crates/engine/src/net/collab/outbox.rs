// SPDX-License-Identifier: GPL-3.0-or-later

//! What the windows here ask of a show at another computer, on its way there. Nothing is ever
//! sent twice: a message is on its way until its answer comes or the link ends, and then whoever
//! asked is told that it was not sent, or that nobody knows whether it was done.
//!
//! Messages go in the order they were asked for, but for stops: those go ahead of everything
//! that waits here, between the parts of a long message if need be, and call off the starts
//! asked for before them, by the rule the show computer has too (`control::guests::stops`). Of a
//! batch called off so its stops and pauses are left, in its place.

use std::collections::{BTreeMap, VecDeque};

use openlab_core::protocol::{
    ClientMessage, ErrorBody, ErrorCode, Outcome, Request, RequestId, ServerMessage,
    TransportAction, encode_client,
};
use openlab_core::{CueIndex, GuestClass, GuestRefusal, Workspace, message_class, stops_of_batch};
use tokio::time::Instant;

use super::wire::{Cut, End, FromGuest, PART_BYTES, Stream};
use crate::control::guests::stops::{Before, Stopped, answer_in_part, before_stop, may_start};
use crate::control::guests::{Lane, ShowStop};
use crate::control::{ReplyTx, reply};

/// Messages of one queue that wait to be sent; one more is refused.
const MAX_WAITING: usize = 64;
/// Bytes of them.
const MAX_WAITING_BYTES: usize = 8 * 1024 * 1024;
/// First parts of an answer that are passed on: as many as an engine sends.
const MAX_PARTIALS: u32 = 32;
/// The longest of them; a window may miss any.
const MAX_PARTIAL: usize = 4 * 1024 * 1024;
/// The longest answer that is passed on, in bytes: a waveform of every column and channel, a list
/// of files (core `MAX_SHOW_FILES_BYTES`, written out as JSON), and anything else. Answers wait for a window without a limit of their own.
const MAX_WAVEFORM: usize = 16 * 1024 * 1024;
const MAX_LIST: usize = 4 * 1024 * 1024;
const MAX_ANSWER: usize = 64 * 1024;
/// A piece of a cue's picture fits one part.
const MAX_STILL: usize = PART_BYTES;

/// Who asked, and under which id.
pub(super) struct Asked {
    pub id: RequestId,
    pub to: ReplyTx,
}

impl Asked {
    pub(super) fn answer(&self, outcome: Outcome) {
        let id = self.id;
        reply(&self.to, ServerMessage::Result { id, outcome });
    }

    pub(super) fn refuse(&self, code: ErrorCode, why: &str) {
        self.answer(Outcome::Error(ErrorBody::new(code, why)));
    }
}

struct Waiting {
    /// Its id on the link, and its place among all that was asked for.
    ticket: u64,
    lane: Lane,
    /// What it is, if it is a transport action.
    action: Option<TransportAction>,
    /// It only reads the show, or saves it.
    read: bool,
    /// When it was asked for.
    at: Instant,
    message: Cut,
    length: usize,
    asked: Vec<Asked>,
    /// The starts of this batch were called off: these are its stops and pauses.
    stops_left: bool,
}

impl Waiting {
    /// Calls off the starts of a batch and leaves its stops and pauses, to be sent from the
    /// beginning. `false`: it has none.
    fn keep_stops(&mut self) -> bool {
        let Some(action) = self.action.as_ref().and_then(stops_of_batch) else {
            return false;
        };
        let message = ClientMessage::Transport {
            id: RequestId(self.ticket),
            action: action.clone(),
        };
        let Ok(text) = encode_client(&message) else {
            return false;
        };
        self.lane = Lane::of(&message);
        self.action = Some(action);
        self.length = text.len();
        self.message = Cut::new(text);
        self.stops_left = true;
        true
    }

    fn refuse(&self, code: ErrorCode, why: &str) {
        for asked in &self.asked {
            asked.refuse(code, why);
        }
    }

    fn call_off(&self) {
        self.refuse(
            ErrorCode::CommandRefused,
            "it was still waiting when it was stopped",
        );
    }

    fn show_stop(&self) -> Option<ShowStop> {
        ShowStop::of_action(self.action.as_ref()?)
    }

    /// What it is to a stop asked for after it; `None`: it is no transport action.
    fn before(&self, stopped: &Stopped<'_>) -> Option<Before> {
        Some(before_stop(self.action.as_ref()?, stopped))
    }

    fn starts(&self) -> bool {
        self.action.as_ref().is_some_and(may_start)
    }
}

#[derive(Default)]
pub(super) struct Outbox {
    last_ticket: u64,
    /// Stops, and starts asked for before one that are made first.
    stops: VecDeque<Waiting>,
    /// Edits and starts.
    ordered: VecDeque<Waiting>,
    /// Reads and saves: each waits for what of `ordered` was asked for before it, and holds
    /// nothing up.
    reads: VecDeque<Waiting>,
    /// Bytes in the three.
    bytes: usize,
    /// The message of each stream whose parts are being sent.
    urgent: Option<Waiting>,
    begun: Option<Waiting>,
    /// The show computer has parts of a message that was called off.
    take_back: bool,
    sent: BTreeMap<u64, Sent>,
}

/// A message sent whole and not answered.
struct Sent {
    lane: Lane,
    asked: Vec<Asked>,
    /// It was what is left of a batch whose starts were called off.
    stops_left: bool,
    /// The first parts of its answer that came.
    partials: u32,
}

impl Sent {
    fn longest_answer(&self) -> usize {
        match self.lane {
            Lane::Waveform => MAX_WAVEFORM,
            Lane::List => MAX_LIST,
            Lane::Still => MAX_STILL,
            Lane::Stop | Lane::Start | Lane::Selection | Lane::Other => MAX_ANSWER,
        }
    }
}

/// `message` with the id the link knows it by. `None`: it is not one that crosses it.
fn with_id(message: ClientMessage, id: RequestId) -> Option<ClientMessage> {
    Some(match message {
        ClientMessage::Command {
            command, coalesce, ..
        } => ClientMessage::Command {
            id,
            command,
            coalesce,
        },
        ClientMessage::Transport { action, .. } => ClientMessage::Transport { id, action },
        ClientMessage::Undo { .. } => ClientMessage::Undo { id },
        ClientMessage::Redo { .. } => ClientMessage::Redo { id },
        ClientMessage::Request { request, .. } => ClientMessage::Request { id, request },
        ClientMessage::Hello { .. }
        | ClientMessage::Close { .. }
        | ClientMessage::Panic { .. }
        | ClientMessage::Hotkey { .. }
        | ClientMessage::Goodbye { .. } => return None,
    })
}

impl Outbox {
    /// Asks for the whole show, for nobody here.
    pub(super) fn ask_snapshot(&mut self, now: Instant) {
        let request = Request::Snapshot;
        let message = ClientMessage::Request {
            id: RequestId(0),
            request,
        };
        if let Ok(waiting) = self.waiting(message, Vec::new(), now) {
            self.reads.push_back(waiting);
            self.count_bytes();
        }
    }

    /// Takes in what a window asked for at `at`; `show`: the show as it is known here. It is
    /// answered at once if it cannot be sent.
    pub(super) fn ask(
        &mut self,
        message: ClientMessage,
        asked: Asked,
        at: Instant,
        (show, index): (&Workspace, &CueIndex),
    ) {
        // One whose release starts its cue again is no stop.
        let starts = message_class(&message, show) == GuestClass::Run;
        let waiting = match self.waiting(message, vec![asked], at) {
            Ok(waiting) => waiting,
            Err((asked, error)) => {
                for asked in asked {
                    asked.answer(Outcome::Error(error.clone()));
                }
                return;
            }
        };
        if let Some(stop) = waiting.show_stop() {
            return self.ask_show_stop(stop, waiting);
        }
        let stop = waiting.lane == Lane::Stop && !starts;
        let queue = match waiting.read {
            _ if stop => &mut self.stops,
            true => &mut self.reads,
            false => &mut self.ordered,
        };
        let bytes = self.bytes.saturating_add(waiting.length);
        if queue.len() >= MAX_WAITING || bytes > MAX_WAITING_BYTES {
            let why = "too many messages are waiting for the show computer";
            return waiting.refuse(ErrorCode::CommandRefused, why);
        }
        if stop {
            self.starts_before(&waiting, index);
            self.stops.push_back(waiting);
        } else {
            queue.push_back(waiting);
        }
        self.count_bytes();
    }

    fn count_bytes(&mut self) {
        let queues = (self.stops.iter()).chain(&self.ordered).chain(&self.reads);
        self.bytes = queues.map(|w| w.length).sum();
    }

    fn waiting(
        &mut self,
        message: ClientMessage,
        asked: Vec<Asked>,
        at: Instant,
    ) -> Result<Waiting, (Vec<Asked>, ErrorBody)> {
        self.last_ticket += 1;
        let ticket = self.last_ticket;
        let lane = Lane::of(&message);
        let action = match &message {
            ClientMessage::Transport { action, .. } => Some(action.clone()),
            _ => None,
        };
        let Some(message) = with_id(message, RequestId(ticket)) else {
            return Err((asked, GuestRefusal::HostOnly.into()));
        };
        // Written again, damaged effects would no longer show, and the show computer would take the
        // rest of them for all there is; no number that is not finite is sent.
        if let ClientMessage::Command { command, .. } = &message
            && let Some(e) = command.damaged_values()
        {
            let error = ErrorBody::new(ErrorCode::CommandRefused, e.to_string());
            return Err((asked, error));
        }
        let text = match encode_client(&message) {
            Ok(text) => text,
            Err(e) => {
                let error = ErrorBody::new(ErrorCode::BadRequest, e.to_string());
                return Err((asked, error));
            }
        };
        Ok(Waiting {
            ticket,
            lane,
            action,
            read: matches!(message, ClientMessage::Request { .. }),
            at,
            length: text.len(),
            message: Cut::new(text),
            asked,
            stops_left: false,
        })
    }

    /// A stop of the whole show goes ahead of everything, calls off every start that was not
    /// sent, and is refused for no limit.
    fn ask_show_stop(&mut self, stop: ShowStop, waiting: Waiting) {
        // What is only paused can still be stopped. After any other nothing is left to stop.
        let keep = stop == ShowStop::PauseAll;
        let off = |w: &Waiting| w.starts() || (w.stops_left && !keep);
        call_off(&mut self.stops, off, keep);
        call_off(&mut self.ordered, off, keep);
        self.take_back_if(off, keep);
        let same = |w: &&mut Waiting| w.show_stop().is_some_and(|s| s.same_as(stop));
        if self.stops.iter_mut().filter(same).count() < stop.most() {
            let others = self.stops.iter().take_while(|w| w.show_stop().is_some());
            let at = others.count();
            self.stops.insert(at, waiting);
        } else if let Some(last) = self.stops.iter_mut().rfind(same) {
            // One more does nothing the others will not have done.
            if last.asked.len() < MAX_WAITING {
                last.asked.extend(waiting.asked);
            } else {
                let why = "the same stop is on its way already";
                waiting.refuse(ErrorCode::OutcomeUnknown, why);
            }
        }
        self.count_bytes();
    }

    /// Makes the GOs asked for before `stop` go first if no edit is ahead of them, and calls off
    /// the other starts it may be meant for, but for what a batch of them stops or pauses.
    fn starts_before(&mut self, stop: &Waiting, index: &CueIndex) {
        let Some(action) = &stop.action else {
            return;
        };
        let stopped = Stopped::by(action, index);
        let is = |w: &Waiting, what| w.before(&stopped) == Some(what);
        let meant = |w: &Waiting| is(w, Before::Meant);
        call_off(&mut self.stops, meant, true);
        call_off(&mut self.ordered, meant, true);
        self.take_back_if(|w| meant(w) || is(w, Before::Unnamed), true);
        if self.begun.as_ref().is_none_or(|w| w.action.is_some()) {
            let no_edit = self.ordered.iter().take_while(|w| w.action.is_some());
            let free = no_edit.collect::<Vec<_>>();
            let last = free.iter().rposition(|w| is(w, Before::Unnamed));
            let first = self.ordered.drain(..last.map_or(0, |last| last + 1));
            self.stops.extend(first);
        }
        call_off(&mut self.ordered, |w| is(w, Before::Unnamed), true);
    }

    /// Calls off the message whose parts are being sent, if `which` says so. `keep`: what stops or
    /// pauses in a batch is the next to be sent.
    fn take_back_if(&mut self, which: impl Fn(&Waiting) -> bool, keep: bool) {
        if let Some(mut waiting) = self.begun.take_if(|w| which(w)) {
            self.take_back = true;
            if keep && waiting.keep_stops() {
                self.ordered.push_front(waiting);
            } else {
                waiting.call_off();
            }
        }
    }

    /// The next part to send, if any may go now. `date`: a time here, on the show computer's
    /// clock.
    pub(super) fn next_part(&mut self, date: impl Fn(Instant) -> Option<u64>) -> Option<FromGuest> {
        if self.urgent.is_none()
            && let Some(next) = self.stops.pop_front()
        {
            self.urgent = Some(next);
            self.count_bytes();
        }
        if self.urgent.is_none() && std::mem::take(&mut self.take_back) {
            return Some(FromGuest::Part {
                stream: Stream::Ordered,
                end: End::TakenBack,
                sent: None,
                bytes: Vec::new(),
            });
        }
        if self.urgent.is_none() && self.begun.is_none() {
            self.begun = self.next_in_order();
        }
        let (stream, place) = match &self.urgent {
            Some(_) => (Stream::Urgent, &mut self.urgent),
            None => (Stream::Ordered, &mut self.begun),
        };
        let waiting = place.as_mut()?;
        let (end, bytes) = waiting.message.next_part();
        let sent = date(waiting.at);
        if end == End::Whole
            && let Some(whole) = place.take()
        {
            let sent = Sent {
                lane: whole.lane,
                asked: whole.asked,
                stops_left: whole.stops_left,
                partials: 0,
            };
            self.sent.insert(whole.ticket, sent);
        }
        Some(FromGuest::Part {
            stream,
            end,
            sent,
            bytes,
        })
    }

    /// The first message the show computer has room for: past a number it has not answered it
    /// would refuse the next.
    fn next_in_order(&mut self) -> Option<Waiting> {
        let sent = &self.sent;
        let room =
            |w: &Waiting| sent.values().filter(|s| s.lane == w.lane).count() < w.lane.limit();
        let first = self.ordered.front().map_or(u64::MAX, |w| w.ticket);
        let read = self.reads.iter().position(|w| w.ticket < first && room(w));
        let next = match read {
            Some(read) => self.reads.remove(read),
            None if self.ordered.front().is_some_and(room) => self.ordered.pop_front(),
            None => None,
        };
        self.count_bytes();
        next
    }

    /// The show computer's answer, `length` long on the wire: told to whoever asked. One too long
    /// for what was asked is no answer any engine gives, and nothing is known of it.
    pub(super) fn answered(&mut self, ticket: RequestId, outcome: &Outcome, length: usize) {
        let Some(sent) = self.sent.remove(&ticket.0) else {
            return;
        };
        for asked in &sent.asked {
            if length <= sent.longest_answer() {
                asked.answer(match sent.stops_left {
                    true => answer_in_part(outcome.clone()),
                    false => outcome.clone(),
                });
            } else {
                let why = "the show computer's answer cannot be read";
                asked.refuse(ErrorCode::OutcomeUnknown, why);
            }
        }
    }

    /// Whoever is to be sent the first part of an answer, `length` long.
    pub(super) fn partial(&mut self, ticket: RequestId, length: usize) -> &[Asked] {
        let Some(sent) = self.sent.get_mut(&ticket.0) else {
            return &[];
        };
        sent.partials = sent.partials.saturating_add(1);
        if sent.partials > MAX_PARTIALS || length > MAX_PARTIAL {
            return &[];
        }
        &sent.asked
    }

    /// The link is gone: everyone who waits is told what became of what they asked for. The next
    /// link starts with none of it.
    pub(super) fn fail(&mut self) {
        let before = std::mem::take(self);
        self.last_ticket = before.last_ticket;
        for sent in before.sent.values() {
            for asked in &sent.asked {
                asked.refuse(
                    ErrorCode::OutcomeUnknown,
                    "the link to the show computer dropped before it answered",
                );
            }
        }
        let unsent = (before.stops.iter())
            .chain(&before.urgent)
            .chain(&before.begun)
            .chain(&before.ordered)
            .chain(&before.reads);
        for waiting in unsent {
            waiting.refuse(ErrorCode::HostUnreachable, NOT_SENT);
        }
    }
}

/// Why what is asked of a show whose link is down is refused.
pub(super) const NOT_SENT: &str = "the show computer cannot be reached: this was not sent";

/// Answers and takes out what `which` says. `keep`: what stops or pauses in a batch stays.
fn call_off(queue: &mut VecDeque<Waiting>, which: impl Fn(&Waiting) -> bool, keep: bool) {
    queue.retain_mut(|w| {
        let off = which(w) && !(keep && w.keep_stops());
        if off {
            w.call_off();
        }
        !off
    });
}

#[cfg(test)]
mod tests;
