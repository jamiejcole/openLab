// SPDX-License-Identifier: GPL-3.0-or-later

//! What a wake does of what guests sent, and in which order.
//!
//! What a guest sends takes effect in the order it was sent, so a cue it disarmed is disarmed
//! when its next GO comes. Two things leave the order:
//! - A stop goes ahead of everything, once, and calls off the guest's starts that were sent
//!   before it, still wait and may be the ones it was meant for ([`before_stop`]). A GO no edit
//!   holds up is made first instead, as it was sent; the stop waits a few wakes for it if this
//!   one can start no more. Of a batch only what starts or loads something, or moves a playhead, is
//!   called off: its stops and pauses keep its place. A panic or another stop of the whole show
//!   waits in no queue at all.
//! - What only reads the show, or saves it, waits for what was sent before it and holds nothing
//!   up behind it.
//!
//! A wake's work is bounded by what it costs: a GO that comes meanwhile waits for it.

use std::cmp::Reverse;
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, ErrorCode, OkBody, Outcome, Request, RequestId, ResultData, ServerMessage,
    TransportAction,
};
use openlab_core::{
    CollabRights, CueId, GuestClass, GuestCx, GuestId, GuestRefusal, MAX_GUEST_EDIT, MediaRef,
    ShowFileKind, admit, edit_cost, may_only_stop, message_class, release_only_stops,
    stops_of_batch,
};

use super::super::docs::folder_of;
use super::super::inbox::{ReplyTx, reply, reply_channel};
use super::super::{Control, Doc, DocId, fail, failed};
use super::seat::{rest_after, stopped_cues};
use super::stops::{Before, Stopped, answer_in_part, before_stop, may_start};
use super::{Checking, GuestMail, HostClock, Listing, Pace, ShowStop};

/// A wake's work for guests ends once it took this long; a piece begun is finished.
const TIME_PER_WAKE: Duration = Duration::from_millis(2);
/// An edit or a read is the dearest piece there is: none begins once the messages of a wake,
/// everybody else's and the guests' own, took this long (the tick's other steps are not counted).
/// It is put off so once, then only [`TIME_PER_WAKE`] counts.
const TIME_BEFORE_WORK: Duration = Duration::from_millis(1);
/// The most of it whatever the clock says: starts and playhead moves, and cues stopped.
const STARTS_PER_WAKE: usize = 4;
const STOPS_PER_WAKE: usize = 1000;
/// Wakes a stop waits at most for the GOs sent before it. One guest has too few under way to need
/// more than one; the rest is for several guests' at once. After it they are called off.
const WAKES_FOR_GOS: u32 = 8;
/// Releases that start their cue again, of one guest, that wait among its starts.
const MAX_RESTARTS: usize = 64;
/// What starting several cues in one message may cost, in cues started while nothing runs: the
/// cues of a batch start on one sample, so it cannot be spread.
const MAX_START_WORK: usize = 250;
/// Between two edits or reads of one person, two saves, and two snapshots.
const WORK_EVERY: Duration = Duration::from_millis(20);
const SAVE_EVERY: Duration = Duration::from_secs(1);
const SNAPSHOT_EVERY: Duration = Duration::from_secs(5);
/// What one person's edits may write, bytes in a millisecond: everybody is sent it.
const BYTES_PER_MS: usize = 2048;
/// Waveforms being read for guests at once: the reader takes one file at a time, and the show
/// computer's own requests wait in the same queue.
const MAX_WAVEFORM_READS: usize = 2;
/// A look at the disk for an edit's files that takes longer fails the edit.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// Nor is a list of its files waited for longer.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// A message waiting for its turn.
pub(super) struct Waiting {
    /// Its place among everything guests sent.
    pub(super) seq: u64,
    pub(super) message: ClientMessage,
    pub(super) sent: Option<u64>,
    /// The guest is told how it went.
    pub(super) answered: bool,
    /// The starts of this batch were called off: these are its stops and pauses.
    pub(super) stops_left: bool,
    /// Wakes it was the guest's next stop in and was not carried out.
    pub(super) wakes: u32,
}

impl Waiting {
    /// Calls off the starts of a batch and leaves its stops and pauses, in its place. `false`: it
    /// has none.
    pub(super) fn keep_stops(&mut self) -> bool {
        let ClientMessage::Transport { action, .. } = &mut self.message else {
            return false;
        };
        let Some(stops) = stops_of_batch(action) else {
            return false;
        };
        *action = stops;
        self.stops_left = true;
        true
    }
}

/// One wake's work so far.
pub(super) struct Wake<'a> {
    clock: &'a HostClock,
    began: Instant,
    any: bool,
    /// The whole show was stopped, which holds up other work and no stop.
    show_stopped: bool,
    starts: usize,
    /// An edit or a read was done: there is one a wake.
    worked: bool,
    /// What the messages of everybody else took of it.
    others: Duration,
    /// The last wake put an edit or a read off.
    waited: bool,
    /// This one did.
    put_off: bool,
}

