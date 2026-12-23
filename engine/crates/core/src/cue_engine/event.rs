// SPDX-License-Identifier: GPL-3.0-or-later

//! What one incoming event (a key, a note, a second of the clock, a frame of timecode) does to one
//! cue: at most one thing. The binary brackets the event's starts with `Input::EventBegins` and
//! `Input::EventEnds` and asks [`CueEngine::event_touched`] before each cue it would start, so
//! a cue that a GO, a list's start or another cue of the same event has started is not
//! triggered again (its second trigger would stop it as it starts), and one it has stopped is not
//! started again. Also who moved a playhead, which decides what list GO acts on.

use crate::model::{CueId, CueListId};

use super::CueEngine;

/// Who moved a list's playhead. A move by neither (a trigger or start of the list, Reset All, an
/// edit, the first report of a list) says nothing about where the operator is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayheadMove {
    /// A GO on the list, or a playhead control.
    Operator,
    /// A GoTo cue of this list.
    GoTo(Option<CueListId>),
}

impl CueEngine {
    /// Who moved `list`'s playhead in the last call, if anybody did.
    pub fn playhead_move(&self, list: CueListId) -> Option<PlayheadMove> {
        self.moved_by.get(&list).copied()
    }

    /// Whether the event under way has triggered or stopped `cue` already.
    pub fn event_touched(&self, cue: CueId) -> bool {
        self.event.as_ref().is_some_and(|e| e.contains(&cue))
    }

    pub(super) fn touch(&mut self, cue: CueId) {
        if let Some(event) = &mut self.event {
            event.insert(cue);
        }
    }
}
