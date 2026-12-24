// SPDX-License-Identifier: GPL-3.0-or-later

//! The one budget for what cues do to many cues at once: a control cue, a Fade or a cue's "stop
//! others" or "duck others" that reaches a list, a cart, a group or whatever runs, and a start that
//! resumes a group or lets go of one. The chain limit bounds how many cues start each other at one
//! sample, not what each of them does: a Pause of a list of 10,000 cues in a cycle would take half a
//! minute.
//!
//! What is counted is cues looked at and actions told, for all the calls at one `now`. An act is
//! never cut half way: one that begins within the budget is carried out whole, and once the budget
//! is spent no such act and no start begins, which is told once. What the operator does (a stop, a
//! panic) asks nothing of it.

use crate::model::CueId;

use super::types::EngineWarning;
use super::{Ctx, CueEngine};

/// The most work of one sample: some fifty acts on everything in a show with 200 cues running, one in
/// one with 10,000, which is as much as a wake of the control thread may take.
pub const WORK_LIMIT: usize = 48_000;

/// What telling the binary of one more action counts, against 1 for a cue looked at.
pub(super) const PER_ACTION: usize = 4;

/// What the calls at one `now` have done.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Work {
    done: usize,
    /// How many cues had started when it was spent.
    started: usize,
    /// It has been told that something was cut off for it, or that lists start each other too often
    /// (`list_target.rs`).
    told: bool,
}

impl Work {
    pub(super) fn done(&self) -> usize {
        self.done
    }
}

impl Ctx<'_> {
    /// Counts `cues` looked at. Past the limit no more cues start at this sample, which ends a cycle.
    pub(super) fn charge(&mut self, cues: usize) {
        let before = self.work_spent();
        self.work.done = self.work.done.saturating_add(cues);
        if self.work_spent() {
            if !before {
                self.work.started = self.limit.saturating_sub(self.budget).max(1);
            }
            self.budget = 0;
        }
    }

    pub(super) fn work_spent(&self) -> bool {
        self.work.done >= WORK_LIMIT
    }

    /// Whether cue `by` may not act on many cues any more; says so the first time.
    pub(super) fn overworked(&mut self, by: CueId) -> bool {
        let spent = self.work_spent();
        if spent {
            self.warn_cut(by, self.limit);
        }
        spent
    }

    /// Says that the chain of cues is cut at `cue`. When it is for the work, once a sample, with how
    /// many cues had started; `limit` otherwise.
    pub(super) fn warn_cut(&mut self, cue: CueId, limit: usize) {
        if !self.work_spent() {
            return self.warn(EngineWarning::ChainLimit { cue, limit });
        }
        self.warn_cut_once(cue, self.work.started);
    }

    /// Says so unless a cut that is told once has been told at this sample.
    pub(super) fn warn_cut_once(&mut self, cue: CueId, limit: usize) {
        if !std::mem::replace(&mut self.work.told, true) {
            self.warn(EngineWarning::ChainLimit { cue, limit });
        }
    }
}

impl CueEngine {
    /// Carries out `f`, which looks at `cues` cues, and counts it.
    pub(super) fn counted<T>(
        &mut self,
        cues: usize,
        cx: &mut Ctx,
        f: impl FnOnce(&mut Self, &mut Ctx) -> T,
    ) -> T {
        let told = cx.out.len();
        let out = f(self, cx);
        let told = cx.out.len().saturating_sub(told).saturating_mul(PER_ACTION);
        cx.charge(cues.saturating_add(told));
        out
    }
}