impl<'a> Wake<'a> {
    /// `stopped`: when the whole show was stopped ahead of it, whose time counts as this wake's.
    /// `others`: what everybody else's messages took; `waited`: the last wake put work off for them.
    pub(super) fn new(
        clock: &'a HostClock,
        stopped: Option<Instant>,
        others: Duration,
        waited: bool,
    ) -> Self {
        Self {
            clock,
            began: stopped.unwrap_or_else(|| clock.now()),
            any: false,
            show_stopped: stopped.is_some(),
            starts: STARTS_PER_WAKE,
            worked: false,
            others,
            waited,
            put_off: false,
        }
    }

    /// Whether an edit or a read that is due may begin; else it is put off to the next wake.
    fn may_work(&mut self) -> bool {
        let own = match self.any || self.show_stopped {
            true => self.age(),
            false => Duration::ZERO,
        };
        let old = own.saturating_add(self.others);
        self.put_off = !self.waited && old >= TIME_BEFORE_WORK;
        !self.put_off
    }

    /// Whether the next wake is to do an edit or a read whatever everybody else's messages take.
    pub(super) fn puts_off(&self) -> bool {
        self.put_off || (self.waited && !self.worked && self.over())
    }

    /// Whether nothing but a stop is done any more.
    pub(super) fn over(&self) -> bool {
        (self.any || self.show_stopped) && self.late()
    }

    /// Whether no other stop is carried out either: never for a stop of the whole show alone, or
    /// they could keep the stops of cues waiting.
    fn over_for_stops(&self) -> bool {
        self.any && self.late()
    }

    /// Whether anything was done but stops of the whole show.
    pub(super) fn any(&self) -> bool {
        self.any
    }

    fn late(&self) -> bool {
        self.age() >= TIME_PER_WAKE
    }

    fn age(&self) -> Duration {
        self.clock.now().saturating_duration_since(self.began)
    }
}

/// The cues `action` starts, one by one or in a batch.
fn started(action: &TransportAction) -> Vec<CueId> {
    let one = |action: &TransportAction| match action {
        // Letting go of a press ends nothing on the audition outputs.
        TransportAction::Start {
            cue,
            audition: false,
        } => Some(*cue),
        _ => None,
    };
    match action {
        TransportAction::Batch { actions } => actions.iter().filter_map(one).collect(),
        action => one(action).into_iter().collect(),
    }
}

impl Control {
    /// What came from the guests' links. A stop of the whole show is carried out in its place among
    /// all messages; the rest waits for the guests' turn in the tick.
    pub(in super::super) fn guest_mail(&mut self, mail: GuestMail) {
        let GuestMail::ShowStop {
            guest,
            stop,
            seq,
            answer,
        } = mail
        else {
            let place = match &mail {
                GuestMail::Message { guest, seq, .. } => Some((*guest, *seq)),
                _ => None,
            };
            let stopped = &self.eng.stopped_since;
            let guests = &mut self.eng.guests;
            guests.mail(mail);
            if let Some((guest, seq)) = place
                && let Some(seat) = guests.seat(guest)
                && stopped.iter().any(|(doc, _)| *doc == seat.doc)
            {
                seat.stopped_before(seq.saturating_add(1));
            }
            return;
        };
        let Some((config, _)) = &self.eng.guests.config else {
            return;
        };
        let began = config.clock.now();
        self.eng.guests.stopped_from.get_or_insert(began);
        let Some(seat) = self.eng.guests.seat(guest) else {
            return;
        };
        if stop == ShowStop::PauseAll {
            seat.called_off = seat.called_off.max(seq);
        } else {
            seat.stopped_before(seq);
        }
        let message = ClientMessage::Transport {
            id: answer.unwrap_or(RequestId(0)),
            action: stop.action(),
        };
        let (unread, _) = reply_channel();
        let to = answer.is_none().then_some(&unread);
        self.guest_transport(guest, message, u64::MAX, to);
    }

    /// Carries out the stops that wait, each whole and the guests in turn, the one whose stop has
    /// waited longest first: what another guest sends without end keeps none waiting.
    pub(super) fn guest_stops(&mut self, wake: &mut Wake<'_>) {
        let mut left = STOPS_PER_WAKE;
        let mut waiting = self.eng.guests.in_turn(self.eng.guests.turn);
        waiting.sort_by_cached_key(|&guest| {
            let stop = (self.eng.guests.seat(guest)).and_then(|s| s.stops.front());
            Reverse(stop.map_or(0, |s| s.wakes))
        });
        while !waiting.is_empty() && left > 0 && !wake.over_for_stops() {
            waiting.retain(|&guest| {
                if left == 0 || wake.over_for_stops() {
                    return false;
                }
                let Some(cues) = self.next_stop(guest, wake) else {
                    return false;
                };
                wake.any = true;
                left = left.saturating_sub(cues);
                true
            });
        }
        for seat in &mut self.eng.guests.seats {
            if let Some(stop) = seat.stops.front_mut() {
                stop.wakes = stop.wakes.saturating_add(1);
            }
        }
    }

