// SPDX-License-Identifier: GPL-3.0-or-later

use openlab_core::{Medium, SeekOf};

use super::*;

impl Voices {
    /// Carries out one engine action; non-voice actions are ignored.
    pub fn apply(&mut self, action: &Action, env: &mut Env<'_>, fx: &mut Effects) {
        // A Timecode cue's LTC has no levels: no ramp, duck or panic fade moves it, and a stop
        // ends it at once (a fade would send damaged timecode).
        if let Action::StopVoice { cue, run, at, .. } | Action::PreviewStop { cue, run, at, .. } =
            *action
            && is_timecode(env, cue)
        {
            return self.stop(run, (at, None, false), env.floor, fx);
        }
        if let Action::Ramp { cue, .. }
        | Action::DuckVoice { cue, .. }
        | Action::CrossVoice { cue, .. } = *action
            && is_timecode(env, cue)
        {
            return;
        }
        match *action {
            Action::LoadVoice { cue, run, offset } => {
                self.load(cue, run, offset, None, env, fx);
            }
            Action::LoadVoiceAt { cue, run, position } => {
                self.load(cue, run, 0, Some(position), env, fx);
            }
            Action::SeekVoice {
                cue,
                run,
                from,
                at,
                position,
                of,
            } => match of {
                SeekOf::File => {
                    self.seek(cue, run, from, at, SeekTo::File(position), None, env, fx);
                }
                SeekOf::Action | SeekOf::Pass => {
                    self.scrub(cue, (run, from), (at, position, of), env, fx);
                }
            },
            Action::RelocateVoice {
                cue,
                run,
                from,
                at,
                position,
            } => self.relocate(cue, run, from, at, position, env, fx),
            Action::UnloadVoice { run, .. } => self.release(run),
            Action::StartVoice {
                cue,
                run,
                at,
                offset,
            } => self.start(cue, run, at, offset, false, env, fx),
            Action::PreviewStart { cue, run, at } => self.start(cue, run, at, 0, true, env, fx),
            Action::StopVoice {
                run,
                at,
                fade,
                ring,
                ..
            } => self.stop(run, (at, fade, ring), env.floor, fx),
            Action::PreviewStop { run, at, fade, .. } => {
                self.stop(run, (at, fade, false), env.floor, fx);
            }
            Action::SetEffects {
                run,
                at,
                list: Medium::Sound,
                ref effects,
                ..
            } => self.set_effects(run, at, effects, fx),
            Action::SwitchEffect {
                run,
                at,
                effect,
                kind,
                on,
                ..
            } if kind.medium() == Medium::Sound => self.switch_effect(run, at, (effect, on), fx),
            Action::PauseVoice { run, at, .. } => self.pause(run, at, env, fx),
            Action::ResumeVoice {
                cue,
                run,
                paused,
                at,
                ..
            } => self.resume(cue, run, paused, at, env, fx),
            Action::Ramp {
                run,
                at,
                param,
                gain,
                frames,
                ref curve,
                ..
            } => {
                if param == LevelParam::Rate {
                    let to = (at, f64::from(gain), frames, curve);
                    return self.fade_rate(run, to, env, fx);
                }
                // A picture's effect may have the id of one of the sound's.
                if let LevelParam::Effect {
                    effect,
                    kind,
                    param,
                } = param
                {
                    if kind.medium() != Medium::Sound {
                        return;
                    }
                    let to = (at, gain, frames);
                    return self.fade_effect(run, (effect, param), to, curve, env, fx);
                }
                // A picture's value is the stage host's: a voice has no such gain.
                let Some(target) = target(param) else {
                    return;
                };
                let (curve, shape) = on_curve(curve);
                let cmd = Queued::Ramp {
                    target,
                    gain,
                    fade: Fade::new(frames, curve),
                    shape,
                };
                self.command(run, at, cmd, fx);
            }
            Action::SetSpeed {
                run,
                at,
                rate,
                keep_pitch,
                ..
            } => self.set_speed(run, (at, rate, keep_pitch)),
            Action::DuckVoice {
                run,
                at,
                gain,
                frames,
                cap,
                ..
            } => {
                // The cap first, so the boost is bounded from the ramp's first sample; it moves over
                // the same time (a new maximum over the edit ramp, so no step).
                let cap = Queued::Ramp {
                    target: GainTarget::DuckCap,
                    gain: cap,
                    fade: Fade::new(frames, Curve::Linear),
                    shape: None,
                };
                self.command(run, at, cap, fx);
                // The stage moves evenly in dB; a curve is not read.
                let cmd = Queued::Ramp {
                    target: GainTarget::Duck,
                    gain,
                    fade: Fade::new(frames, Curve::Linear),
                    shape: None,
                };
                self.command(run, at, cmd, fx);
            }
            Action::CrossVoice { run, at, side, .. } => self.cross(run, side, at, env, fx),
            Action::DevampVoice { run, at, stop, .. } => {
                if self.devamp_gliding(run, at, stop, env, fx) {
                    return;
                }
                if let Some(r) = self.by_run.get(&run).and_then(|id| self.recs.get_mut(id)) {
                    r.devamp_stop = stop;
                }
                self.command(run, at, Queued::Devamp { stop }, fx);
            }
            _ => {}
        }
    }

    /// Carries out an audition's `action`: a voice it makes plays on `outputs`.
    pub fn apply_audition(
        &mut self,
        outputs: &AuditionOutputs,
        cue: CueId,
        action: &Action,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let outlet = if is_timecode(env, cue) {
            outputs.timecode
        } else {
            outputs.audio
        };
        self.follow_cross(action, env.now, env.floor);
        self.going_to(outlet, |voices| voices.apply(action, env, fx));
    }

    /// [`Self::apply_audition`] with any start in it held with sequence `group`
    /// ([`Self::apply_gated`]).
    pub fn apply_audition_gated(
        &mut self,
        outputs: &AuditionOutputs,
        cue: CueId,
        action: &Action,
        group: u64,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        self.gating = Some(group);
        self.apply_audition(outputs, cue, action, env, fx);
        self.gating = None;
    }

    /// Runs `act`, in which any voice made plays on `outlet`.
    pub fn going_to(&mut self, outlet: AuditionOutput<PatchId>, act: impl FnOnce(&mut Self)) {
        self.outlet = outlet;
        act(self);
        self.outlet = AuditionOutput::Unchanged;
    }

    /// Loads run `run` of `cue` `offset` frames into its action, or at frame `file` of its
    /// file (a seek; `offset` 0).
    fn load(
        &mut self,
        cue: CueId,
        run: RunId,
        offset: u64,
        file: Option<u64>,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        self.release(run);
        let id = env.ids.next(env.doc);
        // At a live rate what stands by is not what it is to play, but a start that comes before
        // that is ready can go on it.
        let live = file.is_none() && env.live_speed(cue, run).is_some();
        let prepared = live.then(|| self.take_prime(cue, offset, env)).flatten();
        let ready = prepared.is_some();
        let rack = self.spares.remove(&cue);
        self.insert(
            id,
            VoiceRec {
                phase: Phase::Waiting {
                    prepared,
                    start: None,
                    paused: false,
                    queue: Vec::new(),
                },
                offset,
                file,
                shown: offset,
                media: cue_media(env, cue),
                rack,
                outlet: self.outlet,
                ..rec(cue, run, false)
            },
        );
        self.rack_up(id, env);
        // A load at a point of the file (a seek) waits its turn in a burst (`advance_seek`).
        if ready || file.is_some() && !self.seek_gate_open(cue, env.now) {
            return;
        }
        self.prepare_loaded(id, env, fx);
    }

    /// Prepares the stream of the loaded (not started) record `id`. A load past the end gets
    /// none: it starts and ends at once (`try_start` reports it). One that cannot be made fails
    /// the run.
    fn prepare_loaded(&mut self, id: VoiceId, env: &mut Env<'_>, fx: &mut Effects) {
        let Some(r) = self.recs.get(&id) else { return };
        let (cue, run) = (r.cue, r.run);
        let from = r.plan_of();
        let reads = Reads {
            run: Some(run),
            outlet: r.outlet,
            ..Reads::default()
        };
        if r.file.is_some() {
            self.close_seek_gate(cue, env);
        }
        match self.prepare(cue, from, &reads, env, fx) {
            Ok(made) => {
                if let Some(r) = self.recs.get_mut(&id)
                    && let Phase::Waiting { prepared, .. } = &mut r.phase
                {
                    *prepared = Some(made.ready);
                    r.shown = made.shown;
                }
            }
            Err(PrepError::Pending | PrepError::Empty) => {}
            Err(PrepError::Failed) => {
                self.remove(id);
                fx.feedback.push(Input::ActionFailed {
                    cue,
                    run,
                    reason: BrokenReason::StreamFailed,
                });
            }
        }
    }

