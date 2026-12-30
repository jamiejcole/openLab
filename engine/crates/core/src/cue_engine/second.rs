// SPDX-License-Identifier: GPL-3.0-or-later

//! Second triggers (QLab 5): what a trigger does to a cue that is already active, by the
//! cue's `second_trigger` option, and the "second trigger on release" input.

use crate::cue::{Cue, DevampMode, SecondTrigger};
use crate::model::{CueId, Workspace};

use super::control::DevampOrder;
use super::operations::StopHow;
use super::run::Slot;
use super::time::SampleTime;
use super::types::EngineWarning;
use super::{Ctx, CueEngine};

impl CueEngine {
    /// A trigger on `cue` at `at` while it is active (not broken, not fading out in a panic),
    /// with the cue's effective option. A trigger reaches here only for a cue that is not paused
    /// (a paused one resumes, QLab check S1); a release (`trigger_released`) also for a paused
    /// one.
    pub(super) fn second_trigger(
        &mut self,
        cue: CueId,
        option: SecondTrigger,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        match option {
            SecondTrigger::Nothing => {
                let state = self.state(cue);
                cx.warn(EngineWarning::TriggerIgnored { cue, state });
            }
            SecondTrigger::Panic => {
                self.as_of(at, cx, |e, cx| e.panic_tree(cue, cx));
            }
            // The two differ only for effects: a hard stop leaves nothing of them ringing.
            SecondTrigger::Stop => {
                self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Ring, cx));
            }
            SecondTrigger::HardStop => {
                self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Cut, cx));
            }
            SecondTrigger::HardStopAndRestart => self.restart(cue, at, cx),
            SecondTrigger::Devamp => {
                let order = DevampOrder {
                    start_next: false,
                    stop: false,
                    mode: DevampMode::CurrentSlice,
                };
                self.devamp(None, cue, order, at, cx);
            }
            SecondTrigger::PlayNext => self.playlist_skip(cue, false, at, cx),
            SecondTrigger::PlayPrevious => self.playlist_skip(cue, true, at, cx),
        }
    }

    /// Whether a second trigger with `option` at `now` ends the cue's run at once (a stop, or a
    /// panic that stops it at once rather than fading it out, or a move that leaves a playlist with
    /// no child to play), so that a start of its playlist goes on to the next child.
    pub(super) fn trigger_stops(
        &self,
        cue: &Cue,
        option: SecondTrigger,
        now: SampleTime,
        ws: &Workspace,
    ) -> bool {
        match option {
            SecondTrigger::Stop | SecondTrigger::HardStop => true,
            SecondTrigger::Panic => {
                let frames = self.panic_frames(ws);
                frames == 0 || !self.panic_tree_keeps(cue, now, now.saturating_add(frames))
            }
            SecondTrigger::PlayNext => self.skip_ends(cue, false, now, ws),
            SecondTrigger::PlayPrevious => self.skip_ends(cue, true, now, ws),
            _ => false,
        }
    }

    /// Hard-stops the cue (and everything in it) and starts it afresh on `at`: a new run, from
    /// the top of its pre-wait. At most once per sample: a run triggered on
    /// `at` (also one this restart made) ignores it, so a trigger chain from the cue back to
    /// itself restarts it once.
    fn restart(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let (seq, started, state) = match self.slots.get(&cue) {
            Some(Slot::Active(run)) => (run.seq, run.started, run.state()),
            _ => return,
        };
        if started == at {
            return cx.warn(EngineWarning::TriggerIgnored { cue, state });
        }
        if (self.cue_in(cx.ws, cue)).is_some_and(|c| self.is_cut(c, cx)) {
            return;
        }
        self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Cut, cx));
        // The stop left the cue idle, so the start below is a fresh one and cannot come back
        // here. Should it not have (it cannot), nothing more is done rather than loop.
        if self.slots.contains_key(&cue) {
            return;
        }
        self.start(cue, at, self.route_of(cue), cx);
        self.keep_playlist_place(cue, seq, cx);
    }

    /// `Input::PlaylistSkip`. Not for a playlist that is broken or fading out in a panic, as a
    /// second trigger is not; [`Self::playlist_skip`] judges the rest.
    pub(super) fn skip_asked(&mut self, cue: CueId, back: bool, cx: &mut Ctx) {
        if matches!(
            self.slots.get(&cue),
            Some(Slot::Active(run)) if run.is_broken() || run.panicked
        ) {
            let state = self.state(cue);
            return cx.warn(EngineWarning::TriggerIgnored { cue, state });
        }
        self.playlist_skip(cue, back, cx.now, cx);
    }

    /// `Input::TriggerReleased`: a second trigger if the cue asks for one on release and is
    /// active; ignored without a warning otherwise (also with the option `nothing`: a release
    /// never resumes a paused cue, and a cue fading out in a panic is not restarted by it). On a
    /// paused cue the option applies (a press resumes it, QLab check S5; the release, with
    /// `stop`, stops it).
    pub(super) fn trigger_released(&mut self, cue: CueId, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return;
        };
        if !model.second_trigger_on_release {
            return;
        }
        let option = model.second_trigger.effective(&model.kind);
        let active = matches!(
            self.slots.get(&cue),
            Some(Slot::Active(run)) if !run.is_broken() && !run.panicked
        );
        if active && option != SecondTrigger::Nothing {
            self.second_trigger(cue, option, cx.now, cx);
        }
    }
}