    /// Carries out a guest's next stop: how many cues it names. `None`: none waits, or it
    /// waits for the next wake.
    fn next_stop(&mut self, guest: GuestId, wake: &mut Wake<'_>) -> Option<usize> {
        let seat = self.eng.guests.seat(guest)?;
        let stop = seat.stops.pop_front()?;
        let doc = seat.doc;
        let ClientMessage::Transport { action, .. } = &stop.message else {
            return Some(1);
        };
        let cues = stopped_cues(action);
        let shared = Arc::clone(&seat.shared);
        let begun = || shared.cue_stops.fetch_sub(cues, Ordering::AcqRel);
        let show = self.docs.iter().find(|d| d.id == doc)?;
        if message_class(&stop.message, show.model.ws()) == GuestClass::Run {
            // Letting go of this cue starts it again: no stop, and in its place.
            begun();
            let seat = self.eng.guests.seat(guest)?;
            let release = |w: &&Waiting| matches!(&w.message, ClientMessage::Transport { action, .. } if may_only_stop(action));
            if seat.effects.iter().filter(release).count() < MAX_RESTARTS {
                seat.put_in_order(stop);
            } else if stop.answered
                && let Some((_, id, to)) = self.sender(guest, &stop.message)
            {
                let text = "too many of them wait for the show computer";
                fail(&to, id, ErrorCode::CommandRefused, text);
            }
            return Some(cues);
        }
        if !self.starts_before(guest, doc, &stop, wake) && stop.wakes < WAKES_FOR_GOS {
            // Nothing the guest sent after it overtakes it: this wake starts nothing more.
            self.eng.guests.seat(guest)?.stops.push_front(stop);
            return None;
        }
        begun();
        // The starts sent before it that it may be meant for would come after it.
        for start in self.starts_meant(guest, doc, &stop) {
            self.call_off(guest, &start);
        }
        self.do_transport(guest, stop, wake.clock);
        Some(cues)
    }

    /// Makes the GOs sent before `stop` that no edit holds up, and what is before them, but for
    /// the starts `stop` is meant for: those are called off. `false`: a GO is left, as this wake
    /// can start no more, or has taken its time.
    fn starts_before(
        &mut self,
        guest: GuestId,
        doc: DocId,
        stop: &Waiting,
        wake: &mut Wake<'_>,
    ) -> bool {
        while let Some(first) = self.before_a_go(guest, doc, stop) {
            if first == Before::Meant {
                // The stops left of a batch are then what comes first.
                let start = (self.eng.guests.seat(guest))
                    .and_then(|s| s.effects.pop_front_if(|first| !first.keep_stops()));
                if let Some(start) = start {
                    self.call_off(guest, &start);
                }
            } else if wake.starts == 0 || wake.over_for_stops() || self.is_asked(doc) {
                return false;
            } else {
                wake.starts -= 1;
                wake.any = true;
                self.ordered_transport(guest, wake.clock);
            }
        }
        true
    }

    /// What the first waiting action is to `stop`, sent after it. `None`: no GO sent before
    /// `stop` waits with no edit ahead of it.
    fn before_a_go(&mut self, guest: GuestId, doc: DocId, stop: &Waiting) -> Option<Before> {
        let show = self.docs.iter().find(|d| d.id == doc)?;
        let ClientMessage::Transport { action, .. } = &stop.message else {
            return None;
        };
        let stopped = Stopped::by(action, show.media.index());
        let seat = self.eng.guests.seat(guest)?;
        let before: Vec<Before> = (seat.effects.iter())
            .take_while(|w| w.seq < stop.seq)
            .map_while(|w| match &w.message {
                ClientMessage::Transport { action, .. } => Some(before_stop(action, &stopped)),
                _ => None,
            })
            .collect();
        before.contains(&Before::Unnamed).then_some(())?;
        before.first().copied()
    }

    /// Takes away the waiting starts sent before `stop` that it may be meant for. What a batch of
    /// them stops or pauses stays in its place.
    fn starts_meant(&mut self, guest: GuestId, doc: DocId, stop: &Waiting) -> VecDeque<Waiting> {
        let show = self.docs.iter().find(|d| d.id == doc);
        let (Some(show), ClientMessage::Transport { action, .. }) = (show, &stop.message) else {
            return VecDeque::new();
        };
        let stopped = Stopped::by(action, show.media.index());
        let Some(seat) = self.eng.guests.seat(guest) else {
            return VecDeque::new();
        };
        let mut off = VecDeque::new();
        let mut left = VecDeque::new();
        for mut waiting in std::mem::take(&mut seat.effects) {
            let meant = waiting.seq < stop.seq
                && matches!(&waiting.message, ClientMessage::Transport { action, .. }
                    if before_stop(action, &stopped) != Before::Apart);
            if meant && !waiting.keep_stops() {
                off.push_back(waiting);
            } else {
                left.push_back(waiting);
            }
        }
        seat.effects = left;
        off
    }