    /// Whether a seek of `cue` may prepare a stream on sample `now`.
    pub(in crate::control) fn seek_gate_open(&self, cue: CueId, now: SampleTime) -> bool {
        self.seek_gate.get(&cue).is_none_or(|&t| now >= t)
    }

    /// A seek of `cue` prepares a stream now: the next waits [`SEEK_PREPARE_INTERVAL`].
    pub(super) fn close_seek_gate(&mut self, cue: CueId, env: &Env<'_>) {
        let next = env
            .now
            .saturating_add(seconds_to_samples(SEEK_PREPARE_INTERVAL, env.rate));
        self.seek_gate.insert(cue, next);
    }

    /// Moves the voice of run `from` to `to` as run `run` from sample `at`
    /// (`Action::SeekVoice`, or a Video cue's seek). A playing voice plays on until the moved
    /// one's stream is ready, then the two crossfade; a paused one is let go at once and the
    /// moved one waits for the resume. Seeks that come faster than that replace the one waiting,
    /// so a burst costs one stream and at most two sounding voices of the cue. A run with no
    /// voice (its sound has ended) gets one. The moved voice reads `started` (a Video cue's: the
    /// file its sound started with), or the file the run's voice reads, or else the cue's.
    #[allow(clippy::too_many_arguments)]
    pub fn seek(
        &mut self,
        cue: CueId,
        run: RunId,
        from: RunId,
        at: SampleTime,
        to: SeekTo,
        started: Option<Arc<Source>>,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let mut replaces = None;
        let mut paused = matches!(to, SeekTo::Plan { paused: true, .. });
        let mut swap_after = 0;
        let mut preview = from.0 >= openlab_core::PREVIEW_RUN_BASE;
        let handed_on = matches!(to, SeekTo::Plan { .. });
        let mut planned = match &to {
            SeekTo::Plan {
                planned: Some(p), ..
            } => Some(Box::new(p.clone())),
            _ => None,
        };
        let hand_over = match to {
            SeekTo::Plan {
                hand_over: Some(limit),
                ..
            } => Some(limit),
            _ => None,
        };
        let mut gave_up = 0;
        let cue_file = cue_media(env, cue);
        let (mut media, mut source, mut keeps_plan) = (cue_file.clone(), started, false);
        let mut fades = None;
        let (mut speed, line) = match &to {
            SeekTo::Plan { speed, line, .. } => (Some(*speed), line.clone()),
            SeekTo::File(_) => (None, None),
        };
        let mut wish = None;
        let mut outlet = self.outlet;
        let mut rack = None;
        self.rekey_rings(from, run);
        if let Some(&old) = self.by_run.get(&from) {
            let stop_at = self.stop_date(old, at, env.floor);
            let (mut drop_old, mut cut_old) = (false, false);
            if let Some(r) = self.recs.get_mut(&old) {
                preview = r.preview;
                outlet = r.outlet;
                // The moved voice plays the fades the run started with; a run loaded part way
                // in and not started yet plays none of the fade-in.
                fades = match &r.fades {
                    Some(f) => Some(f.clone()),
                    None if !r.moved && r.shown != 0 => {
                        let speed = r.speed_now().unwrap_or(Speed::ONE);
                        Fades::of(env, cue, false, speed).map(Box::new)
                    }
                    None => None,
                };
                // A run keeps the speed it has (an edit or a Fade cue moves it); while a Fade still
                // moves it the moved voice starts at the rate of now, and then follows it.
                speed = speed.or_else(|| r.speed_at(at));
                wish = r.wish.clone();
                rack = r.rack.as_ref().map(|k| k.handed_on());
                fades = rate::fades_at(fades, r.speed_now(), speed);
                // A table handed on (a Video cue's seek) is the old voice's plan going on; one
                // planned at a point of the file is planned from the cue when it is prepared.
                if handed_on && planned.is_none() {
                    planned = r.planned_now().cloned().map(Box::new);
                }
                // The moved voice goes on in the file this one plays (as a move to another
                // device does), which a relink since its start, or another file exported under
                // the same name, does not change: the cue's new file is for its next start.
                // Relinked, an Audio cue's trims and slices are the new file's: the point is
                // planned with the plan this one plays (a Video cue's plan is handed on).
                if source.is_some() || r.source.is_some() {
                    media = r.media.clone();
                    source = source.or_else(|| r.source.clone());
                    if r.media != cue_file && !handed_on {
                        planned = r.planned_now().cloned().map(Box::new);
                        keeps_plan = planned.is_some();
                    }
                }
                // Planned at the old voice's speed.
                if !matches!(
                    to,
                    SeekTo::Plan {
                        planned: Some(_),
                        ..
                    }
                ) && let (Some(p), Some(speed)) = (planned.as_mut(), speed)
                {
                    p.set_speed(speed);
                }
                swap_after = r.swap_after;
                gave_up = r.gave_up;
                match &r.phase {
                    Phase::Playing if r.paused_at.is_some() => {
                        // Paused: silent already, so it goes at once.
                        paused = true;
                        r.retired = true;
                        cut_old = true;
                    }
                    Phase::Playing => {
                        // Plays on until the moved voice starts.
                        replaces = Some(old);
                        r.retired = true;
                    }
                    Phase::Waiting { paused: held, .. } => {
                        // Not sounding yet (an earlier seek still waiting, a start waiting for
                        // its probe): this one takes its place, and the voice it was to replace.
                        paused |= *held;
                        replaces = r.replaces.take();
                        drop_old = true;
                    }
                    Phase::Ended => {
                        // Ended while paused: the moved voice waits for the resume.
                        paused = true;
                        drop_old = true;
                    }
                }
            }
            self.by_run.remove(&from);
            if cut_old {
                self.let_go(old, run, (stop_at, Fade::NONE), fx);
            }
            if drop_old {
                self.remove(old);
            }
        }
        // A hand-over swaps from a voice that sounds, or there is nothing to hand over from.
        let hand_over =
            hand_over.filter(|_| !paused && replaces.is_some_and(|o| self.recs.contains_key(&o)));
        let (file, rest, offset) = match to {
            SeekTo::File(frame) => (Some(frame), None, 0),
            SeekTo::Plan {
                table,
                rate,
                offset,
                ..
            } => (None, Some((table, rate)), offset),
        };
        let id = env.ids.next(env.doc);
        self.insert(
            id,
            VoiceRec {
                phase: Phase::Waiting {
                    prepared: None,
                    start: Some(at),
                    paused,
                    queue: Vec::new(),
                },
                file,
                rest,
                offset,
                shown: offset,
                moved: true,
                replaces,
                swap_after,
                release_fade: Fade::new(
                    seconds_to_samples(SEEK_CROSSFADE, env.rate),
                    Curve::Linear,
                ),
                media,
                source,
                keeps_plan,
                planned,
                hands_over: hand_over.is_some(),
                swap_limit: hand_over.unwrap_or(0),
                gave_up: if hand_over.is_some() { gave_up } else { 0 },
                fades,
                speed,
                line,
                wish,
                rack,
                outlet,
                ..rec(cue, run, preview)
            },
        );
        // A run with no voice left to take them from has its cue's.
        if self.recs.get(&id).is_some_and(|r| r.rack.is_none()) {
            self.rack_up(id, env);
        }
        self.advance_seek(id, env, fx);
    }

    /// Whether a Video cue's run `run` has a voice sounding that a hand-over to an edited plan
    /// can swap from on a later sample (`SeekTo::Plan`'s `hand_over`): one playing, or a
    /// hand-over already waiting to take over from one.
    pub fn can_hand_over(&self, run: RunId) -> bool {
        let Some(r) = self.by_run.get(&run).and_then(|id| self.recs.get(id)) else {
            return false;
        };
        match &r.phase {
            Phase::Playing => r.paused_at.is_none() && !r.retired,
            Phase::Waiting { paused: false, .. } => {
                r.hands_over && r.replaces.is_some_and(|o| self.recs.contains_key(&o))
            }
            _ => false,
        }
    }

    /// Lets go of run `run`'s hand-over waiting to swap in, if it has one: the voice it was to
    /// take over from keeps the run, as it was, and its cue's edit is followed again on the
    /// next tick if `retry`. Its picture takes it back (to plan it again, or before a pause,
    /// seek, devamp or stop of the run reaches the sound), so nothing is told.
    pub fn withdraw_hand_over(&mut self, run: RunId, retry: bool, env: &Env<'_>, fx: &mut Effects) {
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        let waiting = self.recs.get(&id).is_some_and(|r| {
            r.hands_over && matches!(r.phase, Phase::Waiting { .. }) && r.replaces.is_some()
        });
        if waiting {
            self.give_up_move(id, GiveUp::Withdrawn { retry }, env, fx);
        }
    }

