// SPDX-License-Identifier: GPL-3.0-or-later

//! Fade cues (CT-10, audio levels; VID-05, a picture's geometry): a fade of the target's levels
//! over the cue's duration, as `Ramp` actions the mixer carries out: absolute for an audio cue,
//! relative for the audio cues in a group (QLab check F2). A Video target's ticked picture values
//! (opacity, position, scale, rotation) are faded by the same ramps, which the binary sends to
//! the stage host instead of the mixer.

use std::collections::BTreeSet;

use crate::cue::{Cue, CueKind};
use crate::fade_curve::{AudioDomain, RampCurve};
use crate::model::CueId;
use crate::video_geometry::PictureParam;

use super::group;
use super::level::{self, Level, LevelParam, LevelRamp};
use super::run::{FadeRamp, FadeRun, Phase, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, EngineWarning};
use super::{Ctx, CueEngine};

impl CueEngine {
    /// The action of Fade cue `cue` started on `at`: every playing audio cue it targets ramps
    /// from its current levels to the fade's, ending when the fade's action ends. A group
    /// target's audio cues, and an audio target of a Fade in relative mode, move by the fade's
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
            ..
        }) = ws.find_cue(cue).map(|c| &c.kind)
        else {
            return;
        };
        let (seq, end) = match self.slots.get(&cue) {
            Some(Slot::Active(run)) => match run.phase {
                Phase::Action { end: Some(end), .. } => (run.seq, end),
                _ => return,
            },
            _ => return,
        };
        // A cue with target problems never reaches its action (see `broken.rs`), so these only
        // act when the static problems are out of date: a model change the binary did not
        // signal (`model_changed`) inside a cue or group. They are also how the types say "no
        // target". Tested in `tests.rs`.
        let Some(target) = *target else {
            return cx.warn(EngineWarning::NoTarget { cue });
        };
        let Some(target_model) = ws.find_cue(target) else {
            return cx.warn(EngineWarning::TargetMissing { cue, target });
        };
        let relative = matches!(target_model.kind, CueKind::Group { .. })
            || *mode == crate::cue::FadeMode::Relative;
        let limits = ws.settings.limits();
        // Audio levels move in the Fade's audio domain, down to the workspace's minimum; a
        // picture's values follow the same shapes evenly.
        let level_curve = RampCurve::of_fade(curve, curve.audio_domain, limits.min_db);
        let picture_curve = RampCurve::of_fade(curve, AudioDomain::Linear, limits.min_db);
        let candidates: Vec<&Cue> = match &target_model.kind {
            // A Video cue's sound fades as an Audio cue's.
            CueKind::Audio { .. } | CueKind::Video { .. } => vec![target_model],
            // A group fades the cues with sound inside it (any depth) that are playing now.
            CueKind::Group { .. } => group::descendants(target_model)
                .into_iter()
                .filter_map(|id| ws.find_cue(id))
                .filter(|c| c.kind.levels().is_some())
                .collect(),
            _ => return cx.warn(EngineWarning::TargetWrongKind { cue, target }),
        };
        let mut fade = FadeRun {
            ramps: Vec::new(),
            targets: Vec::new(),
            stop_target: stop_target_when_done.then_some(target),
            curve: level_curve.clone(),
            picture_curve: picture_curve.clone(),
            retimed: false,
        };
        let offset = match self.slots.get(&cue) {
            Some(Slot::Active(run)) => run.action_offset,
            _ => 0,
        };
        let now = cx.now;
        let mut seen = BTreeSet::new();
        for c in candidates {
            if !seen.insert(c.id) {
                continue;
            }
            let Some(base) = c.kind.levels() else {
                continue;
            };
            let outputs = level::cue_outputs(ws, &c.kind);
            let wanted =
                level::fade_targets(levels, &c.kind, outputs, (!relative).then_some(limits));
            // A picture's values: only of a Video cue the Fade names itself (a group's Fade moves
            // levels only).
            let pictured: Vec<(PictureParam, f64, f64)> = match &c.kind {
                CueKind::Video { geometry, .. } if c.id == target => picture
                    .targets()
                    .into_iter()
                    .map(|(p, v)| (p, v, p.of(geometry)))
                    .collect(),
                _ => Vec::new(),
            };
            // Its turn, from the picture's own orientation where no Fade has turned it.
            let turning = match &c.kind {
                CueKind::Video { geometry, .. } if c.id == target => picture
                    .turn_target(relative)
                    .map(|t| (t, geometry.orientation)),
                _ => None,
            };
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
                    .or_else(|| level::model_gain(base, param, outputs))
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
                        from,
                        to: gain,
                        start,
                        frames: heard_frames,
                        curve: heard_curve.clone(),
                        turn: None,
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
            for &(p, value, model) in &pictured {
                let param = LevelParam::Picture(p);
                let from = run
                    .levels
                    .get(&param)
                    .map_or(model, |l| f64::from(l.value(start)));
                // Relative: opacity and scale are multiplied, position and rotation moved by it
                // (QLab 5 manual p. 246); within the value's range either way.
                let to = if relative {
                    let Some(to) = p.relative(from, value) else {
                        continue;
                    };
                    to
                } else {
                    p.clamp(value)
                };
                let (from, to) = (from as f32, to as f32);
                moved = true;
                cx.out.push(Action::Ramp {
                    cue: c.id,
                    run: run.run,
                    at: start,
                    param,
                    gain: to,
                    frames,
                    curve: picture_curve.clone(),
                });
                // Drawn as sent: a picture has no de-zipper, 0 frames is at once.
                run.levels.insert(
                    param,
                    Level {
                        owner: Some((cue, seq)),
                        from,
                        to,
                        start,
                        frames,
                        curve: picture_curve.clone(),
                        turn: None,
                    },
                );
                if run.geometry.is_none()
                    && let CueKind::Video { geometry, .. } = &c.kind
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
            if let Some((wanted, own)) = turning {
                let param = LevelParam::Picture(PictureParam::Rotation);
                // From where it is turned now (a turn under way, else its own): about one axis,
                // the shortest way to a 3D orientation or the typed degrees about one axis.
                let now = (run.levels.get(&param))
                    .and_then(|l| l.orientation(start))
                    .unwrap_or(own);
                let (turn, degrees) = wanted.turn(now);
                let degrees = PictureParam::Rotation.clamp(degrees) as f32;
                moved = true;
                cx.out.push(Action::Turn {
                    cue: c.id,
                    run: run.run,
                    at: start,
                    turn,
                    from: 0.0,
                    degrees,
                    frames,
                    curve: picture_curve.clone(),
                });
                run.levels.insert(
                    param,
                    Level {
                        owner: Some((cue, seq)),
                        from: 0.0,
                        to: degrees,
                        start,
                        frames,
                        curve: picture_curve.clone(),
                        turn: Some(turn),
                    },
                );
                if run.geometry.is_none()
                    && let CueKind::Video { geometry, .. } = &c.kind
                {
                    run.geometry = Some(*geometry);
                }
                fade.ramps.push(FadeRamp {
                    cue: c.id,
                    seq: run.seq,
                    param,
                    gain: degrees,
                    from: 0.0,
                    lead: start.saturating_sub(at).saturating_add(offset),
                    frames,
                });
            }
            if frames > 0 && moved {
                run.faders.insert(cue);
            }
            self.report(c.id, before, at, cx);
        }
        if fade.targets.is_empty() {
            cx.warn(EngineWarning::TargetNotRunning { cue, target });
        }
        if let Some(Slot::Active(run)) = self.slots.get_mut(&cue) {
            run.fade = Some(fade);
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
        if let Some(target) = fade.stop_target {
            self.as_of(at, cx, |e, cx| e.stop_tree(target, None, cx));
        }
        if fade.retimed {
            // Shortened while it ran (QLab 5 keeps the rate): a level still on its way stays
            // where its curve has got to now.
            let when = at.max(cx.now);
            return self.hold_fade(cue, seq, &fade, when, false, cx);
        }
        for r in &fade.ramps {
            if let Some(level) = self.level_mut(r.cue, r.seq, r.param)
                && level.owner == Some((cue, seq))
            {
                level.owner = None;
            }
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
            let turn = level.turn;
            *level = Level {
                turn,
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
            cx.out.push(level::with_turn(ramp, turn, gain));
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
        let (
            Some(fade),
            Phase::Action {
                start: action_start,
                end: Some(end),
            },
        ) = (run.fade.clone(), run.phase)
        else {
            return;
        };
        let seq = run.seq;
        let offset = run.action_offset;
        // The action's length (as `begin_action` timed it): a re-timed fade goes to where its
        // planned curve is at its new end, not to the fade's levels.
        let length = end.saturating_sub(action_start).saturating_add(offset);
        let rate = self.config.sample_rate().get();
        let limits = cx.ws.settings.limits();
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
            let picture = r.param.picture().is_some();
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
            let turn = level.turn;
            *level = Level {
                owner: Some((cue, seq)),
                from,
                to: gain,
                start,
                frames: heard_frames,
                curve: heard_curve,
                turn,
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
            cx.out.push(level::with_turn(ramp, turn, from));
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