    /// Answers a start that is not carried out for a stop sent after it.
    fn call_off(&mut self, guest: GuestId, start: &Waiting) {
        if start.answered
            && let Some((_, id, to)) = self.sender(guest, &start.message)
        {
            let text = "it was still waiting when it was stopped";
            fail(&to, id, ErrorCode::CommandRefused, text);
        }
    }

    fn do_transport(&mut self, guest: GuestId, waiting: Waiting, clock: &HostClock) {
        let (to, mut answer) = reply_channel();
        let own = waiting.answered && !waiting.stops_left;
        let sender = self.sender(guest, &waiting.message);
        let age = clock.age_ms(waiting.sent);
        self.guest_transport(guest, waiting.message, age, (!own).then_some(&to));
        if waiting.answered
            && waiting.stops_left
            && let Some((_, id, theirs)) = sender
            && let Ok(ServerMessage::Result { outcome, .. }) = answer.try_recv()
        {
            let outcome = answer_in_part(outcome);
            reply(&theirs, ServerMessage::Result { id, outcome });
        }
    }

    /// Carries out a transport action if the guest may give it; `to`: where the answer goes in
    /// place of the guest.
    fn guest_transport(
        &mut self,
        guest: GuestId,
        message: ClientMessage,
        age_ms: u64,
        to: Option<&ReplyTx>,
    ) {
        let Some((doc, id, theirs)) = self.sender(guest, &message) else {
            return;
        };
        let to = to.unwrap_or(&theirs);
        let asked = message.clone();
        let message = match self.admit_guest_message(guest, message, age_ms) {
            Ok((message, _)) => message,
            Err(refusal) => {
                if let ClientMessage::Transport { action, .. } = &asked
                    && let Some(mut cx) = self.cx_of(doc)
                {
                    cx.press_lost(Some(guest), Some(action));
                }
                if let ClientMessage::Transport { action, .. } = &asked
                    && refusal == GuestRefusal::TooLate
                {
                    self.stop_what_is_late(guest, doc, action);
                }
                return reply(to, failed(id, refusal.into()));
            }
        };
        let ClientMessage::Transport { action, .. } = &message else {
            return;
        };
        let starts = started(action);
        let released = match action {
            TransportAction::TriggerReleased { cue } => Some(*cue),
            _ => None,
        };
        // Shown in the show log as an input from here is.
        let name = self.eng.guests.seat(guest).map(|s| s.name.clone());
        let detail = crate::net::describe(&message);
        self.eng
            .observe_trigger(format!("computer \"{}\"", name.unwrap_or_default()), detail);
        let mut held = Vec::new();
        if let Some(mut cx) = self.cx_of(doc) {
            // One that runs already is not this press's.
            let engine = cx.doc.model.engine();
            let starts: Vec<CueId> = (starts.into_iter())
                .filter(|cue| !engine.state(*cue).is_active())
                .collect();
            cx.doc.guest_acts = Some(guest);
            cx.client(Some(guest), message, to);
            cx.doc.guest_acts = None;
            let model = &cx.doc.model;
            let index = cx.doc.media.index();
            held.extend(starts.into_iter().filter_map(|cue| {
                let stops = release_only_stops(index.locate(model.ws(), cue)?);
                Some((cue, model.engine().run_of(cue).filter(|_| stops)?))
            }));
        }
        if let Some(seat) = self.eng.guests.seat(guest) {
            seat.held.extend(held);
            if let Some(cue) = released {
                seat.held.remove(&cue);
            }
        }
    }

    /// Carries out the stops of a guest's batch that was refused for the starts in it, as too late.
    fn stop_what_is_late(&mut self, guest: GuestId, doc: DocId, refused: &TransportAction) {
        let Some(action) = stops_of_batch(refused) else {
            return;
        };
        let name = self.eng.guests.seat(guest).map(|s| s.name.clone());
        let message = ClientMessage::Transport {
            id: RequestId(0),
            action: action.clone(),
        };
        self.eng.observe_trigger(
            format!("computer \"{}\"", name.unwrap_or_default()),
            crate::net::describe(&message),
        );
        if let Some(mut cx) = self.cx_of(doc) {
            cx.doc.guest_acts = Some(guest);
            let now = cx.now();
            cx.transport(action, now);
            cx.doc.guest_acts = None;
        }
    }