    /// A hand-over whose stream is not ready on the commit of its swap (or whose swap was
    /// missed): told to its picture, which plans it a lead later, until `swap_limit`; past it,
    /// given up.
    fn hand_over_late(&mut self, id: VoiceId, start: SampleTime, env: &Env<'_>, fx: &mut Effects) {
        let Some(r) = self.recs.get(&id) else {
            return;
        };
        if env.now >= r.swap_limit {
            return self.give_up_move(id, GiveUp::Late, env, fx);
        }
        fx.hand_overs.push((r.run, HandOver::Late(start)));
    }

    /// Moves the voice of run `from` to its patch's current device as run `run`
    /// (`Action::RelocateVoice`): the core's run is `position` frames into its action on `at`.
    /// A playing voice plays on on its old device until [`MOVE_LEAD`] after `at`; a voice on
    /// the new device, playing what the old one still has to play from then ([`move_plan`]),
    /// starts on that sample and the two crossfade over [`SEEK_CROSSFADE`]. A paused one is let
    /// go at once (it is silent) and the moved one waits for the resume. One not sounding yet
    /// (a start or seek waiting for its stream) starts on the new device anyway: it only takes
    /// the fresh run. One that will have ended by the swap ends where it is.
    #[allow(clippy::too_many_arguments)]
    fn relocate(
        &mut self,
        cue: CueId,
        run: RunId,
        from: RunId,
        at: SampleTime,
        position: u64,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        self.rekey_rings(from, run);
        let Some(&old) = self.by_run.get(&from) else {
            // Its voice has ended (the report is on its way, under the old run): the run ends.
            fx.deferred.push((at, Input::ActionEnded { cue, run, at }));
            return;
        };
        let stop_at = self.stop_date(old, at, env.floor);
        let crossfade = Fade::new(seconds_to_samples(SEEK_CROSSFADE, env.rate), Curve::Linear);
        let lead = seconds_to_samples(MOVE_LEAD, env.rate);
        let Some(r) = self.recs.get_mut(&old) else {
            return;
        };
        let paused = match (&r.phase, r.paused_at) {
            (Phase::Playing, Some(p)) => Some(p),
            (Phase::Playing, None) => None,
            // Not sounding, or ended while paused: the record is the run's under its new id;
            // a voice it starts plays through the patch's slot as it is then.
            (Phase::Waiting { .. } | Phase::Ended, _) => {
                r.run = run;
                self.by_run.remove(&from);
                self.by_run.insert(run, old);
                return;
            }
        };
        // Where the sound is when the moved voice takes over: on the swap, or where it froze.
        let swap = match paused {
            Some(p) => p.max(r.start_at),
            None => {
                let swap = at.saturating_add(lead).max(r.start_at);
                replan::clear_of_seams(r, swap, crossfade.frames, env)
            }
        };
        let Some(mut plan) = replan::plan_move(r, swap, env) else {
            // Nothing left to play by then: it ends where it is, as the run's.
            r.run = run;
            r.rate_given_up = true;
            self.by_run.remove(&from);
            self.by_run.insert(run, old);
            return;
        };
        // The core counts the run `position` frames in on `at` (its count runs ahead of the
        // voice's by any delay the voice's start had); the moved voice's length is told in the
        // core's count.
        let counted = match paused {
            Some(_) => position,
            None => position.saturating_add(swap - at),
        };
        let swap_after = r.swap_after;
        let gave_up = r.gave_up;
        // The moved voice goes on in the file this one plays, which a relink since its start
        // does not change: the cue's new file is for its next start. It plays the fades the run
        // started with.
        let (media, source) = (r.media.clone(), r.source.clone());
        let fades = rate::fades_at(r.fades.clone(), r.speed, plan.speed);
        let wish = r.wish.clone();
        let rack = r.rack.as_ref().map(|k| k.handed_on());
        let (outlet, preview) = (r.outlet, r.preview);
        // A move following its cue's edited plan plays that plan.
        let replanning = plan.edited;
        let planned = plan.planned.take();
        let frozen = r.frozen.take().filter(|f| {
            // Counted at the speed it was frozen at.
            replanning && paused.is_some() && f.plays_at(plan.speed)
        });
        r.retry_at = None;
        r.retired = true;
        // The run ends where the old voice would have, wherever the sound is then: its length,
        // in the core's count, is told now for the fresh run (the core forgot it on the move),
        // so the end and an auto-follow keep their sample even if the move is given up. A
        // move to an edited plan ends elsewhere: its start tells that length, and a give-up
        // tells the old voice's again.
        if paused.is_none()
            && !replanning
            && let Some(rest) = total_frames(&plan.table)
        {
            let rest = rate::clock(plan.line.as_deref(), rest, plan.rate);
            let rest = Scale::new(env.rate.get(), plan.rate).master(rest);
            fx.feedback.push(Input::ActionLength {
                cue,
                run,
                frames: counted.saturating_add(rest),
            });
        }
        // A paused device move keeps the run's length in the core (its plan is the same), but
        // a voice with an edit still to follow (one given up earlier) takes the edited plan
        // here: the old length goes.
        if replanning {
            fx.feedback.push(Input::ActionLengthUnknown { cue, run });
        }
        let replaces = match paused {
            Some(_) => {
                self.let_go(old, run, (stop_at, Fade::NONE), fx);
                None
            }
            None => Some(old),
        };
        self.by_run.remove(&from);
        let id = env.ids.next(env.doc);
        self.insert(
            id,
            VoiceRec {
                phase: Phase::Waiting {
                    prepared: None,
                    start: Some(swap),
                    paused: paused.is_some(),
                    queue: Vec::new(),
                },
                offset: plan.offset,
                rest: Some((plan.table, plan.rate)),
                shown: plan.shown,
                delay: signed_diff(counted, plan.offset),
                carried_drift: plan.carried_drift,
                carried_slip: plan.carried_slip,
                hard_swap: plan.seam,
                moved: true,
                relocated: true,
                swap_limit: swap.saturating_add(seconds_to_samples(SEEK_PRIME_WAIT, env.rate)),
                gave_up,
                replaces,
                moved_from: replaces,
                swap_after,
                release_fade: crossfade,
                media,
                source,
                planned,
                frozen,
                fades,
                speed: plan.speed,
                line: plan.line,
                leaves: plan.leaves,
                wish,
                rack,
                outlet,
                ..rec(cue, run, preview)
            },
        );
        self.advance_seek(id, env, fx);
    }

    /// Moves on a record waiting at a point of the file: a seek's stream is prepared when the
    /// cue's gate is open (also while paused, so it is ready by the resume) and it starts once
    /// that stream is ready ([`Self::try_start`]); a load there that a burst held back is
    /// prepared.
    fn advance_seek(&mut self, id: VoiceId, env: &mut Env<'_>, fx: &mut Effects) {
        if self.recs.get(&id).is_some_and(|r| r.nothing_left) {
            return self.give_up_move(id, GiveUp::Ended, env, fx);
        }
        if self.lost_file(id, env, fx) {
            return;
        }
        let Some(r) = self.recs.get(&id) else { return };
        let Phase::Waiting {
            prepared: None,
            start,
            paused,
            ..
        } = r.phase
        else {
            return self.try_start(id, env, fx);
        };
        if (r.file.is_none() && r.rest.is_none()) || !self.seek_gate_open(r.cue, env.now) {
            return;
        }
        if start.is_none() {
            return self.prepare_loaded(id, env, fx);
        }
        if paused {
            if r.nothing_rests() {
                return;
            }
            // A failure is reported when it resumes (`try_start` prepares again then).
            let cue = r.cue;
            let from = r.plan_of();
            let reads = r.reads();
            self.close_seek_gate(cue, env);
            let made = self.prepare(cue, from, &reads, env, &mut Effects::default());
            if let (Ok(made), Some(r)) = (made, self.recs.get_mut(&id))
                && let Phase::Waiting { prepared, .. } = &mut r.phase
            {
                *prepared = Some(made.ready);
                if r.rest.is_none() {
                    r.shown = made.shown;
                }
            }
            return;
        }
        self.try_start(id, env, fx);
    }

