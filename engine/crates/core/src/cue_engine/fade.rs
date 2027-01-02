// SPDX-License-Identifier: GPL-3.0-or-later

//! Fade cues (CT-10, audio levels; VID-05, a picture's geometry): a fade of the target's levels
//! over the cue's duration, as `Ramp` actions the mixer carries out: absolute for an audio cue,
//! relative for the audio cues in a group (QLab check F2). A Video target's ticked picture values
//! (opacity, position, scale, rotation) are faded by the same ramps, which the binary sends to
//! the stage host instead of the mixer. So are the ticked effects of its target's sound (AUD-16)
//! and picture (VID-10).

use std::collections::BTreeSet;

use crate::cue::{Cue, CueKind, TargetType};
use crate::fade_curve::{AudioDomain, RampCurve};
use crate::fade_path::{FadePath, PathAxis, PathRamp};
use crate::model::{CueId, Target, Workspace};
use crate::video_geometry::{FadeGeometry, Orientation, PictureParam, Turn, VideoGeometry};

use super::effects::effect_moves;
use super::level::{self, Level, LevelParam, LevelRamp};
use super::operations::StopHow;
use super::run::{FadeRamp, FadeRun, Phase, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, EngineWarning};
use super::{Ctx, CueEngine};

impl CueEngine {
    /// The action of Fade cue `cue` started on `at`: every playing audio cue it targets ramps
    /// from its current levels to the fade's, ending when the fade's action ends. A group
    /// or list target's audio cues, and an audio target of a Fade in relative mode, move by the fade's
    /// levels instead (relative: each level's gain is
    /// multiplied by the fade's, i.e. its dB are added), as QLab does (check F2).
    pub(super) fn fade_begin(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(CueKind::Fade {
            target,
            curve,
            levels,
            stop_target_when_done,
            mode,
            geometry: picture,
            path,
            rate,
            effects,
            picture_effects,
            ..
        }) = self.cue_in(ws, cue).map(|c| &c.kind)
        else {
            return;
        };
        let offset = match self.slots.get(&cue) {
            Some(Slot::Active(run)) => run.action_offset,
            _ => 0,
        };
        // A looping path has no end: its path values go round until the Fade is stopped (each
        // pass its duration long, `path_end`); every other value it moves takes one pass (`end`).
        let (seq, end, path_end, pass) = match self.slots.get(&cue) {
            Some(Slot::Active(run)) => match (run.phase, run.duration) {
                (
                    Phase::Action {
                        end: Some(end),
                        start,
                    },
                    _,
                ) => (run.seq, end, end, end.saturating_sub(start)),
                (Phase::Action { end: None, start }, Some(d)) if path.loops() => (
                    run.seq,
                    start.saturating_add(d.saturating_sub(offset)),
                    SampleTime::MAX,
                    d,
                ),
                _ => return,
            },
            _ => return,
        };
        // This run is the one a revert undoes from now on, whatever it moves.
        self.reverts.remove(&cue);
        self.faded.push(cue);
        // Until a path is followed (below) a looping Fade ends after one pass like any other, so
        // one whose target is gone, not running or not a picture never runs for ever.
        if let Some(Slot::Active(run)) = self.slots.get_mut(&cue)
            && let Phase::Action { start, end: None } = run.phase
        {
            run.phase = Phase::Action {
                start,
                end: Some(end),
            };
        }
        // Aimed at an output patch: its levels move, no cue's.
        if self
            .cue_in(ws, cue)
            .is_some_and(|c| c.kind.target_type() == TargetType::Patch)
        {
            // Told to leave the patches alone, an audition runs out its time and moves none.
            if !self.route_of(cue).moves_patches() {
                return;
            }
            let level_curve =
                RampCurve::of_fade(curve, curve.audio_domain, ws.settings.limits().min_db);
            let patch = self.patch_fade_begin(cue, (seq, at, end, offset), cx);
            if let Some(Slot::Active(run)) = self.slots.get_mut(&cue) {
                run.fade = Some(FadeRun {
                    ramps: Vec::new(),
                    patch,
                    targets: Vec::new(),
                    stop_target: None,
                    picture_curve: level_curve.clone(),
                    curve: level_curve,
                    retimed: false,
                    passed: None,
                    taken_over: false,
                });
            }
            return;
        }
        // A cue with target problems never reaches its action (see `broken.rs`), so these only
        // act when the static problems are out of date: a model change the binary did not
        // signal (`model_changed`) inside a cue or group. They are also how the types say "no
        // target". Tested in `tests.rs`.
        let Some(target) = *target else {
            return cx.warn(EngineWarning::NoTarget { cue });
        };
        let Some(aimed_at) = self.target_in(ws, target) else {
            return cx.warn(EngineWarning::TargetMissing { cue, target });
        };
        let quiet = match aimed_at {
            Target::Cue(target) => self.warn_in_show(cue, target, cx),
            // A list with nothing playing in it is no mistake of the Fade's.
            Target::List(list) => {
                self.warn_list_in_show(cue, list.id, cx);
                true
            }
        };
        let relative = aimed_at.holds_cues() || *mode == crate::cue::FadeMode::Relative;
        let limits = ws.settings.limits();
        // Audio levels move in the Fade's audio domain, down to the workspace's minimum; a
        // picture's values follow the same shapes evenly.
        let level_curve = RampCurve::of_fade(curve, curve.audio_domain, limits.min_db);
        let picture_curve = RampCurve::of_fade(curve, AudioDomain::Linear, limits.min_db);
        let candidates: Vec<&Cue> = match aimed_at {
            Target::Cue(model) => match &model.kind {
                // A Video cue's sound fades as an Audio cue's.
                CueKind::Audio { .. }
                | CueKind::Mic { .. }
                | CueKind::Video { .. }
                | CueKind::Text { .. } => vec![model],
                // A group fades the cues with sound inside it (any depth) that are playing now.
                CueKind::Group { .. } => (self.members(aimed_at, ws).into_iter())
                    .filter_map(|id| self.cue_in(ws, id))
                    .filter(|c| c.kind.levels().is_some())
                    .collect(),
                _ => return cx.warn(EngineWarning::TargetWrongKind { cue, target }),
            },
            // As a list does.
            Target::List(_) => (self.members(aimed_at, ws).into_iter())
                .filter_map(|id| self.cue_in(ws, id))
                .filter(|c| c.kind.levels().is_some())
                .collect(),
        };
        let mut fade = FadeRun {
            ramps: Vec::new(),
            patch: None,
            targets: Vec::new(),
            stop_target: stop_target_when_done.then_some(target),
            curve: level_curve.clone(),
            picture_curve: picture_curve.clone(),
            retimed: false,
            passed: None,
            taken_over: false,
        };
        let now = cx.now;
        let mut seen = BTreeSet::new();
        let mut follows_path = false;
        for c in candidates {
            if !seen.insert(c.id) {
                continue;
            }
            // A Text cue has a picture and no sound: only its picture values move.
            let base = c.kind.levels();
            if base.is_none() && !matches!(c.kind, CueKind::Text { .. }) {
                continue;
            }
            let outputs = level::cue_outputs(ws, &c.kind);
            // Input levels are the target's own: a Group's Fade moves none inside it.
            let wanted = level::fade_targets(
                levels,
                &c.kind,
                outputs,
                (!relative).then_some(limits),
                c.id == target,
            );
            let before = self.state(c.id);
            let Some(Slot::Active(run)) = self.slots.get_mut(&c.id) else {
                continue;
            };
            let Voice::Started {
                at: started, first, ..
            } = run.voice
            else {
                continue;
            };
            if run.broken.is_some() || run.group.is_some() {
                continue;
            }
            fade.targets.push((c.id, run.seq));
            // Never before the voice exists in the mixer or before a command already committed
            // for it (another fade's ramp in the lookahead window); the end stays on the fade's.
            let start = run.commit(at.max(now).max(started));
            let frames = end.saturating_sub(start);
            // What the mixer makes of the ramp (a 0-frame one is de-zippered), so the tracked
            // level is the sound's.
            let (heard_frames, heard_curve) = level::heard(
                start,
                frames,
                &level_curve,
                first,
                self.config.sample_rate().get(),
            );
            let mut moved = false;
            for &(param, gain) in &wanted {
                let from = run
                    .levels
                    .get(&param)
                    .map(|l| l.value(start))
                    .or_else(|| base.and_then(|b| level::model_gain(b, param, outputs)))
                    .unwrap_or(0.0);
                // Relative: the level moves by the fade's dB from where it is now (so a silent
                // level stays silent and is left alone), within the workspace limits.
                let gain = if relative {
                    if from == 0.0 {
                        continue;
                    }
                    level::limit_gain(limits, from * gain)
                } else {
                    gain
                };
                moved = true;
                cx.out.push(Action::Ramp {
                    cue: c.id,
                    run: run.run,
                    at: start,
                    param,
                    gain,
                    frames,
                    curve: level_curve.clone(),
                });
                run.levels.insert(
                    param,
                    Level {
                        owner: Some((cue, seq)),
                        cause: Some((cue, seq)),
                        from,
                        to: gain,
                        start,
                        frames: heard_frames,
                        curve: heard_curve.clone(),
                        turn: None,
                        path: None,
                    },
                );
                fade.ramps.push(FadeRamp {
                    cue: c.id,
                    seq: run.seq,
                    param,
                    gain,
                    from,
                    // In action time: a load to time starts the action `offset` samples in.
                    lead: start.saturating_sub(at).saturating_add(offset),
                    frames,
                });
            }
            // An Audio or Video cue's rate, from the one it plays at to the Fade's, in either
            // mode; a Group's Fade moves none. No de-zipper: the binary glides it along the
            // stream (a Video cue's picture with it).
            if rate.on
                && c.id == target
                && matches!(c.kind, CueKind::Audio { .. } | CueKind::Video { .. })
                && let Some(given) = &run.given
                && let Some(own) = given.playback.map(|p| p.rate as f32)
            {
                let param = LevelParam::Rate;
                let from = run.levels.get(&param).map_or(own, |l| l.value(start));
                let gain = rate.to as f32;
                moved = true;
                cx.out.push(Action::Ramp {
                    cue: c.id,
                    run: run.run,
                    at: start,
                    param,
                    gain,
                    frames,
                    curve: picture_curve.clone(),
                });
                run.levels.insert(
                    param,
                    Level {
                        owner: Some((cue, seq)),
                        cause: Some((cue, seq)),
                        from,
                        to: gain,
                        start,
                        frames,
                        curve: picture_curve.clone(),
                        turn: None,
                        path: None,
                    },
                );
                fade.ramps.push(FadeRamp {
                    cue: c.id,
                    seq: run.seq,
                    param,
                    gain,
                    from,
                    lead: start.saturating_sub(at).saturating_add(offset),
                    frames,
                });
            }
            // The target's effects, those of its sound and its picture; a Group has none.
            if c.id == target {
                for m in effect_moves(run, [effects, picture_effects], relative, start) {
                    let frames = if m.glides { frames } else { 0 };
                    moved |= m.glides;
                    cx.out.push(Action::Ramp {
                        cue: c.id,
                        run: run.run,
                        at: start,
                        param: m.param,
                        gain: m.to,
                        frames,
                        curve: picture_curve.clone(),
                    });
                    run.levels.insert(
                        m.param,
                        Level {
                            owner: Some((cue, seq)),
                            cause: Some((cue, seq)),
                            from: m.from,
                            to: m.to,
                            start,
                            frames,
                            curve: picture_curve.clone(),
                            turn: None,
                            path: None,
                        },
                    );
                    fade.ramps.push(FadeRamp {
                        cue: c.id,
                        seq: run.seq,
                        param: m.param,
                        gain: m.to,
                        from: m.from,
                        lead: start.saturating_sub(at).saturating_add(offset),
                        frames,
                    });
                }
            }
            // A picture's values: only of a Video cue the Fade names itself (a group's Fade moves
            // levels only).
            let moves = match &c.kind {
                CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. }
                    if c.id == target =>
                {
                    picture_moves(run, geometry, picture, path, relative, (start, pass))
                }
                _ => Vec::new(),
            };
            for m in moves {
                let param = LevelParam::Picture(m.param);
                let (from, to) = (m.from as f32, m.to as f32);
                moved = true;
                follows_path |= m.path.is_some();
                let frames = if m.path.is_some() {
                    path_end.saturating_sub(start)
                } else {
                    frames
                };
                // Drawn as sent: a picture has no de-zipper, 0 frames is at once.
                let level = Level {
                    owner: Some((cue, seq)),
                    cause: Some((cue, seq)),
                    from,
                    to,
                    start,
                    frames,
                    curve: picture_curve.clone(),
                    turn: m.turn,
                    path: m.path,
                };
                let ramp = Action::Ramp {
                    cue: c.id,
                    run: run.run,
                    at: start,
                    param,
                    gain: to,
                    frames,
                    curve: picture_curve.clone(),
                };
                cx.out.push(level::with_shape(ramp, &level, from));
                run.levels.insert(param, level);
                if run.geometry.is_none()
                    && let CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. } =
                        &c.kind
                {
                    run.geometry = Some(*geometry);
                }
                fade.ramps.push(FadeRamp {
                    cue: c.id,
                    seq: run.seq,
                    param,
                    gain: to,
                    from,
                    lead: start.saturating_sub(at).saturating_add(offset),
                    frames,
                });
            }
            if frames > 0 && moved {
                run.faders.insert(cue);
            }
            self.report(c.id, before, at, cx);
        }
        if fade.targets.is_empty() && !quiet {
            cx.warn(EngineWarning::TargetNotRunning { cue, target });
        }
        self.note_revert(cue, seq, &fade.ramps);
        if let Some(Slot::Active(run)) = self.slots.get_mut(&cue) {
            run.fade = Some(fade);
            if follows_path
                && path_end == SampleTime::MAX
                && let Phase::Action { start, .. } = run.phase
            {
                run.phase = Phase::Action { start, end: None };
            }
        }
    }

    /// The fade's action completed on `at`: its targets have reached its levels. With "stop
    /// target when done" the target stops (hard) on that sample.
    pub(super) fn fade_finish(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let Some(fade) = run.fade.take() else {
            return;
        };
        let seq = run.seq;
        let stops = fade.stop_target.and_then(|target| match fade.passed {
            None => Some(target),
            Some(Some(there)) => Some(there),
            // None it would have met there; but what it has faded does not play on silent.
            Some(None) => (fade.targets.iter())
                .any(|(id, seq)| {
                    *id == target && self.slots.run(id).is_some_and(|run| run.seq == *seq)
                })
                .then_some(target),
        });
        if let Some(target) = stops {
            let aimed_at = self.target_in(cx.ws, target);
            self.as_of(at, cx, |e, cx| match aimed_at {
                Some(Target::List(list)) => e.stop_list(cue, list, cx),
                _ => e.stop_tree(target, StopHow::Ring, cx),
            });
        }
        if fade.retimed {
            // Shortened while it ran (QLab 5 keeps the rate): a level still on its way stays
            // where its curve has got to now. Taken over by an edit of its target: the picture
            // values it still moves go on to their ends on their own (Q524), except a looping
            // path's, which has no end and is held where it is.
            let when = at.max(cx.now);
            let mut held = fade.clone();
            if fade.taken_over {
                let mut circling = Vec::new();
                for r in fade.ramps.iter().filter(|r| r.param.is_drawn()) {
                    if let Some(level) = self.level_mut(r.cue, r.seq, r.param)
                        && level.owner == Some((cue, seq))
                    {
                        if level.path.as_ref().is_some_and(|p| p.looped) {
                            circling.push(r.param);
                        } else {
                            level.owner = None;
                        }
                    }
                }
                held.ramps
                    .retain(|r| !r.param.is_drawn() || circling.contains(&r.param));
            }
            return self.hold_fade(cue, seq, &held, when, false, cx);
        }
        for r in &fade.ramps {
            if let Some(level) = self.level_mut(r.cue, r.seq, r.param)
                && level.owner == Some((cue, seq))
            {
                level.owner = None;
            }
        }
        if let Some(patch) = &fade.patch {
            self.patch_fade_release(cue, seq, patch);
        }
        self.unfade(cue, &fade, at, cx);
    }

    /// Stops the fade's ramps where they are on `at` (a pause or a stop of the Fade cue). A
    /// pause keeps them as this fade's, so a resume can carry on.
    pub(super) fn hold_fade(
        &mut self,
        cue: CueId,
        seq: u64,
        fade: &FadeRun,
        at: SampleTime,
        keep: bool,
        cx: &mut Ctx,
    ) {
        if let Some(patch) = &fade.patch {
            self.patch_fade_hold((cue, seq), patch, at, keep, cx);
        }
        for r in &fade.ramps {
            let Some(Slot::Active(run)) = self.slots.get_mut(&r.cue) else {
                continue;
            };
            if run.seq != r.seq {
                continue;
            }
            let voice = run.run;
            let committed = run.committed;
            let Some(level) = run.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some((cue, seq)) {
                continue;
            }
            // Not before the ramp's own start, nor any other command committed for the voice:
            // one committed for a later sample would otherwise overtake the hold in the mixer.
            let when = at.max(level.start).max(committed);
            if when >= level.end() {
                level.owner = None;
                continue;
            }
            run.committed = when;
            let gain = level.value(when);
            // A path's place is kept as the share of the way along it, for a resume.
            let path = (level.path.as_ref()).map(|p| p.resumed(p.share_at(when - level.start)));
            *level = Level {
                turn: level.turn,
                path,
                cause: level.cause,
                ..Level::held(gain, when, keep.then_some((cue, seq)))
            };
            let ramp = Action::Ramp {
                cue: r.cue,
                run: voice,
                at: when,
                param: r.param,
                gain,
                frames: 0,
                curve: level.curve.clone(),
            };
            cx.out.push(level::with_shape(ramp, level, gain));
        }
        self.unfade(cue, fade, at, cx);
    }

    /// A paused Fade cue resumes on `at`: its held ramps carry on to its levels, ending on its
    /// (shifted) end sample.
    pub(super) fn resume_fade(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let now = cx.now;
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return;
        };
        // A looping path's Fade has no end (`fade_begin`).
        let (
            Some(fade),
            Phase::Action {
                start: action_start,
                end,
            },
        ) = (run.fade.clone(), run.phase)
        else {
            return;
        };
        let end = end.unwrap_or(SampleTime::MAX);
        let seq = run.seq;
        let offset = run.action_offset;
        // The action's length (as `begin_action` timed it): a re-timed fade goes to where its
        // planned curve is at its new end, not to the fade's levels.
        let length = end.saturating_sub(action_start).saturating_add(offset);
        let rate = self.config.sample_rate().get();
        let limits = cx.ws.settings.limits();
        if let Some(patch) = &fade.patch {
            self.patch_fade_resume(
                (cue, seq),
                patch,
                (at, action_start, end, offset),
                (fade.retimed, &fade.curve),
                cx,
            );
        }
        let mut moving = BTreeSet::new();
        for r in &fade.ramps {
            let Some(Slot::Active(target)) = self.slots.get_mut(&r.cue) else {
                continue;
            };
            if target.seq != r.seq {
                continue;
            }
            let voice = target.run;
            let committed = target.committed;
            let Some(level) = target.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some((cue, seq)) {
                continue;
            }
            let start = at.max(now).max(level.start).max(committed);
            target.committed = start;
            // Each ramp keeps its planned rate: it ends where its plan ends (moved on by the
            // pauses, as the action start is), or with the action if that is earlier (a fade
            // shortened while it ran). Unedited, the two are the same sample.
            let planned =
                action_start.saturating_add(r.lead.saturating_add(r.frames).saturating_sub(offset));
            let frames = end.min(planned).saturating_sub(start);
            let voice_start = match target.voice {
                Voice::Started { first, .. } => first,
                Voice::None | Voice::Loaded => 0,
            };
            let picture = !r.param.is_gain();
            let curve = if picture {
                &fade.picture_curve
            } else {
                &fade.curve
            };
            let (heard_frames, heard_curve) = if picture {
                (frames, curve.clone())
            } else {
                level::heard(start, frames, curve, voice_start, rate)
            };
            let gain = match (fade.retimed, picture) {
                // A picture's value has no volume limit.
                (true, true) => r.gain_at(length, curve),
                // The plan ran from where it started, perhaps above a limit lowered since.
                (true, false) => level::limit_gain(limits, r.gain_at(length, curve)),
                (false, _) => r.gain,
            };
            let from = level.value(start);
            *level = Level {
                owner: Some((cue, seq)),
                cause: level.cause,
                from,
                to: gain,
                start,
                frames: heard_frames,
                curve: heard_curve,
                turn: level.turn,
                path: level.path.take(),
            };
            let ramp = Action::Ramp {
                cue: r.cue,
                run: voice,
                at: start,
                param: r.param,
                gain,
                frames,
                curve: curve.clone(),
            };
            cx.out.push(level::with_shape(ramp, level, from));
            if frames > 0 {
                moving.insert(r.cue);
            }
        }
        for id in moving {
            let before = self.state(id);
            if let Some(Slot::Active(target)) = self.slots.get_mut(&id) {
                target.faders.insert(cue);
            }
            self.report(id, before, at, cx);
        }
    }

    /// The running Fade cue now stands `to` samples into its action (its run does already): every
    /// level it still moves is at once what its curve has there, and goes on from it, ending with
    /// the action; those of a paused one wait there for the resume. `on`: whether it goes on at all,
    /// or is about to be cut.
    pub(super) fn move_fade(&mut self, cue: CueId, to: SampleTime, on: bool, cx: &mut Ctx) {
        let Some(run) = self.slots.run(&cue) else {
            return;
        };
        let (Some(fade), seq, paused) = (run.fade.clone(), run.seq, run.paused_at.is_some()) else {
            return;
        };
        let limits = cx.ws.settings.limits();
        let rate = self.config.sample_rate().get();
        // A level that goes on from there steps to where the curve is once the step is over.
        let step = if paused { 0 } else { level::edit_frames(rate) };
        let on = on && !paused;
        if let Some(patch) = &fade.patch {
            self.patch_fade_move((cue, seq), patch, to, (&fade.curve, step, on), cx);
        }
        for r in fade.ramps.iter().filter(|r| r.frames > 0) {
            let Some(target) = self.slots.run_mut(&r.cue).filter(|t| t.seq == r.seq) else {
                continue;
            };
            let Voice::Started { first, .. } = target.voice else {
                continue;
            };
            let (voice, when) = (target.run, cx.now.max(target.committed).max(first));
            let glide = match r.param.is_gain() {
                true if when > first => step,
                _ => 0,
            };
            let to = to.saturating_add(if on { glide } else { 0 });
            let Some(level) = target.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some((cue, seq)) {
                continue;
            }
            target.committed = when;
            let into = to.saturating_sub(r.lead).min(r.frames);
            let path = level.path.as_ref().map(|p| p.resumed(0.0));
            let gain = match &path {
                Some(path) => path.value(f64::from(r.from), into) as f32,
                None if r.param.is_gain() => level::limit_gain(limits, r.gain_at(to, &fade.curve)),
                None => r.gain_at(to, &fade.picture_curve),
            };
            *level = Level {
                turn: level.turn,
                path: path.map(|p| p.resumed(p.share_at(into))),
                cause: level.cause,
                ..Level::held(gain, when.saturating_add(glide), Some((cue, seq)))
            };
            let ramp = Action::Ramp {
                cue: r.cue,
                run: voice,
                at: when,
                param: r.param,
                gain,
                frames: glide,
                curve: level.curve.clone(),
            };
            cx.out.push(level::with_shape(ramp, level, gain));
        }
        if on {
            self.resume_fade(cue, cx.now, cx);
        }
    }

    /// The fade no longer moves its targets' levels: they stop reporting `fading` for it.
    fn unfade(&mut self, cue: CueId, fade: &FadeRun, at: SampleTime, cx: &mut Ctx) {
        for &(id, seq) in &fade.targets {
            let before = self.state(id);
            if let Some(Slot::Active(run)) = self.slots.get_mut(&id)
                && run.seq == seq
            {
                run.faders.remove(&cue);
            }
            self.report(id, before, at, cx);
        }
    }

    fn level_mut(&mut self, cue: CueId, seq: u64, param: LevelParam) -> Option<&mut Level> {
        match self.slots.get_mut(&cue) {
            Some(Slot::Active(run)) if run.seq == seq => run.levels.get_mut(&param),
            _ => None,
        }
    }

    /// Every gain Fade cues have set or are moving on cue `cue`, as of sample `at`: its value
    /// then and, while it is still moving (`end > at`), where it is going, when and how. A voice
    /// restarted on `at` (a pause carried out as stop and restart) starts with these values and
    /// gets `Ramp { gain: to, frames: end − at, curve }` for each one still moving.
    pub fn fade_ramps(&self, cue: CueId, at: SampleTime) -> Vec<LevelRamp> {
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return Vec::new();
        };
        run.levels
            .iter()
            .map(|(param, l)| {
                let moving = at < l.end();
                LevelRamp {
                    param: *param,
                    value: l.value(at),
                    to: if moving { l.to } else { l.value(at) },
                    end: l.end(),
                    curve: l.curve.clone(),
                    turn: l.turn,
                    // Going on from the share of the way it has come.
                    path: (l.path.as_ref())
                        .filter(|_| moving)
                        .map(|p| p.resumed(p.share_at(at.saturating_sub(l.start)))),
                }
            })
            .collect()
    }

    /// The gain (linear) a Fade cue has given parameter `param` of a playing audio cue, on
    /// sample `at`. `None` when no fade has touched it (the model's level applies) or the cue
    /// has no runtime. For a sample before a ramp's start it gives the ramp's start value.
    pub fn fade_level(&self, cue: CueId, param: LevelParam, at: SampleTime) -> Option<f32> {
        match self.slots.get(&cue)? {
            Slot::Active(run) => run.levels.get(&param).map(|l| l.value(at)),
            Slot::Loaded(_) | Slot::Broken(_) | Slot::Lost(_) => None,
        }
    }
}

