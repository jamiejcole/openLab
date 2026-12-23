// SPDX-License-Identifier: GPL-3.0-or-later

//! What a wake does of what guests sent, and in which order.
//!
//! What a guest sends takes effect in the order it was sent, so a cue it disarmed is disarmed
//! when its next GO comes. Two things leave the order:
//! - A stop goes ahead of everything. One of the whole show also calls off the guest's starts
//!   still waiting; one of a cue is made again in its place if a start waits before it, so that
//!   start does not come after the stop meant for it.
//! - What only reads the show, or saves it, waits for what was sent before it and holds nothing
//!   up behind it.
//!
//! A wake's work is bounded by what it costs: a GO that comes meanwhile waits for it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use openlab_core::protocol::{ClientMessage, ErrorCode, Request, RequestId, TransportAction};
use openlab_core::{
    CollabRights, CueEngine, CueId, CueState, GuestClass, GuestCx, GuestId, GuestRefusal,
    MAX_GUEST_EDIT, MediaRef, admit, edit_cost, message_class, release_only_stops,
};

use super::super::docs::folder_of;
use super::super::inbox::{ReplyTx, reply, reply_channel};
use super::super::{Control, Doc, DocId, fail, failed};
use super::seat::{rest_after, stopped_cues};
use super::{Checking, HostClock, Pace};

/// A wake's work for guests ends once it took this long; a piece begun is finished.
const TIME_PER_WAKE: Duration = Duration::from_millis(2);
/// The most of it whatever the clock says: starts and playhead moves, and cues stopped.
const STARTS_PER_WAKE: usize = 4;
const STOPS_PER_WAKE: usize = 500;
/// Cues of one batch stopped before the clock is looked at.
const STOPS_AT_ONCE: usize = 100;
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

/// A message waiting for its turn.
pub(super) struct Waiting {
    /// Its place among everything guests sent.
    pub(super) seq: u64,
    pub(super) message: ClientMessage,
    pub(super) sent: Option<u64>,
    /// The guest is told how it went.
    pub(super) answered: bool,
    /// A stop that is begun, or was made already and is made again in its place.
    pub(super) begun: bool,
}

/// One wake's work so far.
pub(super) struct Wake<'a> {
    clock: &'a HostClock,
    began: Instant,
    any: bool,
    starts: usize,
    /// An edit or a read was done: there is one a wake.
    worked: bool,
}

impl<'a> Wake<'a> {
    pub(super) fn new(clock: &'a HostClock) -> Self {
        Self {
            clock,
            began: clock.now(),
            any: false,
            starts: STARTS_PER_WAKE,
            worked: false,
        }
    }

    fn over(&self) -> bool {
        self.any && self.clock.now().saturating_duration_since(self.began) >= TIME_PER_WAKE
    }
}

/// The cues `action` starts, one by one or in a batch.
fn started(action: &TransportAction) -> Vec<CueId> {
    let one = |action: &TransportAction| match action {
        TransportAction::Start { cue } => Some(*cue),
        _ => None,
    };
    match action {
        TransportAction::Batch { actions } => actions.iter().filter_map(one).collect(),
        action => one(action).into_iter().collect(),
    }
}

/// What is left to do of a stop that was made once already, ahead of a start sent before it:
/// a cue that fades out is not stopped twice, which would cut it.
fn still_to_stop(action: TransportAction, engine: &CueEngine) -> Option<TransportAction> {
    let plays = |cue: CueId| {
        let state = engine.state(cue);
        state.is_active() && state != CueState::Stopping
    };
    match action {
        TransportAction::Batch { mut actions } => {
            actions.retain(|a| a.batch_cue().is_some_and(plays));
            (!actions.is_empty()).then_some(TransportAction::Batch { actions })
        }
        TransportAction::TriggerReleased { .. } => Some(action),
        action => action.batch_cue().is_some_and(plays).then_some(action),
    }
}