    /// Moves on every record waiting at a point of the file (`Self::advance_seek`). Each tick.
    pub fn start_seeks(&mut self, env: &mut Env<'_>, fx: &mut Effects) {
        let mut waiting: Vec<VoiceId> = self
            .recs
            .iter()
            .filter(|(_, r)| {
                (r.file.is_some() || r.rest.is_some())
                    && matches!(r.phase, Phase::Waiting { .. })
                    && (r.moved || matches!(r.phase, Phase::Waiting { prepared: None, .. }))
            })
            .map(|(id, _)| *id)
            .collect();
        waiting.sort_by_key(|id| id.0);
        for id in waiting {
            self.advance_seek(id, env, fx);
        }
        self.follow_live_rates(env);
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        offset: u64,
        preview: bool,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let id = match self.by_run.get(&run) {
            Some(&id)
                if self.recs.get(&id).is_some_and(|r| {
                    r.offset == offset && matches!(r.phase, Phase::Waiting { .. })
                }) =>
            {
                id
            }
            _ => {
                self.release(run);
                let id = env.ids.next(env.doc);
                let prepared = match preview {
                    true => None,
                    false => self.take_prime(cue, offset, env),
                };
                let rack = self.spares.remove(&cue);
                self.insert(
                    id,
                    VoiceRec {
                        phase: Phase::Waiting {
                            prepared,
                            start: None,
                            paused: false,
                            queue: Vec::new(),
                        },
                        offset,
                        shown: offset,
                        media: cue_media(env, cue),
                        rack,
                        outlet: self.outlet,
                        ..rec(cue, run, preview)
                    },
                );
                id
            }
        };
        self.rack_up(id, env);
        let gating = self.gating;
        if let Some(r) = self.recs.get_mut(&id) {
            if let Phase::Waiting { start, .. } = &mut r.phase {
                *start = Some(at);
            }
            if let Some(group) = gating {
                r.gate = Some((group, at));
            }
        }
        self.try_start(id, env, fx);
    }

    /// Carries out `action` with any start in it held with sequence `group` (prepared, not put
    /// in the mixer): stops, pauses, resumes and level changes then act on it as on any start
    /// still waiting, until `open_gate`.
    pub fn apply_gated(
        &mut self,
        action: &Action,
        group: u64,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        self.gating = Some(group);
        self.apply(action, env, fx);
        self.gating = None;
    }

    /// The samples the starts held with `group` (not paused) were dated in it.
    pub fn gated(&self, group: u64) -> Vec<SampleTime> {
        (self.recs.values())
            .filter(|r| matches!(r.phase, Phase::Waiting { paused: false, .. }))
            .filter_map(|r| r.gate.filter(|(g, _)| *g == group).map(|(_, at)| at))
            .collect()
    }

    /// The sequences holding starts.
    pub fn gated_groups(&self) -> Vec<u64> {
        let mut groups: Vec<u64> = self
            .recs
            .values()
            .filter_map(|r| r.gate.map(|g| g.0))
            .collect();
        groups.sort_unstable();
        groups.dedup();
        groups
    }

    /// Lets the starts held with `group` go, each `shift` after the sample the sequence dated it
    /// (or now if later): the hold is counted into its length. One paused meanwhile starts on
    /// its resume; one resumed meanwhile starts with the sequence.
    pub fn open_gate(
        &mut self,
        group: u64,
        shift: SampleTime,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        let held: Vec<(VoiceId, SampleTime)> = (self.recs.iter())
            .filter_map(|(id, r)| r.gate.filter(|(g, _)| *g == group).map(|(_, at)| (*id, at)))
            .collect();
        let now = env.now;
        for (id, dated) in held {
            if let Some(r) = self.recs.get_mut(&id) {
                r.gate = None;
            }
            env.now = dated.saturating_add(shift).max(now);
            self.try_start(id, env, fx);
        }
        env.now = now;
    }