/// Whether a cue of `kind` is a Fade that goes round its path until stopped: a looping path it
/// can follow, aimed at a Video cue (no other target follows a path).
pub(super) fn loops_forever(engine: &CueEngine, ws: &Workspace, kind: &CueKind) -> bool {
    matches!(kind, CueKind::Fade { path, target: Some(target), .. }
        if path.loops()
            && matches!(engine.cue_in(ws, *target).map(|c| &c.kind), Some(CueKind::Video { .. } | CueKind::Text { .. })))
}

/// One value of a picture a Fade moves: from `from` to `to`, about `turn` (a `Rotation`) or
/// along `path`.
pub(super) struct Move {
    pub(super) param: PictureParam,
    pub(super) from: f64,
    pub(super) to: f64,
    pub(super) turn: Option<Turn>,
    pub(super) path: Option<PathRamp>,
}

/// What a Fade does to a Video target `run` whose own geometry is `own`, starting on
/// `start` (VID-05): each ticked value (absolute, to it; relative, by it) from where the
/// picture is then, its turn, and in Path mode the path's two values along the path (a pass
/// of `pass` samples), which those two values then follow instead of their curve.
pub(super) fn picture_moves(
    run: &super::run::Run,
    own: &VideoGeometry,
    picture: &FadeGeometry,
    path: &FadePath,
    relative: bool,
    (start, pass): (SampleTime, SampleTime),
) -> Vec<Move> {
    let now = |p: PictureParam| {
        (run.levels.get(&LevelParam::Picture(p))).map_or(p.of(own), |l| f64::from(l.value(start)))
    };
    // Where it is turned now: a turn under way, else its own.
    let turned = (run.levels.get(&LevelParam::Picture(PictureParam::Rotation)))
        .and_then(|l| l.orientation(start))
        .unwrap_or(own.orientation);
    let on_path =
        |p: PictureParam| path.on && (path.x.param() == Some(p) || path.y.param() == Some(p));
    let mut moves = Vec::new();
    for (p, value) in picture.targets() {
        if on_path(p) {
            continue;
        }
        let from = now(p);
        // Relative: opacity and scale are multiplied, position moved by it (QLab 5 manual p.
        // 246); within the value's range either way.
        let to = if relative {
            let Some(to) = p.relative(from, value) else {
                continue;
            };
            to
        } else {
            p.clamp(value)
        };
        moves.push(Move {
            param: p,
            from,
            to,
            turn: None,
            path: None,
        });
    }
    if !on_path(PictureParam::Rotation)
        && let Some(wanted) = picture.turn_target(relative)
    {
        // About one axis: the shortest way to a 3D orientation or the typed degrees about one.
        let (turn, degrees) = wanted.turn(turned);
        moves.push(Move {
            param: PictureParam::Rotation,
            from: 0.0,
            to: PictureParam::Rotation.clamp(degrees),
            turn: Some(turn),
            path: None,
        });
    }
    if path.on && path.followable() {
        moves.extend(path_moves(path, relative, pass, now, turned));
    }
    moves
}