impl Control {
    /// Carries out the stops that wait, the guests in turn.
    pub(super) fn guest_stops(&mut self, wake: &mut Wake<'_>) {
        let mut left = STOPS_PER_WAKE;
        let mut waiting = self.eng.guests.in_turn();
        while !waiting.is_empty() && left > 0 && !wake.over() {
            waiting.retain(|&guest| {
                if left == 0 || wake.over() {
                    return false;
                }
                let Some(cues) = self.next_stop(guest, wake.clock, left.min(STOPS_AT_ONCE)) else {
                    return false;
                };
                wake.any = true;
                left = left.saturating_sub(cues.max(1));
                true
            });
        }
    }

    /// The next stop of a guest's, up to `max` cues of a batch, and how many it was. `None`:
    /// none waits.
    fn next_stop(&mut self, guest: GuestId, clock: &HostClock, max: usize) -> Option<usize> {
        let seat = self.eng.guests.seat(guest)?;
        let mut stop = seat.stops.pop_front()?;
        let ClientMessage::Transport { action, .. } = &stop.message else {
            return Some(0);
        };
        if !stop.begun {
            seat.shared.stop_begun(action);
            let doc = seat.doc;
            let show = (self.docs.iter().find(|d| d.id == doc)).map(|d| d.model.ws());
            if show.is_some_and(|ws| message_class(&stop.message, ws) == GuestClass::Run) {
                // Letting go of this cue starts it again: no stop, and in its place.
                self.eng.guests.seat(guest)?.put_in_order(stop);
                return Some(0);
            }
            self.overtake(guest, &stop);
            stop.begun = true;
        }
        let ClientMessage::Transport { id, action } = &mut stop.message else {
            return Some(0);
        };
        if let TransportAction::Batch { actions } = action
            && actions.len() > max
        {
            let rest = actions.split_off(max);
            let part = ClientMessage::Transport {
                id: *id,
                action: action.clone(),
            };
            let (unread, _) = reply_channel();
            // Refused, the rest is refused too, and that is answered.
            self.guest_transport(guest, part, clock.age_ms(stop.sent), Some(&unread));
            *action_of(&mut stop.message)? = TransportAction::Batch { actions: rest };
            self.eng.guests.seat(guest)?.stops.push_front(stop);
            return Some(max);
        }
        let cues = stopped_cues(action);
        self.do_transport(guest, stop, clock);
        Some(cues)
    }

    /// What a stop going ahead means for the starts sent before it.
    fn overtake(&mut self, guest: GuestId, stop: &Waiting) {
        let ClientMessage::Transport { action, .. } = &stop.message else {
            return;
        };
        let Some(seat) = self.eng.guests.seat(guest) else {
            return;
        };
        let is_start =
            |w: &Waiting| w.seq < stop.seq && matches!(w.message, ClientMessage::Transport { .. });
        if !seat.effects.iter().any(is_start) {
            return;
        }
        if stopped_cues(action) > 0 {
            seat.put_in_order(Waiting {
                seq: stop.seq,
                message: stop.message.clone(),
                sent: stop.sent,
                answered: false,
                begun: true,
            });
            return;
        }
        if matches!(action, TransportAction::StopPreview { .. }) {
            return;
        }
        let to = seat.to.clone();
        seat.effects.retain(|w| {
            let off = is_start(w);
            if off
                && w.answered
                && let Some(id) = w.message.request_id()
            {
                let text = "it was still waiting when everything was stopped";
                fail(&to, id, ErrorCode::CommandRefused, text);
            }
            !off
        });
    }

