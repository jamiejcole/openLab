// SPDX-License-Identifier: GPL-3.0-or-later

//! Deadlines: each due cue steps through pre-wait, action and post-wait, its action begins, and
//! its continue fires.

use crate::cue::{ContinueMode, CueKind};
use crate::model::{CueId, Workspace};

use super::run::{self, Exit, Phase, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, BrokenReason, CueState, EngineWarning, RunId};
use super::{Ctx, CueEngine, level, starts_next_on_devamp};

impl CueEngine {
    // ----- timers -----

    /// Carries out every deadline up to the horizon, earliest first, each at its own sample.
    pub(super) fn advance(&mut self, cx: &mut Ctx) {
        // What the call has no room for stays due (`queue.rs`).
        // Those fading out first: a timed one that ends after them is then over, not fading.
        self.end_panicked_previews(false, cx);
        self.end_timed_previews(cx);
        self.end_tails(cx);
        while let Some((cue, at)) = self.earliest_due(cx.horizon) {
            if self.call_is_full(cx) {
                break;
            }
            if self.sends_on(cue, at) {
                self.send_next(cue, cx);
                continue;
            }
            self.step(cue, at, cx);
            self.drain(cx);
        }
        // A cue reached by a continue can have been panicked, its tail with a fade that ends
        // within the horizon.
        self.end_tails(cx);
    }

    pub(super) fn earliest_due(&mut self, horizon: SampleTime) -> Option<(CueId, SampleTime)> {
        let next = self.slots.due();
        next.filter(|(at, _)| *at <= horizon)
            .map(|(at, id)| (id, at))
    }