/// A Path-mode Fade's two values (Q873): the path's points as values (relative: each added to,
/// or a scale multiplied by, the value at the start; a turn about its axis from upright when
/// absolute, from the picture's own turn when relative), each followed along the path at an
/// even speed from where it is, coming onto it by `merge`. An axis moving nothing, or the same
/// value as the other axis (two turns among them), is left out: the path's x wins.
fn path_moves(
    path: &FadePath,
    relative: bool,
    pass: SampleTime,
    now: impl Fn(PictureParam) -> f64,
    turned: Orientation,
) -> Vec<Move> {
    let start = |axis: PathAxis| -> Option<(PictureParam, f64, Option<Turn>)> {
        let p = axis.param()?;
        Some(match axis.turn_axis() {
            Some(about) if relative => (
                p,
                0.0,
                Some(Turn {
                    base: turned,
                    axis: about.vector(),
                }),
            ),
            Some(about) => {
                // From its turn about that axis, if that is all it is turned.
                let (axis, degrees) = turned.axis_angle();
                let along = about.vector();
                let dot = axis[0] * along[0] + axis[1] * along[1] + axis[2] * along[2];
                let from = if dot > 0.999 {
                    degrees
                } else if dot < -0.999 {
                    -degrees
                } else {
                    0.0
                };
                (
                    p,
                    from,
                    Some(Turn {
                        base: Orientation::UPRIGHT,
                        axis: along,
                    }),
                )
            }
            None => (p, now(p), None),
        })
    };
    let (sx, sy) = (start(path.x), start(path.y));
    let value = |s: &Option<(PictureParam, f64, Option<Turn>)>, v: f64| match s {
        Some((PictureParam::ScaleX | PictureParam::ScaleY, from, _)) if relative => from * v,
        Some((PictureParam::TranslationX | PictureParam::TranslationY, from, _)) if relative => {
            from + v
        }
        _ => v,
    };
    let points: Vec<[f64; 2]> = (path.points.iter())
        .map(|q| [value(&sx, q.x), value(&sy, q.y)])
        .collect();
    let Some(&[lx, ly]) = points.last() else {
        return Vec::new();
    };
    let ramp = PathRamp::new(
        points,
        path.smooth,
        path.looped,
        0,
        pass.max(1),
        0.0,
        path.merge,
    );
    let mut moves = Vec::new();
    let same = matches!((&sx, &sy), (Some((a, ..)), Some((b, ..))) if a == b);
    for (axis, s, to) in [(0, sx, lx), (1, sy, ly)] {
        let Some((param, from, turn)) = s else {
            continue;
        };
        if axis == 1 && same {
            continue;
        }
        moves.push(Move {
            param,
            from,
            to: param.clamp(to),
            turn,
            path: Some(ramp.for_axis(axis)),
        });
    }
    moves
}
