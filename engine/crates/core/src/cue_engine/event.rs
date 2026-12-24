// SPDX-License-Identifier: GPL-3.0-or-later

//! One incoming event (a key, a note, a second of the clock, a frame of timecode) starts a cue at
//! most once, and does not start one that a list's second trigger stopped in it. The binary
//! brackets the event's starts with `Input::EventBegins` and `Input::EventEnds` and asks
//! [`CueEngine::event_touched`] before each cue it would start. A cue that anything else stopped or
//! unloaded in the event (a Stop cue on the same key) starts as ever. Also who moved a playhead,
//! which decides what list GO acts on.

use crate::model::{CueId, CueListId};

use super::CueEngine;

/// Who moved a list's playhead. A move by neither (a trigger or start of the list, Reset All, an
/// edit, the first report of a list) says nothing about where the operator is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayheadMove {
    /// A GO on the list, or a playhead control.
    Operator,
    /// The same by a person at another computer.
    Guest,
    /// A GoTo cue of this list.
    GoTo(Option<CueListId>),
}

impl CueEngine {
    /// Who moved `list`'s playhead in the last call, if anybody did.
    pub fn playhead_move(&self, list: CueListId) -> Option<PlayheadMove> {
        self.moved_by.get(&list).copied()
    }

    /// Who moves a playhead by what is carried out now.
    pub(super) fn mover(&self) -> PlayheadMove {
        match self.guest {
            true => PlayheadMove::Guest,
            false => PlayheadMove::Operator,
        }
    }

    /// Whether the event under way has started `cue`, or stopped it by its list's second trigger.
    pub fn event_touched(&self, cue: CueId) -> bool {
        self.event.as_ref().is_some_and(|e| e.contains(&cue))
    }

    pub(super) fn touch(&mut self, cue: CueId) {
        if let Some(event) = &mut self.event {
            event.insert(cue);
        }
    }
}
