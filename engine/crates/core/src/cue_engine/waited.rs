// SPDX-License-Identifier: GPL-3.0-or-later

//! A command that waited for its turn, while a stop or pause that arrived after it was carried out
//! first ([`super::Input::Waited`]). It is made as it was sent, but for the cues that were stopped or
//! paused since: one that is active or paused now is left as it is, as whatever it does was asked
//! for later; and one that this very call starts is stopped again in it, on the same sample. The
//! engine also tells what each call stopped or paused ([`CueEngine::halts`]), whatever asked for it,
//! so the binary knows which waiting commands it covers.

use std::collections::HashMap;
use std::sync::Arc;

use crate::model::CueId;

use super::operations::StopHow;
use super::run::Slot;
use super::{Ctx, CueEngine};

/// What a stop or pause covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    /// A panic, a stop or a reset of the whole show.
    Everything,
    PauseAll,
    /// The cue and what is in it.
    Cue(CueId),
}

/// The cues stopped or paused after a command arrived: each cue's latest, and the command's own
/// place in the order of arrival.
#[derive(Clone, Debug, PartialEq)]
pub struct LaterHalts {
    cues: Arc<HashMap<CueId, u64>>,
    command: u64,
}

impl LaterHalts {
    pub fn new(cues: Arc<HashMap<CueId, u64>>, command: u64) -> Self {
        Self { cues, command }
    }

    fn names(&self, cue: CueId) -> bool {
        self.cues.get(&cue).is_some_and(|at| *at > self.command)
    }
}

impl CueEngine {
    /// What the last call stopped or paused, or was told to: by a command, a second trigger, a
    /// Stop, Pause or Reset cue, or a Fade that stops its target.
    pub fn halts(&self) -> &[Halt] {
        &self.halts
    }

    /// Whether `cue`, or a group around it, was stopped or paused after the command under way
    /// arrived.
    pub(super) fn halted_since(&self, cue: CueId) -> bool {
        self.later.as_ref().is_some_and(|later| {
            later.names(cue) || (self.problems.tree().ancestors(cue)).any(|at| later.names(at))
        })
    }

    /// Stops what the waiting command started of the cues stopped or paused since it arrived.
    pub(super) fn cut_called_off(&mut self, cx: &mut Ctx) {
        // A playlist may go on to another of them: each start is charged to the call's budget, so
        // this ends.
        while !self.called_off.is_empty() {
            let cues = std::mem::take(&mut self.called_off);
            for cue in &cues {
                // A group takes what is in it with it: its child alone would have a playlist go on.
                let inside = (self.problems.tree().ancestors(*cue)).any(|at| cues.contains(&at));
                if !inside && matches!(self.slots.get(cue), Some(Slot::Active(_))) {
                    self.stop_tree(*cue, StopHow::Cut, cx);
                }
            }
            self.drain(cx);
            self.advance(cx);
        }
        self.later = None;
    }
}