    /// Puts a waiting voice into the mixer once it has a stream and a start and is not paused.
    pub(super) fn try_start(&mut self, id: VoiceId, env: &mut Env<'_>, fx: &mut Effects) {
        if self.recs.get(&id).is_some_and(|r| r.nothing_left) {
            return self.give_up_move(id, GiveUp::Ended, env, fx);
        }
        if self.lost_file(id, env, fx) {
            return;
        }
        // Held with a sequence whose pictures are not all open yet.
        if self.recs.get(&id).is_some_and(|r| r.gate.is_some()) {
            return;
        }
        // A stream made for another device rate than its patch's device has now (the patch was
        // moved to a device at another rate since) would play at the wrong pitch: made again.
        let rate = self.recs.get(&id).map(|r| rate_for(env, r.cue, r.outlet));
        let ahead = self.recs.get(&id).and_then(VoiceRec::ahead);
        if let Some(r) = self.recs.get_mut(&id)
            && let Phase::Waiting { prepared, .. } = &mut r.phase
            && prepared
                .as_ref()
                .is_some_and(|p| Some(p.scale.local_rate()) != rate)
        {
            *prepared = None;
            r.source = r.source.take().or(ahead);
        }
        if (self.recs.get(&id)).is_some_and(|r| {
            matches!(
                r.phase,
                Phase::Waiting {
                    start: Some(_),
                    paused: false,
                    ..
                }
            )
        }) {
            self.settle_live_rate(id, env);
        }
        let Some(r) = self.recs.get(&id) else { return };
        let (cue, run, offset) = (r.cue, r.run, r.offset);
        let from = r.plan_of();
        let reads = r.reads();
        let Phase::Waiting {
            prepared,
            start: Some(start),
            paused: false,
            ..
        } = &r.phase
        else {
            return;
        };
        let start = *start;
        if prepared.is_none() {
            // A seek in a burst waits its turn to prepare (`advance_seek`); a voice with nothing
            // left to play reads nothing, and ends on its start.
            // One resumed with no voice playing meanwhile does not: held up, it would play that
            // much behind those it was paused with for good.
            if r.moved && !r.nothing_rests() {
                let resumed = r.relocated && r.replaces.is_none();
                if !resumed && !self.seek_gate_open(cue, env.now) {
                    return;
                }
                self.close_seek_gate(cue, env);
            }
            match self.prepare(cue, from, &reads, env, fx) {
                Ok(made) => {
                    if let Some(r) = self.recs.get_mut(&id)
                        && let Phase::Waiting { prepared, .. } = &mut r.phase
                    {
                        *prepared = Some(made.ready);
                        if r.rest.is_none() {
                            r.shown = made.shown;
                        }
                        // The file read now, which a relink since the record was made may
                        // have changed: a failure probes this one. A move reads its voice's.
                        if reads.own.is_none() {
                            r.media = cue_media(env, cue);
                        }
                    }
                }
                Err(PrepError::Pending) => {
                    if let Some(r) = self.recs.get_mut(&id)
                        && r.held.is_none()
                    {
                        r.held = Some(env.now);
                        fx.notices.push((
                            "probe_wait",
                            "a cue waits for its audio file to be read; it starts once it is"
                                .to_owned(),
                            Some(cue),
                        ));
                    }
                    return;
                }
                Err(PrepError::Empty) => {
                    // Nothing to play (a load or start at or past the cue's end): the
                    // action ends on its start sample. Its length is the offset itself, so the
                    // core dates the end, and a chained successor, on that sample instead of
                    // on the late report below (a `late_start` warning). A seek past the end
                    // lets the voice it moves from go.
                    self.fade_replaced(id, start.max(env.now), true, env.floor, fx);
                    if let Some(r) = self.remove(id) {
                        let at = match r.phase {
                            Phase::Waiting { start, .. } => start.unwrap_or(env.now),
                            _ => env.now,
                        };
                        if !r.preview {
                            // A start the probe held up ends when it is released, as a played
                            // one counts the delay in.
                            let frames = offset.saturating_add(env.now.saturating_sub(at));
                            fx.feedback.push(Input::ActionLength { cue, run, frames });
                        }
                        fx.deferred.push((at, Input::ActionEnded { cue, run, at }));
                    }
                    return;
                }
                Err(PrepError::Failed) if self.replaces_playing(id) => {
                    // A move to another device (or to follow an edit to the cue's slices, a
                    // Video cue's hand-over too) whose stream cannot be made (the open-stream
                    // limit): the old voice plays on as it was, and the move is tried again
                    // later.
                    return self.give_up_move(id, GiveUp::NoStream, env, fx);
                }
                Err(PrepError::Failed) => {
                    // A started voice not yet in the mixer: nothing has played (unless it is a
                    // move of one that has).
                    self.fade_replaced(id, start.max(env.now), true, env.floor, fx);
                    if let Some(r) = self.remove(id) {
                        fx.feedback.push(r.failure(BrokenReason::StreamFailed));
                    }
                    return;
                }
            }
        }
        // A seek waits for its stream, the voice it moves from playing on, so the two can
        // crossfade; it waits no longer than `SEEK_PRIME_WAIT`, and swaps no sooner than the
        // last crossfade of the cue's voice has ended.
        if let Some(r) = self.recs.get(&id)
            && r.moved
            && let Phase::Waiting {
                prepared: Some(p), ..
            } = &r.phase
        {
            // Nor before its effects are there, where another voice plays on meanwhile.
            let primed = p.stream.handle.is_primed()
                && (r.replaces.is_none() || !r.rack.as_ref().is_some_and(|k| k.is_due()));
            if r.relocated {
                // A move to another device swaps on its planned sample, sent once that is in the
                // commit window (a stop or pause decided before then reaches the old voice).
                if start >= env.now.saturating_add(env.window) {
                    return;
                }
                // A devamp sent to the old voice not answered yet: where it leaves its loop is
                // not known, so the swap moves on by a lead, as for a late stream.
                let answer_due = (r.moved_from)
                    .and_then(|o| self.recs.get(&o))
                    .is_some_and(|o| o.devamps_out > 0);
                if answer_due && r.replaces.is_some() {
                    return self.replan_move(id, env, fx);
                }
                // Its stream not ready by then: started late it would play again what the old
                // device has just played. The swap moves on by a lead instead, from where the
                // sound will be then, until `swap_limit`; after it, it is made late.
                if !primed && r.replaces.is_some() {
                    return self.replan_move(id, env, fx);
                }
            } else if r.hands_over {
                // A hand-over to a Video cue's edited plan swaps on its sample, which its
                // picture takes the plan on, sent once that is in the commit window. Its stream
                // not ready then (or the swap missed, or a crossfade of the cue still playing):
                // started late it would play again what the old voice has just played, and its
                // picture with it. Its picture plans it a lead later instead.
                if start >= env.now.saturating_add(env.window) {
                    return;
                }
                if !primed || start < env.now || start < r.swap_after {
                    return self.hand_over_late(id, start, env, fx);
                }
            } else {
                let limit = start.saturating_add(seconds_to_samples(SEEK_PRIME_WAIT, env.rate));
                if !primed && env.now < limit {
                    return;
                }
            }
            if env.now < r.swap_after {
                return;
            }
        }
        let old_began = (self.recs.get(&id).and_then(|r| r.replaces))
            .and_then(|o| self.recs.get(&o))
            .map_or(0, VoiceRec::began);
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let Phase::Waiting {
            prepared,
            start,
            queue,
            ..
        } = std::mem::replace(&mut r.phase, Phase::Playing)
        else {
            return;
        };
        let (Some(ready), Some(start)) = (prepared, start) else {
            return;
        };
        let Ready {
            stream: prepared,
            table,
            total,
            scale,
            speed,
            planned,
            source,
        } = *ready;
        // A start the probe held up plays as soon as it can, from its head (a cold start). One that
        // takes over from a voice whose own start is still ahead does so there.
        let at = start.max(env.now).max(old_began);
        let crossfade = Fade::new(seconds_to_samples(SEEK_CROSSFADE, env.rate), Curve::Linear);
        // A move onto a seam of its new plan (a loop set to end where the sound is) cuts from
        // the one voice to the other there: the seam is the plan's own, and a crossfade would
        // blend the frames before it with those after.
        let swap_fade = if r.hard_swap { Fade::NONE } else { crossfade };
        // A start from the top fades in from silence; one part way in (load to time) begins
        // past the fade-in. A voice taking over from another plays the fades its run started
        // with, of the file frames it plays, under the hand-over crossfade.
        let hand_over = match r.moved {
            true => swap_fade,
            false => Fade::NONE,
        };
        let first = table.first().map_or(0, |s| scale.master(s.start));
        let fades = match r.fades.as_deref() {
            Some(f) => Some(*f),
            None => Fades::of(env, cue, r.moved || r.shown == 0, speed),
        };
        let replaces = r.replaces.take();
        r.moved_from = None;
        if r.moved {
            r.swap_after = at.saturating_add(swap_fade.frames);
        }
        let handed_over = std::mem::take(&mut r.hands_over);
        let (muted, guest) = (self.timecode_muted, self.auditions);
        let outlet = r.outlet;
        let started = fades.and_then(|f| {
            let onto = (first, hand_over, r.line.is_some());
            let started = voice_start((muted, guest, outlet), env, cue, prepared, id, &f, onto)?;
            Some((started, f))
        });
        match started {
            Some(((mut vs, handle), fades)) => {
                let plan = planned.as_deref().or_else(|| {
                    let r = self.recs.get(&id);
                    r.and_then(|r| r.planned.as_deref())
                });
                vs.in_loop =
                    (plan.zip(table.first())).is_some_and(|(p, s)| p.loops(s.index, env.rate));
                // The voice it moves from fades out as this one fades in, on the same sample; its
                // effects ring on under the new one's. On a seam its sound ends within a frame.
                if let Some(old) = replaces {
                    let old_at = self.stop_date(old, at, env.floor);
                    let rings = self.recs.get(&old).is_some_and(VoiceRec::chained);
                    let fade = match swap_fade.frames {
                        0 if rings => Fade::new(1, Curve::Linear),
                        _ => swap_fade,
                    };
                    self.let_go(old, run, (old_at, fade), fx);
                }
                let hushed = self.is_hushed(cue, run);
                let Some(r) = self.recs.get_mut(&id) else {
                    return;
                };
                if hushed {
                    (vs.hushed, r.hushed) = (true, hush::Hushed::Gone);
                }
                r.stream = Some(handle);
                r.fades = Some(Box::new(fades));
                r.start_at = at;
                r.total = total;
                r.table = table;
                r.scale = scale;
                r.speed = Some(speed);
                r.channels = vs.channels;
                if planned.is_some() {
                    r.planned = planned;
                }
                if source.is_some() {
                    r.source = source;
                }
                // A moved voice's delay starts at the difference between the core's count and
                // its own (`relocate`); a start held up adds the hold.
                r.delay = r.delay.saturating_add(signed_diff(at, start));
                // A Video cue's sound moved by a seek may start long after the sample its
                // picture moved on (its stream was slow to fill, or a pause came between): the
                // sound is the clock, so the picture is put where the sound starts.
                if r.moved && !r.relocated && !handed_over && r.rest.is_some() {
                    fx.began.push((run, at, r.offset));
                }
                // A hand-over swaps in on its own sample (`at == start`): its picture takes the
                // edited plan there.
                if handed_over {
                    fx.hand_overs.push((run, HandOver::Swapped(at)));
                }
                let delay = r.delay;
                let preview = r.preview;
                let held = r.held.take().is_some();
                r.start_id = Some(id);
                r.slot = Some(vs.patch);
                r.on_primary = env.patches.slot_output(vs.patch).unwrap_or(0) == 0;
                if let Some(to) =
                    cue_of(env, cue).and_then(|c| place(env.patches, env.doc, &c.kind, outlet))
                {
                    r.patch = to.patch;
                    r.levelled = to.outputs;
                }
                // A move swapped in while playing takes over levels already on their way:
                // each where it stands on the swap, then the rest of its ramp, so it ends on
                // the sample the engine planned. Otherwise (a start held up, a resume) a
                // queued command applies from the start, as a paused voice's does.
                let queue = if replaces.is_some() {
                    let initial = |t: GainTarget| initial_gain(&vs, t);
                    caught_up(queue, at, initial)
                } else {
                    queue.into_iter().map(|(t, q)| (t.max(at), q)).collect()
                };
                let format = (scale.local_rate(), vs.channels);
                let mut vs = vs;
                let wait = seconds_to_samples(chains::WAIT, env.rate).saturating_add(env.window);
                // One that would be over within the wait is better heard dry than not at all.
                let wait = if total.is_some_and(|t| t <= wait) {
                    0
                } else {
                    wait
                };
                vs.effects_within = self.chain_start(id, at, format, (replaces, wait), fx);
                fx.commands.push((at, CommandKind::StartVoice(vs)));
                let Some(r) = self.recs.get_mut(&id) else {
                    return;
                };
                for (t, q) in queue {
                    fx.commands.push((t, queued(id, q)));
                }
                // What its run's playlist does to it, where the clock is: a start that was late does not
                // begin its rise late, and a voice that takes over goes on with it.
                let cross = self.crosses.get_mut(&run);
                if let Some(cross) = cross.filter(|_| !is_timecode(env, cue)) {
                    let given = cross.given_at_start(at);
                    let given = given.into_iter().map(|(t, q)| (t, queued(id, q)));
                    fx.commands.extend(given);
                }
                // The engine owns the end of a finite action (`ActionLength`): it is the
                // action's length counted from the start the engine dated, so a start held up
                // by its probe counts the delay in.
                if let Some(left) = r.leaves.take() {
                    let at = at.saturating_add(r.between(0, left));
                    fx.feedback.push(Input::DevampScheduled { cue, run, at });
                }
                if let Some(total) = total
                    && !preview
                {
                    let frames = offset.saturating_add(total).saturating_add_signed(delay);
                    fx.feedback.push(Input::ActionLength { cue, run, frames });
                }
                if held {
                    fx.notices.push((
                        "cold_start",
                        "a cue started late: its audio file had to be read first".to_owned(),
                        Some(cue),
                    ));
                }
            }
            None => {
                if let Some(old) = replaces {
                    let old_at = self.stop_date(old, at, env.floor);
                    fx.commands.push((
                        old_at,
                        CommandKind::StopVoice {
                            voice: old,
                            fade: crossfade,
                        },
                    ));
                }
                if let Some(r) = self.remove(id) {
                    fx.feedback.push(r.failure(BrokenReason::VoiceRejected));
                }
            }
        }
    }