    /// Whether the deadline of `cue` on `at` is a Network cue's next message (before its action
    /// end or post-wait on the same sample: the last message goes out on the end).
    fn sends_on(&self, cue: CueId, at: SampleTime) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run))
            if run.stop_end.is_none() && run.send_due().is_some_and(|d| d <= at))
    }

    /// Carries out the deadline of `cue` that falls on `at`.
    fn step(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let before = self.state(cue);
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if run.stop_end.is_some_and(|end| end <= at) {
            self.remove_slot(cue, at, Exit::Stopped, cx);
            return self.report(cue, before, at, cx);
        }
        if let Some(d) = run.devamp
            && d.at.is_some_and(|left| left <= at)
        {
            // The voice leaves its loop here: the Devamp cue's next cue starts on this sample.
            run.devamp = None;
            if d.start_next {
                self.continue_after(d.by, at, cx);
            }
            return;
        }
        if self.blend_step(cue, at, cx) {
            return;
        }
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if let Phase::PreWait { until } = run.phase {
            if until <= at {
                self.begin_action(cue, at, cx);
            }
            return;
        }
        if run.post_wait.is_some_and(|p| p <= at) {
            run.post_wait = None;
            self.settle(cue, at, cx);
            self.report(cue, before, at, cx);
            return self.continue_after(cue, at, cx);
        }
        if let Phase::Action { end: Some(end), .. } = run.phase
            && end <= at
        {
            // A group's action has an end only while a halted playlist waits out its broken
            // child's nominal end (`halt_playlist`).
            if run.group.is_some() {
                return self.resolve_group(cue, Exit::Completed, at, cx);
            }
            let left = run.has_left();
            // Silent by now, its effects with it: what more its voice would play is cut.
            let falls = run.is_falling();
            let cut = left && run.blend.as_ref().is_some_and(|b| b.cut);
            if falls && run.has_voice() && (cut || run.may_ring()) {
                let at = run.commit(at.max(cx.now));
                cx.out.push(Action::StopVoice {
                    cue,
                    run: run.run,
                    at,
                    fade: None,
                    ring: false,
                });
            }
            let rings = (run.may_ring() && !falls).then_some((run.run, run.committed));
            run.phase = Phase::Done;
            run.net = None;
            // The voice leaves its loop here at the latest, whether the devamp sent to it has
            // been answered yet or not.
            let devamp = run.devamp.take();
            let rate = run.rate(at);
            let played = run.voice != Voice::None;
            let ended = run.run;
            // An audio action ended on its known length: its voice is done with, and the
            // mixer's report that follows is stale.
            run.voice = Voice::None;
            run.length = None;
            let follow = run.follow;
            let seq = run.seq;
            let started_in = run.started_in;
            // A playlist child that broke while paused: its playlist hears of it now.
            let halt = run.broke_paused.take().and_then(|b| b.halt);
            let fades = run.fade.is_some();
            // Its file's end, whatever its effects still sound.
            if let Some((ended, committed)) = rings {
                self.leave_tail(cue, ended, at, committed);
            }
            if fades {
                self.fade_finish(cue, at, cx);
                // Stopping its target stopped the Fade cue too (it is inside the group); that
                // stop reported it.
                if !matches!(self.slots.get(&cue), Some(Slot::Active(r)) if r.seq == seq) {
                    return;
                }
            }
            self.settle(cue, at, cx);
            self.report(cue, before, at, cx);
            if played && !cut {
                self.slots.outlast(cue, ended);
            }
            if played && !cut && devamp.is_none() && at > cx.now {
                self.ended_ahead.insert(cue, (at, rate));
            }
            if follow {
                self.continue_after(cue, at, cx);
            }
            if let Some(d) = devamp {
                // Not answered: by the slice under way when it was sent.
                let left = match d.at {
                    Some(left) => Some(left.min(at)),
                    None => self.loop_left(cx.ws, cue, (d.sent, at), rate),
                };
                match left {
                    Some(left) if d.start_next => self.continue_after(d.by, left, cx),
                    Some(_) => {}
                    None => cx.warn(EngineWarning::DevampIgnored { cue }),
                }
            }
            if let Some(rest) = halt {
                self.halt_playlist(cue, seq, started_in, rest.map(|r| at.saturating_add(r)), cx);
            }
            if !left {
                self.child_action_done(cue, seq, started_in, at, cx);
            }
        }
    }

    /// The pre-wait has elapsed: the action starts on sample `at`.
    fn begin_action(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let before = self.state(cue);
        let ws = cx.ws;
        let Some(model) = self.cue_in(ws, cue) else {
            // Cannot happen (missing cues are dropped at the start of each call), but a run left
            // due would never let the deadline loop move on.
            self.remove_slot(cue, at, Exit::Stopped, cx);
            return self.report(cue, before, at, cx);
        };
        let post_wait = cx.secs(model.effective_post_wait(), &self.config);
        // A run that broke during its pre-wait, or a cue that has static problems now, skips its
        // action but keeps its timing.
        let route = self.route_of(cue);
        let problems = self.refuses(cue, route, cx);
        // An audition whose output has gone since it started says so once, here.
        if problems
            && self.side.is_some()
            && matches!(self.slots.get(&cue), Some(Slot::Active(r)) if !r.is_broken())
        {
            self.warn_refused(cue, route, cx);
        }
        // Broke at run time (feedback during its pre-wait): it never auto-follows (rule 2),
        // unless it failed before playing anything (skipped, as for static problems).
        let failed = matches!(self.slots.get(&cue),
            Some(Slot::Active(r)) if r.broken.is_some() && !r.unplayed);
        let broken =
            problems || matches!(self.slots.get(&cue), Some(Slot::Active(r)) if r.is_broken());
        let skipped = !self.is_armed(model) || broken;
        let act = match &model.kind {
            _ if skipped => Act::Silent(0),
            // A Video cue's picture is a voice too: the binary plays it on the stage host.
            // A Timecode cue's LTC is a voice the binary plays on its patch.
            // A Mic cue's live input is a voice the binary plays from its input patch.
            CueKind::Audio { .. }
            | CueKind::Mic { .. }
            | CueKind::Video { .. }
            | CueKind::Text { .. }
            | CueKind::Timecode { .. } => Act::Voice,
            CueKind::Wait { duration } => Act::Silent(cx.secs(*duration, &self.config)),
            CueKind::Memo => Act::Silent(0),
            CueKind::Group { .. } => Act::Group,
            CueKind::Fade { duration, .. } => Act::Fade(cx.secs(*duration, &self.config)),
            CueKind::Start { .. }
            | CueKind::Stop { .. }
            | CueKind::Pause { .. }
            | CueKind::Load { .. }
            | CueKind::Reset { .. }
            | CueKind::Devamp { .. }
            | CueKind::GoTo { .. }
            | CueKind::Arm { .. }
            | CueKind::Disarm { .. }
            | CueKind::Target { .. } => Act::Control,
            CueKind::Network {
                send, destination, ..
            } if send.is_timed(ws.network_message_type(*destination)) => {
                Act::Resend(cx.secs(send.duration, &self.config))
            }
            CueKind::Network { .. } => Act::Send,
            CueKind::Midi { message, .. } if message.is_timed() => {
                Act::Resend(cx.secs(message.duration, &self.config))
            }
            CueKind::Midi { .. } => Act::Send,
        };
        // QLab: a Devamp cue's "start next cue" is its continue, fired when the loop is left
        // (see `devamp`), so its own continue mode does not also start the next cue. A broken
        // one sends no devamp, so, like a disarmed one, its own continue mode applies.
        let continue_mode = if starts_next_on_devamp(model, self.is_armed(model) && !broken) {
            ContinueMode::DoNotContinue
        } else {
            self.effective_continue(ws, model)
        };
        let now = cx.now;
        let loops = super::fade::loops_forever(self, cx.ws, &model.kind);
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let offset = run.action_offset;
        if problems && run.broken.is_none() {
            run.static_broken = true;
        }
        match act {
            Act::Voice => {
                let voice_at = run.commit(at.max(now));
                if at < now {
                    cx.warn(EngineWarning::LateStart {
                        cue,
                        late_by: now - at,
                    });
                }
                // Loaded or moved by a seek: the stream starts at that point of the file. One
                // loaded there already is used; otherwise (not loaded, or disarmed when it was)
                // it is loaded now.
                if let Some(position) = run.seek.take()
                    && run.voice != Voice::Loaded
                {
                    cx.out.push(Action::LoadVoiceAt {
                        cue,
                        run: run.run,
                        position,
                    });
                }
                cx.out.push(Action::StartVoice {
                    cue,
                    run: run.run,
                    at: voice_at,
                    offset,
                });
                run.voice = Voice::Started {
                    at: voice_at,
                    from: offset,
                    first: voice_at,
                };
                // The binary starts the voice with the model's effects and levels as they are now.
                run.effects = super::effects::RunEffects::of(&model.kind);
                if let Some(levels) = model.kind.levels() {
                    run.given = Some(run::Given {
                        model: levels.clone(),
                        played: level::played(levels),
                        playback: model.kind.playback(),
                        may_ring: (model.kind.effects()).is_some_and(|e| super::effects::any_on(e)),
                    });
                }
            }
            Act::Send => {
                // A cue with a message that cannot be sent has a problem and does not get here.
                if let CueKind::Network {
                    destination,
                    address,
                    args,
                    send,
                } = &model.kind
                    && let Ok(message) =
                        send.single_message(ws.network_message_type(*destination), address, args)
                {
                    cx.out.extend(route.send(Action::SendNetwork {
                        cue,
                        at,
                        destination: *destination,
                        message,
                    }));
                }
                if let CueKind::Midi {
                    patch: Some(patch),
                    message,
                } = &model.kind
                    && let Ok(bytes) = message.single_message()
                {
                    cx.out.extend(route.send(Action::SendMidi {
                        cue,
                        at,
                        patch: *patch,
                        bytes,
                    }));
                }
                if run.voice == Voice::Loaded {
                    cx.out.push(Action::UnloadVoice { cue, run: run.run });
                }
                run.voice = Voice::None;
            }
            Act::Resend(length) => {
                // Its messages are deadlines from here: the first is due on `at`.
                let rate = u64::from(self.config.sample_rate().get());
                run.net = super::send::NetRun::new(&model.kind, length, rate, offset).map(Box::new);
                if run.voice == Voice::Loaded {
                    cx.out.push(Action::UnloadVoice { cue, run: run.run });
                }
                run.voice = Voice::None;
            }
            Act::Silent(_) | Act::Group | Act::Fade(_) | Act::Control => {
                if run.voice == Voice::Loaded {
                    cx.out.push(Action::UnloadVoice { cue, run: run.run });
                }
                run.voice = Voice::None;
            }
        }
        // A Fade following a looping path goes round until it is stopped: no end. Only a path it
        // can follow on a Video target loops; any other Fade ends after its duration.
        // A Network cue's 2D fade round a looping path is endless too (QLab 5 manual p. 369).
        let loops = loops || run.net.as_ref().is_some_and(|n| n.is_looped());
        run.phase = Phase::Action {
            start: at,
            end: match act {
                Act::Fade(_) | Act::Resend(_) if loops => None,
                Act::Silent(d) | Act::Fade(d) | Act::Resend(d) => {
                    Some(at.saturating_add(d.saturating_sub(offset)))
                }
                Act::Control | Act::Send => Some(at),
                Act::Voice | Act::Group => None,
            },
        };
        run.post_wait = (continue_mode == ContinueMode::AutoContinue)
            .then(|| at.saturating_add(post_wait.saturating_sub(offset)));
        run.post_wait_total = post_wait;
        // A Wait or Fade that acts is timed by its duration, which an edit can change while it
        // runs (a disarmed or broken one has no action to re-time).
        run.duration = match (act, &model.kind) {
            (Act::Fade(d), _) | (Act::Silent(d), CueKind::Wait { .. }) if !skipped => Some(d),
            _ => None,
        };
        // A cue skipped for static problems follows as a disarmed one does (QLab 5: GO on a
        // broken auto-follow cue starts the next cue); one that broke at run time does not.
        run.follow = !failed && continue_mode == ContinueMode::AutoFollow;
        if !skipped {
            self.begin_blend(model, cx);
        }
        self.start_live(model, cx);
        self.settle(cue, at, cx);
        self.report(cue, before, at, cx);
        // On its action start (after the pre-wait), as the duck does (QLab 5, manual p. 130); a
        // disarmed or broken cue acts on nothing.
        if !skipped && model.fade_and_stop_others.enabled {
            self.as_of(at, cx, |e, cx| e.fade_and_stop_others(cue, cx));
        }
        // A voice started while another cue ducks its list starts ducked.
        if act == Act::Voice {
            self.duck_new_voice(cue, cx);
        }
        // From the action start too (QLab 5, manual p. 130: after the pre-wait).
        if !skipped && model.duck_others.enabled {
            self.start_duck(cue, at, cx);
        }
        // The cue is in its action while it acts, so a trigger cycle back to it is ignored.
        match act {
            Act::Group => self.start_children(cue, at, cx),
            Act::Fade(_) => self.fade_begin(cue, at, cx),
            Act::Control => self.control(cue, at, cx),
            Act::Voice | Act::Silent(_) | Act::Send | Act::Resend(_) => {}
        }
    }

    /// Triggers the cue after `cue` in its list or group, on sample `at`. Inside timeline,
    /// playlist and random groups the group runs its children, so nothing is triggered.
    pub(super) fn continue_after(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if !self.chains_siblings(cx.ws, cue) {
            return;
        }
        if self
            .cue_in(cx.ws, cue)
            .is_some_and(|c| matches!(c.kind, CueKind::Group { .. }))
        {
            self.continued.insert(cue);
        }
        if let Some(next) = self.next_sibling(cx.ws, cue) {
            self.start(next, at, self.route_of(cue), cx);
        }
    }

    /// The cue after `cue` among its siblings, passing over skipped ones (disarmed with "skip
    /// if disarmed": as if they were not there).
    pub(super) fn next_sibling(&self, ws: &Workspace, cue: CueId) -> Option<CueId> {
        self.after(ws, cue)?
            .iter()
            .find(|c| !self.is_skipped(c))
            .map(|c| c.id)
    }

    /// Forgets a run that has nothing left to do (on sample `at`); a broken one stays broken.
    pub(super) fn settle(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if let Some(Slot::Active(run)) = self.slots.get(&cue)
            && run.is_finished()
        {
            // A run skipped for static problems completed as far as its group is concerned (it
            // is passed over, as a disarmed cue is); one that broke at run time did not.
            let failed = run.group.as_ref().is_some_and(|g| g.failed);
            let started_in = run.started_in;
            let is_group = run.group.is_some();
            // Nor does it count that one has failed that the playlist had left already.
            let left = run.has_left();
            let exit = if !left && ((run.broken.is_some() && !run.unplayed) || failed) {
                Exit::Broken
            } else {
                Exit::Completed
            };
            match run.broken {
                // Its device is back already: nothing keeps it from playing.
                Some(BrokenReason::DeviceLost) if self.device_back(cue) => self.slots.remove(&cue),
                Some(reason) => self.slots.insert(cue, Slot::Broken(reason)),
                None => self.slots.remove(&cue),
            };
            cx.vacated.push((started_in, at, exit));
            if is_group {
                self.release_moved_runs(cue, cx.ws);
            }
        }
    }

    /// Removes a cue's runtime; if it was active, its group hears that it ended on `at`.
    pub(super) fn remove_slot(
        &mut self,
        cue: CueId,
        at: SampleTime,
        exit: Exit,
        cx: &mut Ctx,
    ) -> Option<Slot> {
        let slot = self.slots.remove(&cue)?;
        if let Slot::Active(run) = &slot {
            cx.vacated.push((run.started_in, at, exit));
            // A Fade cue stopped mid-fade leaves its targets' levels where they are.
            if let Some(fade) = &run.fade {
                self.hold_fade(cue, run.seq, fade, at.max(cx.now), false, cx);
            }
            if run.group.is_some() {
                self.release_moved_runs(cue, cx.ws);
            }
        }
        Some(slot)
    }

    pub(super) fn report(&mut self, cue: CueId, before: CueState, at: SampleTime, cx: &mut Ctx) {
        self.end_duck_if_over(cue, at, cx);
        let state = self.state(cue);
        // A cue shown broken at rest stays so as it fails, and as the failure is cleared: told all
        // the same, as the reason goes with the state.
        let failed = state == CueState::Broken && self.broken_reason(cue).is_some();
        let was_failed = if failed {
            !self.told_failed.insert(cue)
        } else {
            self.told_failed.remove(&cue)
        };
        if state != before || failed != was_failed {
            cx.out.push(Action::StateChanged { cue, state, at });
        }
        self.settle_problems(cue, cx);
    }

    pub(super) fn new_run(&mut self) -> RunId {
        let run = RunId(self.next_run);
        self.next_run = self.next_run.saturating_add(1);
        run
    }
}

/// What a cue's action does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    /// Plays a voice; completes on feedback.
    Voice,
    /// Completes after this many samples.
    Silent(SampleTime),
    /// Fades its target's levels; completes after this many samples.
    Fade(SampleTime),
    /// Acts on its target at once and completes.
    Control,
    /// Sends a Network cue's OSC message and completes at once.
    Send,
    /// Sends a Network cue's message at its rate; completes after this many samples.
    Resend(SampleTime),
    /// Runs the group's children; completes when none is busy.
    Group,
}