    /// Where a guest's message is for and where its answer goes.
    pub(super) fn sender(
        &mut self,
        guest: GuestId,
        message: &ClientMessage,
    ) -> Option<(DocId, RequestId, ReplyTx)> {
        let seat = self.eng.guests.seat(guest)?;
        Some((seat.doc, message.request_id()?, seat.to.clone()))
    }

    /// The doc everything stops in if `guest` asks for `stop` now; `None`: it is refused.
    pub(in super::super) fn may_stop_the_show(
        &self,
        guest: GuestId,
        stop: ShowStop,
    ) -> Option<DocId> {
        let seat = self.eng.guests.seats.iter().find(|s| s.id == guest)?;
        let message = ClientMessage::Transport {
            id: RequestId(0),
            action: stop.action(),
        };
        let admitted = self.admit_guest_message(guest, message, u64::MAX);
        admitted.is_ok().then_some(seat.doc)
    }

    /// Whether the message may be carried out now, and the files whose place is to be checked.
    pub(super) fn admit_guest_message(
        &self,
        guest: GuestId,
        message: ClientMessage,
        age_ms: u64,
    ) -> Result<(ClientMessage, Vec<MediaRef>), GuestRefusal> {
        let guests = &self.eng.guests;
        let Some(seat) = guests.seats.iter().find(|s| s.id == guest) else {
            return Err(GuestRefusal::NoAccess);
        };
        let Some(doc) = self.docs.iter().find(|d| d.id == seat.doc) else {
            return Err(GuestRefusal::NoAccess);
        };
        let held: BTreeSet<CueId> = seat.held.keys().copied().collect();
        let cx = GuestCx {
            rights: (self.eng.config.machine.guest_rights(&seat.key)).unwrap_or(CollabRights::NONE),
            show_mode: doc.show_mode,
            age_ms,
            saved: doc.show_path.is_some(),
            held: &held,
            workspace: doc.model.ws(),
        };
        admit(message, &cx).map(|admitted| (admitted.message, admitted.new_files))
    }

    /// Starts, playhead moves and edits, each guest's in the order it sent them and the guests in
    /// turn, then one read if no edit was made.
    pub(super) fn guest_work(&mut self, wake: &mut Wake<'_>) {
        // After an edit a read goes first, so edits without end do not keep reads waiting.
        if !wake.over() && std::mem::take(&mut self.eng.guests.read_next) {
            self.guest_read(wake);
            self.eng.guests.read_next = wake.put_off;
        }
        let mut waiting = self.eng.guests.in_turn(self.eng.guests.turn);
        while !waiting.is_empty() && !wake.over() {
            waiting.retain(|&guest| !wake.over() && self.next_effect(guest, wake));
        }
        self.guest_read(wake);
    }

    /// Does the next thing of a guest's that has to be done in order; `false`: there is none, or
    /// not now.
    fn next_effect(&mut self, guest: GuestId, wake: &mut Wake<'_>) -> bool {
        if self.eng.guests.left.contains(&guest) {
            return false;
        }
        let Some(seat) = self.eng.guests.seat(guest) else {
            return false;
        };
        // What it sent after a stop that still waits is not done before the stop.
        let stop = seat.stops.front().map_or(u64::MAX, |stop| stop.seq);
        let Some(next) = seat.effects.front().filter(|next| next.seq < stop) else {
            return false;
        };
        if let ClientMessage::Transport { action, .. } = &next.message {
            // A stop that waits may be meant for it: `next_stop` makes it or calls it off.
            if wake.starts == 0 || (stop != u64::MAX && may_start(action)) {
                return false;
            }
            wake.starts -= 1;
            wake.any = true;
            self.ordered_transport(guest, wake.clock);
            return true;
        }
        let now = wake.clock.now();
        if wake.worked || !self.work_due(guest, now) || !wake.may_work() {
            return false;
        }
        wake.worked = true;
        wake.any = true;
        self.eng.guests.read_next = true;
        self.eng.guests.turn = Some(guest);
        self.next_edit(guest, now);
        self.rest(wake.clock, now);
        true
    }

    /// Guests' work begun at `began` is done: the next comes after a rest.
    fn rest(&mut self, clock: &HostClock, began: Instant) {
        let done = clock.now();
        let cost = done.saturating_duration_since(began);
        self.eng.guests.rest_until = done.checked_add(rest_after(cost));
    }