    /// A move to another device whose stream is not primed by its swap (a slow disk): the swap
    /// moves on to [`MOVE_LEAD`] from now, planned afresh from what the old voice still has to
    /// play then ([`move_plan`]), the old voice playing on meanwhile, so the two still meet in
    /// step. If the old voice has nothing left by then, or the stream is still not ready by
    /// `swap_limit`, the move is given up ([`Self::give_up_move`]).
    pub(super) fn replan_move(&mut self, id: VoiceId, env: &Env<'_>, fx: &mut Effects) {
        let Some(r) = self.recs.get(&id) else {
            return;
        };
        let (
            Phase::Waiting {
                start: Some(planned),
                ..
            },
            Some(old),
        ) = (&r.phase, r.replaces)
        else {
            return;
        };
        let planned = *planned;
        let next = env
            .now
            .saturating_add(seconds_to_samples(MOVE_LEAD, env.rate))
            .max(planned);
        let crossfade = seconds_to_samples(SEEK_CROSSFADE, env.rate);
        let next =
            (self.recs.get(&old)).map_or(next, |o| replan::clear_of_seams(o, next, crossfade, env));
        let plan = (self.recs.get(&old)).and_then(|o| replan::plan_move(o, next, env));
        if env.now >= r.swap_limit {
            return self.give_up_move(id, GiveUp::Late, env, fx);
        }
        let Some(plan) = plan else {
            return self.give_up_move(id, GiveUp::Ended, env, fx);
        };
        // The core's count on the old swap, moved on to the new one.
        let counted = r
            .offset
            .saturating_add_signed(r.delay)
            .saturating_add(next - planned);
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        if let Phase::Waiting {
            prepared, start, ..
        } = &mut r.phase
        {
            *start = Some(next);
            *prepared = None;
        }
        r.take_move_plan(plan, counted, fx);
    }

    /// A move to another device that cannot be made in step: the old voice keeps the run where
    /// it plays (to its end, which it reports), with any devamp sent for the moved one; the
    /// waiting record and its stream go. Given up because its stream was late or could not be
    /// made (`why`), the move is tried again later ([`MOVE_RETRY`], twice as long after each
    /// give-up); one whose file can no longer be opened is not, unless the cue's file may be
    /// the same sound ([`GiveUp::Lost`], [`GiveUp::Reread`]). The first failed give-up of the
    /// run is logged and told the operator, with its cause. A seek given up (its file lost) is
    /// never tried again, and told once for the voice that plays on: in the run the seek
    /// began, which the cue engine counts from the seek's start.
    fn give_up_move(&mut self, id: VoiceId, why: GiveUp, env: &Env<'_>, fx: &mut Effects) {
        let failed = !matches!(
            why,
            GiveUp::Ended | GiveUp::Reread | GiveUp::Withdrawn { .. }
        );
        let now = env.now;
        let Some(r) = self.remove(id) else {
            return;
        };
        // A seek's: the sample the cue engine counts its run from. A hand-over moves no run.
        let seek = match r.phase {
            Phase::Waiting { start, .. } if !r.relocated && !r.hands_over => start,
            _ => None,
        };
        // A hand-over given up here: its picture keeps the old plan with the old voice. One its
        // picture took back itself is not told (it may already wait for another).
        if r.hands_over
            && !matches!(why, GiveUp::Withdrawn { .. })
            && let Phase::Waiting {
                start: Some(start), ..
            } = r.phase
        {
            fx.hand_overs.push((r.run, HandOver::Dropped(start)));
        }
        let devamps = match r.phase {
            Phase::Waiting { queue, .. } => queue
                .into_iter()
                .filter(|(_, q)| matches!(q, Queued::Devamp { .. }))
                .collect(),
            _ => Vec::new(),
        };
        let Some(old) = r.replaces.filter(|o| self.recs.contains_key(o)) else {
            // The old voice is gone too: its run ended with it.
            fx.deferred.push((
                now,
                Input::ActionEnded {
                    cue: r.cue,
                    run: r.run,
                    at: now,
                },
            ));
            return;
        };
        // It was to follow an edit to its cue's slices (its plan is not the old voice's).
        let replanning = seek.is_none()
            && (self.recs.get(&old)).is_some_and(|o| {
                o.planned != r.planned
                    || (o.wish.is_some() && (r.line.is_some() || o.line.is_some()))
            });
        // Give-ups of the run so far: a move's carries its voice's, a seek's is the voice's.
        let before = match seek {
            Some(_) => self.recs.get(&old).map_or(0, |o| o.gave_up),
            None => r.gave_up,
        };
        if let Some(o) = self.recs.get_mut(&old) {
            o.retired = false;
            o.run = r.run;
            // A devamp sent to it during the move is answered as its own run's.
            o.devamps_out = 0;
            let backoff = || seconds_to_samples(MOVE_RETRY, env.rate) << r.gave_up.min(4);
            let wait = match why {
                GiveUp::Ended | GiveUp::Lost { retry: false } => None,
                GiveUp::Withdrawn { retry } => retry.then_some(0),
                GiveUp::Late | GiveUp::NoStream | GiveUp::Lost { retry: true } => Some(backoff()),
                GiveUp::Reread => Some(0),
            };
            if let Some(wait) = wait {
                o.retry_at = Some(now.saturating_add(wait));
            }
            o.rate_given_up = matches!(why, GiveUp::Ended | GiveUp::Lost { retry: false });
            if failed {
                o.gave_up = before.saturating_add(1);
            }
            // The cue engine counts the seek's run from its start; the old voice now counts so
            // too, and tells the run's length in that count, so its end and an auto-follow
            // keep the sample its sound ends on.
            if let Some(from) = seek {
                let t = now.max(from);
                if let Some(pos) = o.position(t) {
                    o.delay = signed_diff(t - from, pos);
                    if !o.preview
                        && let Some(frames) = o.length_from(t)
                    {
                        fx.feedback.push(Input::ActionLength {
                            cue: r.cue,
                            run: r.run,
                            frames,
                        });
                    }
                }
            }
        }
        self.by_run.insert(r.run, old);
        // The core forgot the run's length for the edited plan, and the voice that was to tell
        // it goes: the old voice tells its own again (none while it loops until devamped).
        if replanning
            && let Some(o) = self.recs.get(&old)
            && !o.preview
            && o.paused_at.is_none()
            && let Some(frames) = o.length_from(now)
        {
            fx.feedback.push(Input::ActionLength {
                cue: r.cue,
                run: r.run,
                frames,
            });
        }
        if failed && before == 0 {
            let name = cue_of(env, r.cue)
                .map(|c| c.number.clone().unwrap_or_else(|| c.name.clone()))
                .unwrap_or_default();
            let cause = match why {
                GiveUp::NoStream => "its audio could not be streamed",
                GiveUp::Lost { .. } => "its audio file can no longer be opened",
                _ => "its audio file could not be read in time",
            };
            let again = match why {
                GiveUp::Lost { retry: false } => "",
                _ if replanning => " and the change is tried again",
                _ => " and the move is tried again",
            };
            let (code, message) = if seek.is_some() {
                let text = format!(
                    "cue {name}: {cause} to move it to the point asked for; it plays on where it \
                     was"
                );
                ("seek_refused", text)
            } else if replanning {
                let text = format!(
                    "cue {name}: {cause} to follow the change to its slices or rate; it \
                     plays on as it was{again}"
                );
                ("move_delayed", text)
            } else {
                let text = format!(
                    "cue {name}: {cause} to move it to its patch's new audio device; it plays on \
                     where it was{again}"
                );
                ("move_delayed", text)
            };
            fx.warnings.push(message.clone());
            fx.notices.push((code, message, Some(r.cue)));
        }
        for (t, q) in devamps {
            if let Queued::Devamp { stop } = q
                && let Some(o) = self.recs.get_mut(&old)
            {
                o.devamp_stop = stop;
            }
            fx.commands.push((t.max(now), queued(old, q)));
        }
    }