    fn do_transport(&mut self, guest: GuestId, waiting: Waiting, clock: &HostClock) {
        let (unread, _) = reply_channel();
        let to = (!waiting.answered).then_some(&unread);
        self.guest_transport(guest, waiting.message, clock.age_ms(waiting.sent), to);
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
        let message = match self.admit_guest_message(guest, message, age_ms) {
            Ok((message, _)) => message,
            Err(refusal) => return reply(to, failed(id, refusal.into())),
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
            cx.client(Some(guest), message, to);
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

    /// Where a guest's message is for and where its answer goes.
    fn sender(
        &mut self,
        guest: GuestId,
        message: &ClientMessage,
    ) -> Option<(DocId, RequestId, ReplyTx)> {
        let seat = self.eng.guests.seat(guest)?;
        Some((seat.doc, message.request_id()?, seat.to.clone()))
    }

    /// Whether the message may be carried out now, and the files whose place is to be checked.
    fn admit_guest_message(
        &mut self,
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
        if std::mem::take(&mut self.eng.guests.read_next) {
            self.guest_read(wake);
        }
        let mut waiting = self.eng.guests.in_turn();
        while !waiting.is_empty() && !wake.over() {
            waiting.retain(|&guest| !wake.over() && self.next_effect(guest, wake));
        }
        self.guest_read(wake);
    }

    /// Does the next thing of a guest's that has to be done in order; `false`: there is none, or
    /// not now.
    fn next_effect(&mut self, guest: GuestId, wake: &mut Wake<'_>) -> bool {
        let Some(next) = (self.eng.guests.seat(guest)).and_then(|s| s.effects.front()) else {
            return false;
        };
        if matches!(next.message, ClientMessage::Transport { .. }) {
            if wake.starts == 0 {
                return false;
            }
            wake.starts -= 1;
            wake.any = true;
            self.ordered_transport(guest, wake.clock);
            return true;
        }
        let now = wake.clock.now();
        if wake.worked || !self.work_due(guest, now) {
            return false;
        }
        wake.worked = true;
        wake.any = true;
        self.eng.guests.read_next = true;
        self.next_edit(guest, now);
        self.rest(guest, wake.clock, now);
        true
    }

    /// Guests' work begun at `began` is done: the next is another's turn, after a rest.
    fn rest(&mut self, guest: GuestId, clock: &HostClock, began: Instant) {
        let done = clock.now();
        let cost = done.saturating_duration_since(began);
        self.eng.guests.turn = Some(guest);
        self.eng.guests.rest_until = done.checked_add(rest_after(cost));
    }

    fn ordered_transport(&mut self, guest: GuestId, clock: &HostClock) {
        let next =
            (self.eng.guests.seat(guest)).and_then(|s| Some((s.doc, s.effects.pop_front()?)));
        let Some((doc, mut waiting)) = next else {
            return;
        };
        let Some(engine) = (self.docs.iter().find(|d| d.id == doc)).map(|d| d.model.engine())
        else {
            return;
        };
        let Some(action) = action_of(&mut waiting.message) else {
            return;
        };
        if waiting.begun {
            let Some(left) = still_to_stop(action.clone(), engine) else {
                return;
            };
            *action = left;
        } else if let TransportAction::Batch { actions } = action {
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
                        begun: false,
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
        if wake.worked || resting || self.eng.guests.seats.iter().all(|s| s.reads.is_empty()) {
            return;
        }
        for guest in self.eng.guests.in_turn() {
            let Some(at) = self.read_due(guest, now) else {
                continue;
            };
            wake.worked = true;
            wake.any = true;
            let next = (self.eng.guests.seat(guest)).and_then(|seat| seat.reads.remove(at));
            if let Some(next) = next {
                self.do_read(guest, next.message, now);
            }
            self.rest(guest, wake.clock, now);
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
                self.guest_message(guest, doc, message, &to);
            }
            Request::SequenceSpan { .. } | Request::Waveform { .. } => {
                self.pace(guest, now, |_| {});
                self.guest_message(guest, doc, message, &to);
            }
            _ => reply(&to, failed(id, GuestRefusal::HostOnly.into())),
        }
    }
}

fn action_of(message: &mut ClientMessage) -> Option<&mut TransportAction> {
    match message {
        ClientMessage::Transport { action, .. } => Some(action),
        _ => None,
    }
}