    fn ordered_transport(&mut self, guest: GuestId, clock: &HostClock) {
        let next = (self.eng.guests.seat(guest)).and_then(|s| {
            let called_off = s.called_off;
            let all_stopped = s.all_stopped;
            Some((s.doc, called_off, all_stopped, s.effects.pop_front()?))
        });
        let Some((doc, called_off, all_stopped, mut waiting)) = next else {
            return;
        };
        let Some(engine) = (self.docs.iter().find(|d| d.id == doc)).map(|d| d.model.engine())
        else {
            return;
        };
        let starts = matches!(&waiting.message, ClientMessage::Transport { action, .. }
            if may_start(action));
        let off = if waiting.seq < all_stopped {
            starts || waiting.stops_left
        } else {
            waiting.seq < called_off && starts && !waiting.keep_stops()
        };
        if off {
            if let Some(mut cx) = self.cx_of(doc) {
                cx.tell_called_off();
            }
            return self.call_off(guest, &waiting);
        }
        if let ClientMessage::Transport {
            action: TransportAction::Batch { actions },
            ..
        } = &waiting.message
        {
            // Each looks at every cue that runs, those before it among them.
            let runs = engine.runs().saturating_add(actions.len());
            if actions.len().saturating_mul(1 + runs / 100) > MAX_START_WORK {
                if let Some((_, id, to)) = self.sender(guest, &waiting.message) {
                    let text = "too many cues at once for another computer";
                    fail(&to, id, ErrorCode::BadRequest, text);
                }
                return;
            }
        }
        self.do_transport(guest, waiting, clock);
    }

    /// Whether a guest's next edit is due.
    fn work_due(&self, guest: GuestId, now: Instant) -> bool {
        let guests = &self.eng.guests;
        let Some(seat) = guests.seats.iter().find(|s| s.id == guest) else {
            return false;
        };
        if self.is_asked(seat.doc) {
            return false;
        }
        let checked = seat.checking.as_ref().is_none_or(|checking| {
            checking.inside.is_some()
                || now.saturating_duration_since(checking.since) >= CHECK_TIMEOUT
        });
        guests.rest_until.is_none_or(|until| now >= until)
            && checked
            // An edit whose files were looked up has had its turn.
            && (seat.checking.is_some()
                || guests.paces.get(&seat.key).is_none_or(|p| p.work <= now))
    }

    /// A person had work done at `now`: when the next of it is due. The pace of people gone, once
    /// it holds nothing back, is dropped.
    fn pace(&mut self, guest: GuestId, now: Instant, set: impl FnOnce(&mut Pace)) {
        let guests = &mut self.eng.guests;
        guests
            .paces
            .retain(|_, p| p.work > now || p.save > now || p.snapshot > now);
        let Some(key) = (guests.seats.iter())
            .find(|s| s.id == guest)
            .map(|s| s.key.clone())
        else {
            return;
        };
        let pace = guests.paces.entry(key).or_insert(Pace {
            work: now,
            save: now,
            snapshot: now,
        });
        pace.work = now.checked_add(WORK_EVERY).unwrap_or(now);
        set(pace);
    }

    /// Makes the edit at the head of a guest's queue, or has its files looked up.
    fn next_edit(&mut self, guest: GuestId, now: Instant) {
        let Some(seat) = self.eng.guests.seat(guest) else {
            return;
        };
        let checked = seat.checking.take();
        let Some(waiting) = seat.effects.pop_front() else {
            return;
        };
        let Some((doc, id, to)) = self.sender(guest, &waiting.message) else {
            return;
        };
        self.pace(guest, now, |_| {});
        if let ClientMessage::Command { command, .. } = &waiting.message
            && let Some(doc) = self.docs.iter().find(|d| d.id == doc)
        {
            let cost = edit_cost(command, doc.model.ws(), MAX_GUEST_EDIT);
            if !cost.within(MAX_GUEST_EDIT) {
                let text = "too much for one edit from another computer: make it in smaller parts";
                return fail(&to, id, ErrorCode::BadRequest, text);
            }
            let ms = u64::try_from(cost.bytes / BYTES_PER_MS).unwrap_or(u64::MAX);
            let due = now.checked_add(Duration::from_millis(ms).max(WORK_EVERY));
            self.pace(guest, now, |p| p.work = due.unwrap_or(now));
        }
        // As the guest sent it: judged again after its files were looked up.
        let sent = matches!(waiting.message, ClientMessage::Command { .. })
            .then(|| waiting.message.clone());
        let (seq, sent_at) = (waiting.seq, waiting.sent);
        let (message, new_files) = match self.admit_guest_message(guest, waiting.message, u64::MAX)
        {
            Ok(admitted) => admitted,
            Err(refusal) => return reply(&to, failed(id, refusal.into())),
        };
        if !new_files.is_empty() {
            let folder = (self.docs.iter().find(|d| d.id == doc))
                .and_then(|d| d.show_path.as_deref().and_then(folder_of));
            let (Some(folder), Some(sent)) = (folder, sent) else {
                return reply(&to, failed(id, GuestRefusal::FileOutsideShow.into()));
            };
            match checked {
                Some(Checking { inside: None, .. }) => {
                    let text = "the disk with the show did not answer";
                    return fail(&to, id, ErrorCode::Io, text);
                }
                // What was looked up has to be what is about to be stored, where it would be.
                Some(checking)
                    if checking.inside != Some(true)
                        || checking.folder != folder
                        || new_files.iter().any(|f| !checking.files.contains(f)) =>
                {
                    return reply(&to, failed(id, GuestRefusal::FileOutsideShow.into()));
                }
                Some(_) => {}
                None => {
                    let waiting = Waiting {
                        seq,
                        message: sent,
                        sent: sent_at,
                        answered: true,
                        stops_left: false,
                        wakes: 0,
                    };
                    return self.check_files(guest, waiting, (folder, new_files), now);
                }
            }
        }
        match &message {
            ClientMessage::Command { .. }
            | ClientMessage::Undo { .. }
            | ClientMessage::Redo { .. } => self.guest_message(guest, doc, message, &to),
            // Core gives a class to every message; what this loop does for a guest is listed
            // here and in `guest_read`, so a message core lets in one day is still refused until
            // it is added.
            _ => reply(&to, failed(id, GuestRefusal::HostOnly.into())),
        }
    }

