// SPDX-License-Identifier: GPL-3.0-or-later

//! Which cues each person on a shared show has selected, for the others to see (NET-06; QLab 5
//! manual p. 329). No part of the show: nothing of it is saved, undone or kept after whoever
//! selected them is gone, and a show nobody joined costs nothing.

use std::time::{Duration, Instant};

use openlab_core::protocol::{ClientMessage, PersonSelection, Request, ServerMessage};
use openlab_core::{CueId, GuestId};

use super::super::inbox::reply;
use super::super::{Control, DocId, ReplyTx, failed, ok};
use super::HostClock;

/// Between two selections of one person, and between two times the others are told.
const SELECT_EVERY: Duration = Duration::from_millis(100);

/// A doc's.
#[derive(Default)]
pub(in crate::control) struct Selections {
    /// Of this computer's window, and the connection that said it.
    own: Option<(ReplyTx, Vec<CueId>)>,
    /// The others are to be told.
    pub changed: bool,
    /// And not before this.
    tell_at: Option<Instant>,
    /// They were last told of somebody's.
    told_some: bool,
}

impl Selections {
    pub(super) fn own(&mut self, to: &ReplyTx, cues: &[CueId]) {
        self.own = Some((to.clone(), cues.to_vec()));
        self.changed = true;
    }

    /// The others are to be told, as soon as they may.
    fn are_due(&mut self) -> bool {
        // Its window is gone (the app crashed, say): so is what it had selected.
        if self.own.as_ref().is_some_and(|(to, _)| to.is_closed()) {
            self.own = None;
            self.changed = true;
        }
        self.changed
    }
}

impl Control {
    /// A window of `doc` got a snapshot: it is told of the others' selections after it.
    pub(in crate::control) fn selections_again(&mut self, doc: DocId) {
        let shared = self.eng.guests.seats.iter().any(|s| s.doc == doc);
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == doc)
            && shared
        {
            doc.selections.changed = true;
        }
    }

    /// Takes in what guests have selected, one of each person's in [`SELECT_EVERY`], and tells
    /// everybody on the show.
    pub(super) fn guest_selections(&mut self, clock: &HostClock) {
        // Nothing to do is the rule: no look at the clock then.
        if !self.eng.guests.seats.iter().any(|s| s.selecting.is_some())
            && !self.docs.iter_mut().any(|d| d.selections.are_due())
        {
            return;
        }
        let now = clock.now();
        let due: Vec<GuestId> = (self.eng.guests.seats.iter())
            .filter(|s| s.selecting.is_some() && s.select_at.is_none_or(|at| now >= at))
            .map(|s| s.id)
            .collect();
        for guest in due {
            self.take_selection(guest, now);
        }
        for i in 0..self.docs.len() {
            self.tell_selections(i, now);
        }
    }

    fn take_selection(&mut self, guest: GuestId, now: Instant) {
        let Some(seat) = self.eng.guests.seat(guest) else {
            return;
        };
        seat.select_at = now.checked_add(SELECT_EVERY);
        let Some(message) = seat.selecting.take().map(|w| w.message) else {
            return;
        };
        let Some((doc, id, to)) = self.sender(guest, &message) else {
            return;
        };
        let message = match self.admit_guest_message(guest, message, u64::MAX) {
            Ok((message, _)) => message,
            Err(refusal) => return reply(&to, failed(id, refusal.into())),
        };
        if let ClientMessage::Request {
            request: Request::SetSelection { cues },
            ..
        } = message
            && let Some(seat) = self.eng.guests.seat(guest)
        {
            seat.selected = cues;
        }
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == doc) {
            doc.selections.changed = true;
        }
        reply(&to, ok(id, None));
    }

    fn tell_selections(&mut self, doc: usize, now: Instant) {
        let Some(doc) = self.docs.get_mut(doc) else {
            return;
        };
        let state = &mut doc.selections;
        if !state.are_due() || state.tell_at.is_some_and(|at| now < at) {
            return;
        }
        let seats: Vec<_> = (self.eng.guests.seats.iter())
            .filter(|s| s.doc == doc.id)
            .collect();
        let index = doc.media.index();
        // Only what is in the show: a cue can be gone by now, and a guest can name any.
        let known = |cues: &[CueId]| -> Vec<CueId> {
            (cues.iter().copied())
                .filter(|cue| index.contains(*cue))
                .collect()
        };
        let own = state.own.iter().map(|(_, cues)| PersonSelection {
            person: 0,
            name: None,
            colour: 0,
            cues: known(cues),
        });
        let guests = seats.iter().map(|s| PersonSelection {
            person: s.id.0,
            name: Some(s.name.clone()),
            colour: s.colour,
            cues: known(&s.selected),
        });
        let mut people: Vec<_> = own.chain(guests).filter(|p| !p.cues.is_empty()).collect();
        if seats.is_empty() {
            people.clear();
        }
        let some = !people.is_empty();
        // Nothing to tell, and nothing to take back.
        if !some && !state.told_some {
            state.changed = false;
            return;
        }
        let message = ServerMessage::Selections { people };
        // Again at the next tick if it did not fit.
        state.changed = !self.eng.out.send_state(Some(doc.id), message);
        if !state.changed {
            state.told_some = some;
            state.tell_at = now.checked_add(SELECT_EVERY);
        }
    }
}