    /// A move to another device, or a seek, whose stream could not open the file its voice
    /// plays (moved or deleted since, or changed so the probe the voice kept no longer holds):
    /// the voice it was to replace has that file open and plays on where it is
    /// ([`Self::give_up_move`]), never cut short. If the cue now names another file of the
    /// same sound (relinked to where the file was moved), that voice reads it from now on and
    /// the move is tried again at once; a seek, or a paused move with no voice playing, reads
    /// it instead. With no such file a paused one fails its run, as any stream failure does; so
    /// does a movie's whose file now holds sound of another kind, playing or not.
    /// `true` if `id` was such a move.
    fn lost_file(&mut self, id: VoiceId, env: &Env<'_>, fx: &mut Effects) -> bool {
        let Some(r) = self.recs.get(&id) else {
            return false;
        };
        let error = match &r.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } if r.reads_kept() && !r.stream_failed => p.stream.handle.error(),
            _ => None,
        };
        let Some(error) = error else {
            return false;
        };
        // Its movie was written over with sound of another kind: the voice playing reads that
        // too, as noise, so there is nothing to play on.
        let noise = r.source.as_ref().is_some_and(|s| s.is_movie())
            && error == openlab_audio::MediaError::Changed;
        let other = other_file(r, env);
        let seek = !r.relocated && !r.hands_over;
        // A seek is not tried again: the operator asks for another if they like.
        let retry = !seek && matches!(other, Other::Probing);
        let playing = (r.replaces).filter(|o| !noise && self.recs.contains_key(o));
        let kept = r.media.clone();
        match (playing, other) {
            (Some(old), Other::Same(source)) if !seek => {
                self.give_up_move(id, GiveUp::Reread, env, fx);
                if let Some(o) = self.recs.get_mut(&old) {
                    o.media = cue_media(env, o.cue);
                    o.source = Some(source);
                }
            }
            (Some(_), Other::Probing | Other::Not) => {
                self.give_up_move(id, GiveUp::Lost { retry }, env, fx);
                fx.reprobe.extend(kept);
            }
            (_, Other::Same(source)) => {
                if let Some(r) = self.recs.get_mut(&id)
                    && let Phase::Waiting { prepared, .. } = &mut r.phase
                {
                    *prepared = None;
                    r.media = cue_media(env, r.cue);
                    r.source = Some(source);
                }
            }
            (None, _) => {
                if let Some(r) = self.recs.get_mut(&id) {
                    r.stream_failed = true;
                    fx.notices.extend(r.movie_lost());
                    fx.feedback.push(r.failure(BrokenReason::StreamFailed));
                }
                fx.reprobe.extend(kept);
            }
        }
        true
    }

    /// Lets go of the voice a seek waiting in record `id` was to replace: it fades out over the
    /// crossfade from `at` (the seek did not happen, or was stopped or paused first), its effects
    /// ringing on if `ring`.
    pub(super) fn fade_replaced(
        &mut self,
        id: VoiceId,
        at: SampleTime,
        ring: bool,
        floor: Option<SampleTime>,
        fx: &mut Effects,
    ) {
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let Some(old) = r.replaces.take() else {
            return;
        };
        let (fade, run) = (r.release_fade, r.run);
        let at = self.stop_date(old, at, floor);
        if ring {
            return self.let_go(old, run, (at, fade), fx);
        }
        // Until it is silent it is the run's: a hard stop in its fade reaches it.
        self.trails.insert(old, run);
        fx.commands
            .push((at, CommandKind::StopVoice { voice: old, fade }));
    }

    /// Stops run `run` on `at`: with `ring` its effects sound on, else nothing of it does, what
    /// rings of it already included.
    fn stop(
        &mut self,
        run: RunId,
        (at, fade, ring): (SampleTime, Option<StopFade>, bool),
        floor: Option<SampleTime>,
        fx: &mut Effects,
    ) {
        let mixer_fade = fade.map_or(Fade::NONE, |f| Fade::new(f.frames, to_curve(f.curve)));
        if !ring {
            for voice in self.trailing(run) {
                let at = self.stop_date(voice, at, floor);
                let fade = mixer_fade;
                fx.commands
                    .push((at, CommandKind::StopVoice { voice, fade }));
            }
        }
        // The voice crossfading out to this run's goes with it, unless it is gone sooner anyway.
        let mut outgoing: Vec<(VoiceId, SampleTime)> = (self.outgoing.iter())
            .filter(|(_, (of, _))| *of == run)
            .map(|(id, (_, gone))| (*id, *gone))
            .collect();
        outgoing.sort_by_key(|(id, _)| id.0);
        for (voice, gone) in outgoing {
            let at = self.stop_date(voice, at, floor);
            if at.saturating_add(mixer_fade.frames) < gone {
                let fade = mixer_fade;
                fx.commands
                    .push((at, CommandKind::StopVoice { voice, fade }));
            }
        }
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        let playing = self
            .recs
            .get(&id)
            .is_some_and(|r| matches!(r.phase, Phase::Playing));
        if playing {
            let at = self.stop_date(id, at, floor);
            if ring {
                return self.release_voice(id, at, fx);
            }
            let fade = mixer_fade;
            fx.commands
                .push((at, CommandKind::StopVoice { voice: id, fade }));
            // The record goes when the mixer reports the voice finished.
        } else {
            // A seek still waiting: the voice it was to replace is what sounds, and stops so.
            if let Some(r) = self.recs.get_mut(&id) {
                r.release_fade = mixer_fade;
            }
            self.fade_replaced(id, at, ring, floor, fx);
            self.remove(id);
        }
    }

    /// Before a pause at `at` of the run of record `id`: a move of its voice to its cue's edited
    /// slices still waiting to swap is taken back where nothing is lost by it, and followed
    /// again from the resume. The voice that sounds is then paused in the mixer, its frames
    /// ready, and resumes on the sample with those beside it, however soon; one planned again
    /// from the pause would have its stream still to read. Not where the new plan is heard before
    /// the move would be made again: it is taken at the pause.
    /// The record that stands for the run now.
    fn keep_for_resume(
        &mut self,
        id: VoiceId,
        at: SampleTime,
        env: &Env<'_>,
        fx: &mut Effects,
    ) -> VoiceId {
        let Some(r) = self.recs.get(&id) else {
            return id;
        };
        let waits = r.relocated && matches!(r.phase, Phase::Waiting { .. });
        let old = (r.replaces.filter(|_| waits)).and_then(|o| Some((o, self.recs.get(&o)?)));
        let Some((old, o)) = old else {
            return id;
        };
        let stays = cue_of(env, r.cue)
            .and_then(|c| place(env.patches, env.doc, &c.kind, r.outlet))
            .is_some_and(|to| {
                env.patches.slot_output(to.slot) == o.slot.and_then(|s| env.patches.slot_output(s))
            });
        let date = self.stop_date(old, at, env.floor).max(self.hold);
        let lead =
            seconds_to_samples(MOVE_LEAD + SEEK_CROSSFADE, env.rate).saturating_add(2 * env.window);
        if !stays || !replan::is_clear(o, date, lead, env) {
            return id;
        }
        self.give_up_move(id, GiveUp::Withdrawn { retry: false }, env, fx);
        if let Some(o) = self.recs.get_mut(&old) {
            o.edit_waits = true;
        }
        old
    }

    /// A pause of a voice on the primary device during its outage (`floor`) is dated, like a
    /// stop, on the first sample the mixer renders when the device is back, so no voice plays
    /// one more block (a voice on another device, which plays on, is paused on `at`). One whose
    /// start is still ahead is paused on that start, and the others of the call with it
    /// ([`Self::hold_together`]). The mixer then holds the voice `at − date` frames earlier (or
    /// later: negative) than the engine thinks: that is counted into the action's length
    /// ([`VoiceRec::put_back`]), so the engine's end stays the voice's.
    fn pause(&mut self, run: RunId, at: SampleTime, env: &Env<'_>, fx: &mut Effects) {
        let floor = env.floor;
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        let soonest = env.soonest(at);
        let id = self.keep_for_resume(id, soonest, env, fx);
        // What sounds is a waiting move's old voice, on its own device.
        let sounding = self.sounding_for(id);
        let date = self.stop_date(sounding, soonest, floor).max(self.hold);
        // A move still waiting: what its voice will play from the pause (its cue's edited plan
        // when it follows one).
        let plan_at_pause = self
            .recs
            .get(&id)
            .filter(|r| r.relocated)
            .and_then(|r| r.replaces)
            .and_then(|o| self.recs.get(&o))
            .and_then(|o| replan::plan_move(o, date, env));
        // A seek still waiting: the voice it was to replace fades out (as a pause declicks);
        // the moved voice waits for the resume.
        self.fade_replaced(id, date, true, floor, fx);
        if let Some(cross) = self.crosses.get_mut(&run) {
            cross.pause(date);
        }
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        match &mut r.phase {
            Phase::Playing => {
                r.paused_at = Some(date);
                fx.commands
                    .push((date, CommandKind::PauseVoice { voice: id }));
                r.hold_values(id, date, fx);
                r.put_back(signed_diff(at, date), fx);
            }
            Phase::Waiting {
                paused,
                start,
                prepared,
                ..
            } => {
                *paused = true;
                // A move to another device was to take over later; it takes over where the
                // pause stops the sound instead (planned again from then; its stream is read
                // again on the resume).
                if r.relocated
                    && let Some(s) = *start
                    && s > date
                    && let Some(plan) = plan_at_pause
                {
                    let back = s - date;
                    let counted = r.offset.saturating_add_signed(r.delay).saturating_sub(back);
                    *start = Some(date);
                    *prepared = None;
                    r.take_move_plan(plan, counted, fx);
                }
            }
            Phase::Ended => {}
        }
    }

    fn resume(
        &mut self,
        cue: CueId,
        run: RunId,
        paused: RunId,
        at: SampleTime,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) {
        self.rekey_rings(paused, run);
        let Some(old) = self.by_run.get(&paused).copied() else {
            return;
        };
        let new = env.ids.next(env.doc);
        let Some(mut r) = self.recs.remove(&old) else {
            return;
        };
        self.by_run.remove(&paused);
        r.run = run;
        // Not before the pause, which may still be ahead: the mixer would ignore it.
        let asked = at;
        let at = env.soonest(at);
        let at = match r.phase {
            Phase::Playing => at.max(r.began()),
            _ => at,
        };
        if let Some(cross) = self.crosses.get_mut(&run) {
            cross.resumed_on(at);
        }
        r.resumed_at = Some(at);
        r.frozen = None;
        // A move to another device resumed takes no answer of its old voice from now on: the
        // cue engine sends its pending devamp again for the fresh run.
        r.moved_from = None;
        // Only the id just replaced can still carry an event; an older one is named for one
        // more meter read (`gone`) and then forgotten, so a cue paused and resumed many times
        // keeps one alias, not one per resume.
        if let Some(older) = r.prev_id.replace(old) {
            self.aliases.remove(&older);
        }
        self.gone.push((old, cue));
        self.aliases.insert(old, (new, paused));
        match &mut r.phase {
            Phase::Playing => {
                if let Some(p) = r.paused_at.take() {
                    r.paused_frames = r.paused_frames.saturating_add(at.saturating_sub(p));
                    if let Some(rack) = &mut r.rack {
                        rack.stood_still(p, at);
                        self.next_step = 0;
                    }
                }
                fx.commands.push((
                    at,
                    CommandKind::ResumeVoice {
                        voice: old,
                        new_id: new,
                    },
                ));
                r.put_back(signed_diff(at, asked), fx);
                if std::mem::take(&mut r.edit_waits) {
                    r.retry_at = Some(at);
                }
                self.insert(new, r);
            }
            Phase::Waiting {
                paused: held,
                start,
                ..
            } => {
                *held = false;
                if start.is_some() {
                    *start = Some(at);
                }
                self.insert(new, r);
                self.try_start(new, env, fx);
            }
            Phase::Ended => {
                // The voice ended while paused: the mixer ignores the resume of an unknown voice,
                // so the end is reported for the fresh run (M2-E (a)).
                fx.deferred.push((at, Input::ActionEnded { cue, run, at }));
                self.drop_aliases(&r);
                if r.rack.is_some() {
                    self.leave(cue, run);
                }
            }
        }
    }

    /// Follows the Timecode output override: every Timecode voice goes silent (or sounds again)
    /// at `at` when it changes, and voices that start later start in the state it holds.
    pub fn set_timecode_muted(
        &mut self,
        ws: &Workspace,
        muted: bool,
        at: SampleTime,
        fx: &mut Effects,
    ) {
        if self.timecode_muted == muted {
            return;
        }
        self.timecode_muted = muted;
        let runs: Vec<RunId> = self
            .recs
            .values()
            .filter(|r| {
                matches!(
                    ws.find_cue(r.cue).map(|c| &c.kind),
                    Some(CueKind::Timecode { .. })
                )
            })
            .map(|r| r.run)
            .collect();
        for run in runs {
            let gain = if muted { 0.0 } else { 1.0 };
            let cmd = Queued::Ramp {
                target: GainTarget::Master,
                gain,
                fade: Fade::NONE,
                shape: None,
            };
            self.command(run, at, cmd, fx);
        }
    }

    fn command(&mut self, run: RunId, at: SampleTime, cmd: Queued, fx: &mut Effects) {
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        // A move to another device still waiting to swap: the voice it moves from is what
        // sounds, so it leaves its loop at the end of the pass under way now. The move then
        // waits for the answer and plays on from where that voice is ([`move_plan`] with the
        // cut), as if the devamp had come before the move.
        let moving_from = self
            .recs
            .get(&id)
            .filter(|r| r.relocated && matches!(r.phase, Phase::Waiting { .. }))
            .and_then(|r| r.replaces);
        if let (Some(old), Queued::Devamp { stop }) = (moving_from, &cmd)
            && let Some(o) = self.recs.get_mut(&old)
        {
            o.devamp_stop = *stop;
            o.devamps_out = o.devamps_out.saturating_add(1);
            fx.commands.push((at, queued(old, cmd)));
            return;
        }
        // What the run's earlier voices still sound keeps its levels.
        if let Queued::Ramp { .. } = &cmd {
            for voice in self.trailing(run) {
                fx.commands.push((at, queued(voice, cmd.clone())));
            }
        }
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        match &mut r.phase {
            Phase::Playing => fx.commands.push((at, queued(id, cmd))),
            Phase::Waiting { queue, .. } => {
                // A seek still waiting: the voice it moves from is what sounds until the swap,
                // so it follows every level change too (a seek's devamp is the moved voice's
                // alone: it plays on from another point).
                if let (Some(old), Queued::Ramp { .. }) = (r.replaces, &cmd) {
                    fx.commands.push((at, queued(old, cmd.clone())));
                }
                queue.push((at, cmd));
            }
            Phase::Ended => {}
        }
    }

    /// Lets go of a run's voice that is not playing (or forgets one that is).
    pub(super) fn release(&mut self, run: RunId) {
        if let Some(&id) = self.by_run.get(&run) {
            self.remove(id);
        }
    }

    pub(super) fn insert(&mut self, id: VoiceId, r: VoiceRec) {
        self.by_run.insert(r.run, id);
        self.recs.insert(id, r);
    }

    pub(super) fn remove(&mut self, id: VoiceId) -> Option<VoiceRec> {
        let r = self.recs.remove(&id)?;
        if self.by_run.get(&r.run) == Some(&id) {
            self.by_run.remove(&r.run);
        }
        self.drop_aliases(&r);
        self.trails.remove(&id);
        self.outgoing.remove(&id);
        if r.rack.is_some() && !r.retired {
            self.leave(r.cue, r.run);
        }
        self.freed |= !r.preview;
        // A voice a move to another device is taking over, gone (its device lost, a fault)
        // before it answered a devamp sent to it: the moved voice carries the devamp out
        // instead and answers it, so the run still leaves its loop.
        if r.devamps_out > 0
            && let Some(w) = (self.recs.values_mut())
                .find(|w| w.moved_from == Some(id) && matches!(w.phase, Phase::Waiting { .. }))
            && let Phase::Waiting { queue, .. } = &mut w.phase
        {
            queue.push((
                0,
                Queued::Devamp {
                    stop: r.devamp_stop,
                },
            ));
            w.moved_from = None;
        }
        if self.gone.len() >= GONE_LIMIT {
            self.gone.remove(0);
        }
        self.gone.push((id, r.cue));
        Some(r)
    }

    fn drop_aliases(&mut self, r: &VoiceRec) {
        if let Some(o) = r.prev_id {
            self.aliases.remove(&o);
        }
    }
}

/// Whether `cue` is a Timecode cue.
fn is_timecode(env: &Env<'_>, cue: CueId) -> bool {
    matches!(
        cue_of(env, cue).map(|c| &c.kind),
        Some(CueKind::Timecode { .. })
    )
}
