// SPDX-License-Identifier: GPL-3.0-or-later

//! Revert Fade Action (QLab 5 manual pp. 152, 204-205, 247): a Fade cue's last run is undone on
//! the targets it moved, each level going back to where it was when that run started, except
//! the levels something else has changed since (an edit, another Fade). Runtime only: the model
//! is not touched and nothing goes on the undo stack.

use crate::fade_curve::RampCurve;
use crate::model::CueId;

use super::level::{self, Level, LevelParam};
use super::operations::StopHow;
use super::run::{FadeRamp, Slot, Voice};
use super::types::Action;
use super::{Ctx, CueEngine};

/// What a Fade cue's last run changed: the run (`seq`) and, per level it moved, the target's run
/// and the value the level had when the ramp started.
#[derive(Clone, Debug, Default)]
pub(super) struct FadeRevert {
    seq: u64,
    levels: Vec<(CueId, u64, LevelParam, f32)>,
}

impl FadeRevert {
    pub(super) fn of(seq: u64, ramps: &[FadeRamp]) -> Self {
        Self {
            seq,
            levels: ramps
                .iter()
                .map(|r| (r.cue, r.seq, r.param, r.from))
                .collect(),
        }
    }
}

impl CueEngine {
    /// Revert Fade Action on Fade cue `cue`. A Fade still running or paused is stopped first, so
    /// it holds what it moves where it is (its target plays on); then each level its last run
    /// changed that is still that run's change goes back to its value from before, over the edit
    /// ramp (a picture value at once). A Fade that has not run, or whose targets have stopped
    /// since (they start again from their saved levels), changes nothing.
    pub(super) fn revert_fade(&mut self, cue: CueId, cx: &mut Ctx) {
        let Some(revert) = self.reverts.remove(&cue) else {
            return;
        };
        if matches!(self.slots.get(&cue), Some(Slot::Active(_))) {
            self.stop_tree(cue, StopHow::Ring, cx);
        }
        let rate = self.config.sample_rate().get();
        let edit = level::edit_frames(rate);
        let limits = cx.ws.settings.limits();
        for (target, seq, param, from) in revert.levels {
            let Some(Slot::Active(run)) = self.slots.get_mut(&target) else {
                continue;
            };
            let Voice::Started {
                at: started, first, ..
            } = run.voice
            else {
                continue;
            };
            if run.seq != seq
                || run.is_broken()
                || run
                    .levels
                    .get(&param)
                    .is_none_or(|l| l.cause != Some((cue, revert.seq)))
            {
                continue;
            }
            let at = run.commit(cx.now.max(started));
            let voice = run.run;
            let Some(level) = run.levels.get_mut(&param) else {
                continue;
            };
            let now = level.value(at);
            let gain = param.is_gain();
            // A picture or a rate has no volume limit and no de-zipper; a gain comes back within the limits
            // in force now, as an edit, never in one step.
            let (to, frames) = if !gain {
                (from, 0)
            } else {
                (
                    level::limit_gain(limits, from),
                    if at <= first { 0 } else { edit },
                )
            };
            let (heard_frames, heard_curve) = if !gain {
                (frames, RampCurve::LINEAR)
            } else {
                level::heard(at, frames, &RampCurve::LINEAR, first, rate)
            };
            *level = Level {
                owner: None,
                cause: None,
                from: now,
                to,
                start: at,
                frames: heard_frames,
                curve: heard_curve,
                turn: level.turn,
                path: None,
            };
            let ramp = Action::Ramp {
                cue: target,
                run: voice,
                at,
                param,
                gain: to,
                frames,
                curve: RampCurve::LINEAR,
            };
            cx.out.push(level::with_shape(ramp, level, now));
        }
    }

    /// Notes what Fade cue `cue`'s run `seq` is changing, for a later revert (replacing what an
    /// earlier run of it changed).
    pub(super) fn note_revert(&mut self, cue: CueId, seq: u64, ramps: &[FadeRamp]) {
        if ramps.is_empty() {
            self.reverts.remove(&cue);
        } else {
            self.reverts.insert(cue, FadeRevert::of(seq, ramps));
        }
    }
}