    fn guest_message(&mut self, guest: GuestId, doc: DocId, message: ClientMessage, to: &ReplyTx) {
        if let Some(mut cx) = self.cx_of(doc) {
            cx.client(Some(guest), message, to);
        }
    }

    /// Has an edit's files looked up; it stays at the head of its sender's queue meanwhile.
    fn check_files(
        &mut self,
        guest: GuestId,
        waiting: Waiting,
        (folder, files): (PathBuf, Vec<MediaRef>),
        now: Instant,
    ) {
        let inbox = self.eng.inbox.clone();
        let guests = &mut self.eng.guests;
        guests.next_ticket += 1;
        let ticket = guests.next_ticket;
        let started = guests.config.as_ref().is_some_and(|(_, checks)| {
            checks.start(guest, ticket, folder.clone(), files.clone(), inbox)
        });
        let Some(seat) = guests.seat(guest) else {
            return;
        };
        if !started {
            if let Some(id) = waiting.message.request_id() {
                let text = "the disk with the show does not answer";
                fail(&seat.to, id, ErrorCode::Io, text);
            }
            return;
        }
        seat.effects.push_front(waiting);
        seat.checking = Some(Checking {
            ticket,
            since: now,
            folder,
            files,
            inside: None,
        });
    }

    /// Does one read or save, if one is due and nothing sent before it still waits.
    fn guest_read(&mut self, wake: &mut Wake<'_>) {
        let now = wake.clock.now();
        let resting = self.eng.guests.rest_until.is_some_and(|until| now < until);
        if wake.worked
            || wake.over()
            || resting
            || self.eng.guests.seats.iter().all(|s| s.reads.is_empty())
        {
            return;
        }
        for guest in self.eng.guests.in_turn(self.eng.guests.read_turn) {
            let Some(at) = self.read_due(guest, now) else {
                continue;
            };
            if !wake.may_work() {
                return;
            }
            wake.worked = true;
            wake.any = true;
            let next = (self.eng.guests.seat(guest)).and_then(|seat| seat.reads.remove(at));
            if let Some(next) = next {
                self.do_read(guest, next.message, now);
            }
            self.eng.guests.read_turn = Some(guest);
            self.rest(wake.clock, now);
            return;
        }
    }

    /// The first of a guest's reads that is due.
    fn read_due(&self, guest: GuestId, now: Instant) -> Option<usize> {
        let guests = &self.eng.guests;
        let seat = guests.seats.iter().find(|s| s.id == guest)?;
        let before = seat.effects.front().map_or(u64::MAX, |w| w.seq);
        let pace = guests.paces.get(&seat.key);
        let due = |at: fn(&Pace) -> Instant| pace.is_none_or(|p| at(p) <= now);
        let reading = |doc: &Doc| {
            doc.waveforms
                .waiting_for(|to| guests.seats.iter().any(|s| s.to.same_channel(to)))
        };
        seat.reads.iter().position(|waiting| {
            let ClientMessage::Request { request, .. } = &waiting.message else {
                return true;
            };
            waiting.seq < before
                && due(|p| p.work)
                && match request {
                    Request::Snapshot => due(|p| p.snapshot),
                    // Not while cues are being pointed at copied files: half of them would be.
                    Request::Save => due(|p| p.save) && !self.eng.copies.applies_to(seat.doc),
                    Request::Waveform { .. } => {
                        self.docs.iter().map(reading).sum::<usize>() < MAX_WAVEFORM_READS
                    }
                    _ => true,
                }
        })
    }

