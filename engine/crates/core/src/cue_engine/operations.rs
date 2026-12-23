// SPDX-License-Identifier: GPL-3.0-or-later

//! The per-cue operations: start, stop, pause, resume, load and reset, and the chain budget a
//! start spends.

use crate::cue::{Cue, CueKind, FadeSpec, SecondTrigger};
use crate::model::{CueId, CueListId};

use super::audition::Route;
use super::run::{Exit, GroupRun, Loaded, Phase, Run, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, EngineWarning, StopFade};
use super::waiting::Halted;
use super::{Ctx, CueEngine, release};

/// How a stop ends a cue's sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum StopHow {
    /// At once; its effects ring until they have died away.
    Ring,
    /// At once, effects included, and whatever its earlier runs still sound.
    Cut,
    /// Fading out, to silence. Of no length: as `Ring`.
    Fade(FadeSpec),
}

impl CueEngine {
    // ----- operations (CUE-05) -----

    /// Whether the call may start another cue. When the budget is spent, the limit is recounted
    /// once per call (calls skip the count when nothing was signalled, see `model_changed`): if
    /// cues were added without the signal the limit was too low, and the budget is raised to the
    /// real one instead of dropping a legitimate start. A genuine cycle (the recount agrees) costs
    /// one recount per call.
    pub(super) fn budget_left(&mut self, cx: &mut Ctx) -> bool {
        if cx.budget > 0 {
            return true;
        }
        if !cx.limit_verified {
            cx.limit_verified = true;
            let fresh = Self::chain_limit(cx.ws);
            if fresh > cx.limit {
                cx.budget = fresh - cx.limit;
                cx.limit = fresh;
                self.limit = fresh;
                self.note_unsignalled();
                return true;
            }
        }
        false
    }