    fn do_read(&mut self, guest: GuestId, message: ClientMessage, now: Instant) {
        let Some((doc, id, to)) = self.sender(guest, &message) else {
            return;
        };
        let message = match self.admit_guest_message(guest, message, u64::MAX) {
            Ok((message, _)) => message,
            Err(refusal) => {
                self.pace(guest, now, |_| {});
                return reply(&to, failed(id, refusal.into()));
            }
        };
        let ClientMessage::Request { request, .. } = &message else {
            return;
        };
        let after = |wait| now.checked_add(wait).unwrap_or(now);
        match request {
            Request::Save => {
                self.pace(guest, now, |p| p.save = after(SAVE_EVERY));
                self.save(doc, id, Request::Save, &to);
            }
            Request::Snapshot => {
                self.pace(guest, now, |p| p.snapshot = after(SNAPSHOT_EVERY));
                self.selections_again(doc);
                self.guest_message(guest, doc, message, &to);
            }
            Request::ListRouteDisplays => {
                self.pace(guest, now, |_| {});
                self.list_route_displays(doc, id, &to);
            }
            Request::SequenceSpan { .. }
            | Request::Waveform { .. }
            | Request::ListPatchMappings => {
                self.pace(guest, now, |_| {});
                self.guest_message(guest, doc, message, &to);
            }
            Request::ListShowFiles { kind } => {
                self.pace(guest, now, |_| {});
                if let Err((code, why)) = self.start_list(guest, doc, id, *kind, now) {
                    fail(&to, id, code, why);
                }
            }
            _ => reply(&to, failed(id, GuestRefusal::HostOnly.into())),
        }
    }

    /// Has the files in a doc's show folder listed for a guest, which waits for no more than one
    /// list at a time (`Lane::List`).
    fn start_list(
        &mut self,
        guest: GuestId,
        doc: DocId,
        id: RequestId,
        kind: ShowFileKind,
        now: Instant,
    ) -> Result<(), (ErrorCode, &'static str)> {
        let show = self.docs.iter().find(|d| d.id == doc);
        let Some((show, folder)) =
            show.and_then(|d| Some((d, d.show_path.as_deref().and_then(folder_of)?)))
        else {
            let why = "the show was never saved, so it has no folder";
            return Err((ErrorCode::CommandRefused, why));
        };
        let unanswered = (ErrorCode::Io, "the disk with the show does not answer");
        if show.media.volume_stalled(&folder) {
            return Err(unanswered);
        }
        let inbox = self.eng.inbox.clone();
        let guests = &mut self.eng.guests;
        guests.next_ticket += 1;
        let ticket = guests.next_ticket;
        let stop = Arc::new(AtomicBool::new(false));
        let started = guests.config.as_ref().is_some_and(|(_, checks)| {
            let stop = Arc::clone(&stop);
            checks.start_list((guest, ticket), folder.clone(), kind, stop, inbox)
        });
        let seat = guests.seat(guest).filter(|_| started).ok_or(unanswered)?;
        seat.listing = Some(Listing {
            ticket,
            since: now,
            id,
            kind,
            folder,
            stop,
            found: None,
        });
        Ok(())
    }

    /// Answers the lists that are there, or that took too long. A guest gets one only if it may
    /// still have it.
    pub(super) fn guest_lists(&mut self, clock: &HostClock) {
        let now = clock.now();
        let over = |l: &mut Listing| {
            l.found.is_some() || now.saturating_duration_since(l.since) >= LIST_TIMEOUT
        };
        let done: Vec<(GuestId, DocId, ReplyTx, Listing)> = (self.eng.guests.seats.iter_mut())
            .filter_map(|s| Some((s.id, s.doc, s.to.clone(), s.listing.take_if(over)?)))
            .collect();
        for (guest, doc, to, mut listing) in done {
            let (id, kind) = (listing.id, listing.kind);
            let asked = ClientMessage::Request {
                id,
                request: Request::ListShowFiles { kind },
            };
            if let Err(refusal) = self.admit_guest_message(guest, asked, u64::MAX) {
                reply(&to, failed(id, refusal.into()));
                continue;
            }
            let folder = (self.docs.iter().find(|d| d.id == doc))
                .and_then(|d| d.show_path.as_deref().and_then(folder_of));
            match listing.found.take() {
                _ if folder.as_ref() != Some(&listing.folder) => {
                    let why = "the show was saved in another folder meanwhile";
                    fail(&to, id, ErrorCode::CommandRefused, why);
                }
                Some(Some(files)) => reply(
                    &to,
                    ServerMessage::Result {
                        id,
                        outcome: Outcome::Ok(OkBody {
                            revision: None,
                            data: Some(ResultData::ShowFiles(Box::new(files))),
                        }),
                    },
                ),
                Some(None) => {
                    let why = "the show folder could not be read";
                    fail(&to, id, ErrorCode::Io, why);
                }
                None => {
                    let why = "the disk with the show did not answer";
                    fail(&to, id, ErrorCode::Io, why);
                }
            }
        }
    }
}