    /// Starts `cue` at sample `at`. On a cue that is already active its second-trigger option
    /// applies (`second.rs`); with `nothing` the trigger is ignored, or a paused cue resumes.
    /// `route` says whether it plays in the show or as an audition, and is asked of every caller:
    /// what a cue starts goes the way the cue itself does.
    pub(super) fn start(&mut self, cue: CueId, at: SampleTime, route: Route, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return cx.warn(EngineWarning::UnknownCue { cue });
        };
        if !self.takes(cue, route, cx) {
            return;
        }
        self.touch(cue);
        if self.passes_over(cue, cx.ws) {
            let state = self.state(cue);
            return cx.warn(EngineWarning::TriggerIgnored { cue, state });
        }
        if !self.clear_lost_to_start(cue, at, cx) {
            return cx.warn(EngineWarning::CueBroken { cue });
        }
        let panicked = matches!(self.slots.get(&cue), Some(Slot::Active(r)) if r.panicked);
        // Triggers that start nothing cost no budget: the budget is shared by every call at one
        // `now`, so ignored triggers (a stuck controller key) must not use it up for a GO. A
        // cycle still ends, since each of its laps creates or resumes a runtime, which is charged
        // below (a second trigger that restarts or moves a playlist on is charged for its
        // start), and a trigger back to an active cue starts nothing else.
        match self.start_path(model) {
            StartPath::Refused => return cx.warn(EngineWarning::CueBroken { cue }),
            StartPath::Skipped => return,
            StartPath::Trigger(option) => return self.second_trigger(cue, option, at, cx),
            StartPath::Resume | StartPath::Fresh => {}
        }
        if !self.budget_left(cx) {
            return cx.warn(EngineWarning::ChainLimit {
                cue,
                limit: cx.limit,
            });
        }
        cx.budget -= 1;
        if panicked {
            self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Cut, cx));
        }
        let before = self.state(cue);
        let (run, split, voice, seek) = match self.slots.get(&cue) {
            Some(Slot::Broken(_) | Slot::Lost(_)) => {
                return cx.warn(EngineWarning::CueBroken { cue });
            }
            // Also a broken one: its frozen timers (a pending auto-continue) run again.
            Some(Slot::Active(run)) if run.paused_at.is_some() => {
                return self.resume_tree(cue, at, cx);
            }
            Some(Slot::Active(run)) if run.is_broken() => {
                return cx.warn(EngineWarning::CueBroken { cue });
            }
            Some(Slot::Active(run)) => {
                return cx.warn(EngineWarning::TriggerIgnored {
                    cue,
                    state: run.state(),
                });
            }
            Some(Slot::Loaded(loaded)) => (
                loaded.run,
                (
                    loaded.pre_wait_left,
                    loaded.action_offset,
                    loaded.pre_wait_total,
                ),
                if loaded.voice {
                    Voice::Loaded
                } else {
                    Voice::None
                },
                loaded.seek,
            ),
            None => {
                let pre_wait = cx.secs(model.pre_wait, &self.config);
                (self.new_run(), (pre_wait, 0, pre_wait), Voice::None, None)
            }
        };
        let (pre_wait_left, action_offset, pre_wait_total) = split;
        let until = at.saturating_add(pre_wait_left);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let group = matches!(model.kind, CueKind::Group { .. }).then(GroupRun::default);
        if group.is_some() {
            // A new run of the group waits only on its own tree: a child started on its own
            // while the group was idle and dragged out since does not hold it.
            self.release_moved_runs(cue, cx.ws);
        }
        self.continued.remove(&cue);
        let mut new = Run::new(run, seq, Phase::PreWait { until }, group);
        new.action_offset = action_offset;
        new.seek = seek;
        new.pre_wait_total = pre_wait_total;
        new.voice = voice;
        new.started = at;
        new.started_in = super::group::ancestors(cx.ws, cue).first().copied();
        // A statically broken cue does not start, but keeps its timing as a disarmed cue does,
        // so its auto-continue fires on schedule (user decision).
        let route = self.take_route(cue, voice, route);
        if self.refuses(cue, route, cx) {
            self.warn_refused(cue, route, cx);
            new.static_broken = true;
        }
        self.slots.insert(cue, Slot::Active(new));
        self.started.push(cue);
        self.note_start(cue);
        self.report(cue, before, at, cx);
        if self.played.insert(cue) {
            cx.out.push(Action::PlayedChanged { cue, played: true });
        }
        self.release_panicking_parents(cue, at, cx);
    }

    /// What a start of `cue` does with the runtime it has now, before anything changes. The
    /// playlist's next-child mark goes by it too, so the mark names what a start plays.
    pub(super) fn start_path(&self, cue: &Cue) -> StartPath {
        let slot = self.slots.get(&cue.id);
        match slot {
            Some(Slot::Lost(_)) if !self.lost_may_clear(cue.id) => return StartPath::Refused,
            Some(Slot::Broken(_)) => return StartPath::Refused,
            // A cue fading out in a panic is not active for the second-trigger rule: the trigger
            // ends that fade at once and starts the cue afresh. A paused cue resumes whatever
            // its option (QLab check S1): the option applies only to a cue that is playing (or
            // waiting); a broken run is refused unless paused (its frozen timers then run on).
            Some(Slot::Active(run)) if !run.panicked && run.paused_at.is_none() => {
                return if run.is_broken() {
                    StartPath::Refused
                } else {
                    StartPath::Trigger(cue.second_trigger.effective(&cue.kind))
                };
            }
            Some(Slot::Active(run)) if !run.panicked => return StartPath::Resume,
            _ => {}
        }
        // A skipped cue (disarmed, "skip if disarmed") is not there (QLab 5, manual p. 128): a
        // trigger starts nothing and no continue of its own fires. One still running from before
        // it was disarmed took its second trigger above; one fading out in a panic is let go on
        // fading, not restarted.
        if self.is_skipped(cue) {
            StartPath::Skipped
        } else {
            StartPath::Fresh
        }
    }

    /// A GO has moved the list's playhead: the cue it now stands on is loaded if it is set to
    /// auto-load (QLab 5, manual p. 128). Measured in QLab 5.6.5: it loads as the GO moves the
    /// playhead onto it, not when the playhead is put there by hand, nor when the cue before it
    /// is started without a GO. Only an idle one, armed and without problems: one already
    /// loaded, running or broken is left as it is, and a disarmed or broken cue would play
    /// nothing, so loading it would only show a loaded mark that means nothing. It loads the cue
    /// alone (a group: the children its action starts first), not the rest of its sequence.
    /// A list set to auto-load does so for whichever cue it is.
    pub(super) fn auto_load_at_playhead(&mut self, list: CueListId, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(next) = self.playhead(list).and_then(|id| ws.find_cue(id)) else {
            return;
        };
        let whole_list = (ws.cue_lists.iter()).any(|l| l.id == list && l.settings.auto_load);
        if !(next.auto_load || whole_list)
            || !self.is_armed(next)
            || self.slots.contains_key(&next.id)
            || self.has_problems(next.id)
        {
            return;
        }
        // The cue alone (and a group's first children): auto-load is a head start for the coming GO,
        // not a load of the sequence (Q576).
        self.load_tree(next.id, 0.0, false, Route::Show, cx);
    }

    /// Forgets that `cue` was started: its row shows its first colour again.
    pub(super) fn forget_played(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.played.remove(&cue) {
            cx.out.push(Action::PlayedChanged { cue, played: false });
        }
    }

    /// Stops one cue (a group: itself only; `stop_tree` stops its descendants first).
    pub(super) fn stop_one(&mut self, cue: CueId, how: StopHow, _: Halted, cx: &mut Ctx) {
        if self.started_since(cue) {
            return;
        }
        self.ended_ahead.remove(&cue);
        let before = self.state(cue);
        let now = cx.now;
        let fade_out = match how {
            StopHow::Fade(f) => Some(f),
            StopHow::Ring | StopHow::Cut => None,
        };
        let frames = fade_out.map_or(0, |f| cx.secs(f.duration, &self.config));
        let rate = self.config.sample_rate().get();
        self.release_moved_runs(cue, cx.ws);
        let busy_children = self.any_busy_child(cue);
        match self.slots.get_mut(&cue) {
            None | Some(Slot::Broken(_)) => return,
            Some(Slot::Active(run)) if run.broken.is_some() => {
                // It owns no voice; stopping cancels its pending auto-continue.
                if let Some(reason) = run.broken {
                    let started_in = run.started_in;
                    self.slots.insert(cue, Slot::Broken(reason));
                    cx.vacated.push((started_in, now, Exit::Stopped));
                }
                return self.report(cue, before, now, cx);
            }
            // Started broken: it owns no voice; stopping ends it (and its pending continue).
            Some(Slot::Active(run)) if run.static_broken => {}
            // A group whose children are fading out ends when the last of them has stopped.
            // Only during its action: a group that has not reached it (pre-wait) stops at once,
            // so its pending action can never start children after the stop.
            Some(Slot::Active(run @ Run { group: Some(_), .. }))
                if frames > 0
                    && busy_children
                    && run.paused_at.is_none()
                    && matches!(run.phase, Phase::Action { .. }) =>
            {
                if let Some(g) = run.group.as_mut()
                    && !g.stopping
                {
                    g.stopping = true;
                    run.post_wait = None;
                    run.follow = false;
                    return self.report(cue, before, now, cx);
                }
            }
            Some(Slot::Active(run))
                if frames > 0
                    && run.stop_end.is_none()
                    && run.paused_at.is_none()
                    && matches!(run.phase, Phase::Action { .. }) =>
            {
                if let (Voice::Started { at: started, .. }, Some(curve)) =
                    (run.voice, fade_out.map(|f| f.curve))
                {
                    let at = run.commit(now.max(started));
                    cx.out.push(Action::StopVoice {
                        cue,
                        run: run.run,
                        at,
                        fade: Some(StopFade { frames, curve }),
                        ring: false,
                    });
                    run.stop_end = Some(at.saturating_add(frames));
                    super::others::hold_duck(cue, run, at, rate, cx);
                    run.post_wait = None;
                    run.follow = false;
                    // A stopped target cancels a pending devamp and its next cue.
                    run.devamp = None;
                    return self.report(cue, before, now, cx);
                }
            }
            Some(_) => {}
        }
        if let Some(slot) = self.remove_slot(cue, now, Exit::Stopped, cx) {
            let mut ring = false;
            // Not of a stop asked to fade (a paused cue has nothing to fade, and ends at once),
            // nor of a cue fading out already: both end in silence.
            if how != StopHow::Cut
                && frames == 0
                && let Slot::Active(run) = &slot
                && let Voice::Started { at: started, .. } = run.voice
                && run.stop_end.is_none()
            {
                let at = now.max(started).max(run.committed);
                ring = run.may_ring() && !run.is_silent(at);
                if ring {
                    self.leave_tail(cue, run.run, at, at);
                }
            }
            release(cue, &slot, ring, cx);
        }
        self.report(cue, before, now, cx);
    }

    pub(super) fn pause_one(&mut self, cue: CueId, _: Halted, cx: &mut Ctx) {
        if self.started_since(cue) {
            return;
        }
        let before = self.state(cue);
        let now = cx.now;
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if run.paused_at.is_some() || run.stop_end.is_some() || run.is_group_stopping() {
            return;
        }
        // Not before a command already committed for the voice in the lookahead window (a ramp,
        // a devamp): the pause comes after it, and the timers freeze there.
        let now = now.max(run.committed);
        run.paused_at = Some(now);
        if let (Voice::Started { at: started, .. }, Phase::Action { .. }) = (run.voice, run.phase) {
            let at = run.commit(now.max(started));
            cx.out.push(Action::PauseVoice {
                cue,
                run: run.run,
                at,
                offset: run.position(at),
            });
        }
        // A paused Fade cue holds its ramps where they are.
        if let Some(fade) = run.fade.clone() {
            let seq = run.seq;
            self.hold_fade(cue, seq, &fade, now, true, cx);
        }
        self.report(cue, before, now, cx);
    }

    /// Resumes a paused cue as of sample `at`: every timer keeps the time it had left. A cue
    /// left paused by a lost device has nothing to resume: its mark clears and it is idle
    /// (QLab 5; it shows broken while its device is away).
    pub(super) fn resume_one(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if self.comes_late(cue, cx.ws) {
            return;
        }
        let before = self.state(cue);
        let now = cx.now;
        if matches!(self.slots.get(&cue), Some(Slot::Lost(_))) {
            self.slots.remove(&cue);
            return self.report(cue, before, at, cx);
        }
        // Only a paused cue takes a fresh id (a resume of anything else changes nothing).
        if !matches!(self.slots.get(&cue), Some(Slot::Active(run)) if run.paused_at.is_some()) {
            return;
        }
        let fresh = self.new_run();
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let Some(paused_at) = run.paused_at.take() else {
            return;
        };
        self.note_start(cue);
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        // Where the action was frozen. A resume dated before the pause (a trigger from a late
        // deadline, or an input before a pause committed in the lookahead window) resumes as of
        // the pause: nothing for the voice goes backwards in time.
        // A pause from before the clock went back says where the action froze, not when.
        // The voice may have been paused up to a lookahead before `paused_at` (the binary silences
        // it as soon as it can).
        let (at, since) = if std::mem::take(&mut run.paused_on_old_clock) {
            (at, 0)
        } else {
            let since = paused_at.saturating_sub(self.config.lookahead());
            (at.max(paused_at), since)
        };
        let offset = run.position(paused_at);
        run.shift(at.saturating_sub(paused_at));
        let mut devamp = None;
        if let (Voice::Started { .. }, Phase::Action { .. }) = (run.voice, run.phase) {
            let voice_at = run.commit(at.max(now));
            // The resumed voice is a new segment with its own id: feedback still on its way for
            // the paused one (e.g. the end report of a pause carried out as a stop) is then
            // stale and ignored, whenever it arrives.
            cx.out.push(Action::ResumeVoice {
                cue,
                run: fresh,
                paused: run.run,
                at: voice_at,
                offset,
            });
            run.run = fresh;
            let first = match run.voice {
                Voice::Started { first, .. } => first,
                Voice::None | Voice::Loaded => voice_at,
            };
            run.voice = Voice::Started {
                at: voice_at,
                from: offset,
                first,
            };
            // A known end follows the voice, which resumes on its own sample.
            if let (Some(end), Phase::Action { start, .. }) = (run.planned_end(), run.phase) {
                run.phase = Phase::Action {
                    start,
                    end: Some(end),
                };
            }
            // What the Fades and ducks did to its levels while it was paused is there on the
            // resume (QLab check F3), and goes on from there.
            super::seek::regive_levels(cue, run, voice_at, Some(since), cx);
            // A devamp still pending is sent again for the resumed segment (QLab keeps it
            // through a pause); answers for the paused segment's id are stale.
            if let Some(d) = run.devamp.as_mut() {
                (d.at, d.sent) = (None, voice_at);
                devamp = Some(Action::DevampVoice {
                    cue,
                    run: fresh,
                    at: voice_at,
                    stop: d.stop,
                });
            }
        }
        cx.out.extend(devamp);
        if run.fade.is_some() {
            self.resume_fade(cue, at, cx);
        }
        self.report(cue, before, at, cx);
    }

    pub(super) fn load(&mut self, cue: CueId, time: f64, route: Route, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return cx.warn(EngineWarning::UnknownCue { cue });
        };
        if !self.takes(cue, route, cx) {
            return;
        }
        // A skipped cue is not there to load.
        if self.is_skipped(model) {
            return;
        }
        if !self.clear_lost_to_start(cue, cx.now, cx) {
            return cx.warn(EngineWarning::CueBroken { cue });
        }
        if matches!(self.slots.get(&cue), Some(Slot::Loaded(_)) | None)
            && self.refuses(cue, route, cx)
        {
            return self.warn_refused(cue, route, cx);
        }
        match self.slots.get(&cue) {
            Some(Slot::Broken(_) | Slot::Lost(_)) => {
                return cx.warn(EngineWarning::CueBroken { cue });
            }
            Some(Slot::Active(run)) if run.is_broken() => {
                return cx.warn(EngineWarning::CueBroken { cue });
            }
            Some(Slot::Active(_)) => return cx.warn(EngineWarning::LoadIgnored { cue }),
            Some(Slot::Loaded(_)) | None => {}
        }
        let before = self.state(cue);
        if let Some(old) = self.slots.remove(&cue) {
            release(cue, &old, false, cx);
        }
        self.take_route(cue, Voice::None, route);
        let run = self.new_run();
        let offset = cx.secs(time, &self.config);
        let voice = self.is_armed(model) && model.kind.has_media();
        // The split between pre-wait and action is fixed here, for the stream and the start.
        let pre_wait = cx.secs(model.pre_wait, &self.config);
        let (pre_wait_left, action_offset) = if offset < pre_wait {
            (pre_wait - offset, 0)
        } else {
            (0, offset - pre_wait)
        };
        if voice {
            cx.out.push(Action::LoadVoice {
                cue,
                run,
                offset: action_offset,
            });
        }
        self.slots.insert(
            cue,
            Slot::Loaded(Loaded {
                run,
                pre_wait_left,
                action_offset,
                pre_wait_total: pre_wait,
                voice,
                seek: None,
            }),
        );
        self.loaded_now.push(cue);
        self.report(cue, before, cx.now, cx);
    }

    /// Before a start or a load of `cue`: a mark left by a lost device clears once the device
    /// is back (a group's at once), so the cue starts from its beginning (QLab 5). `false` while
    /// the device is still away: the start is refused as for any cue on a missing device and the
    /// mark stays.
    pub(super) fn clear_lost_to_start(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) -> bool {
        if !matches!(self.slots.get(&cue), Some(Slot::Lost(_))) {
            return true;
        }
        if !self.lost_may_clear(cue) {
            return false;
        }
        let before = self.state(cue);
        self.slots.remove(&cue);
        self.report(cue, before, at, cx);
        true
    }

    pub(super) fn reset_one(&mut self, cue: CueId, _: Halted, cx: &mut Ctx) {
        if self.started_since(cue) {
            return;
        }
        let before = self.state(cue);
        self.continued.remove(&cue);
        self.ended_ahead.remove(&cue);
        if let Some(slot) = self.remove_slot(cue, cx.now, Exit::Stopped, cx) {
            release(cue, &slot, false, cx);
        }
        self.report(cue, before, cx.now, cx);
    }
}

/// What a start does with a cue's runtime ([`CueEngine::start_path`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartPath {
    /// Broken (or on a device still away): refused, its runtime left as it is.
    Refused,
    /// Skipped: nothing starts, its runtime left as it is.
    Skipped,
    /// Playing or waiting: its second trigger, with this option.
    Trigger(SecondTrigger),
    /// Paused: it resumes.
    Resume,
    /// A new run (one fading out in a panic is stopped first).
    Fresh,
}
