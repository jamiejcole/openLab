// SPDX-License-Identifier: GPL-3.0-or-later

//! Fade and Reset cues aimed at an output patch (CT-10, CT-15, AUD-07; QLab 5 manual pp.
//! 119-121, 198-200, 681): a Fade moves the patch's live levels (its master, cue-output levels,
//! crosspoints and device-output levels) over its duration, and every cue playing through the
//! patch is heard at them; a Reset, or Reset All, puts the saved levels back at once. The live
//! levels are runtime state: the model's patch is never changed, so nothing is unsaved and a
//! reopened show plays at its saved levels.
//!
//! A level a Fade moved stays where it ended until a Reset, an edit of that level in the
//! patch editor (which, as an edit of a cue's level does, takes it over), or the patch going
//! away. Pause, resume, stop, a re-timed duration and the volume limits work as for a Fade of a
//! cue's levels, with the patch's last committed command in place of a voice's.

use std::collections::BTreeMap;

use crate::cue::{CueKind, FadeMode, LevelLimits, MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS};
use crate::fade_curve::RampCurve;
use crate::model::{CueId, OutputPatch, PatchId, Workspace};

use super::level::{self, Level, db_to_gain};
use super::time::SampleTime;
use super::types::{Action, EngineWarning};
use super::{Ctx, CueEngine};

/// One level of an output patch, as its routing matrix holds it (indices 0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PatchParam {
    Master,
    /// A cue output's level.
    Output(u32),
    /// The crosspoint from cue output `output` to device output `device_output`.
    Crosspoint {
        output: u32,
        device_output: u32,
    },
    /// A device output's level.
    DeviceOutput(u32),
}

/// A patch's live levels: those a Fade set or moves, each with the saved level it had when the
/// Fade took it (an edit of the saved level takes it back), and the latest sample a command for
/// the patch was dated (a later one never goes back before it).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PatchLive {
    levels: BTreeMap<PatchParam, (Level, f32)>,
    committed: SampleTime,
}

/// One level a Fade cue ramps on its patch target: as [`super::run::FadeRamp`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PatchFadeRamp {
    param: PatchParam,
    gain: f32,
    from: f32,
    lead: SampleTime,
    frames: SampleTime,
}

/// A Fade cue's part of its run while aimed at a patch.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PatchFadeRun {
    patch: PatchId,
    ramps: Vec<PatchFadeRamp>,
}

impl PatchFadeRun {
    /// Its levels' ends within narrowed volume limits (`follow_limits`).
    pub(super) fn limit(&mut self, limits: LevelLimits) {
        for r in &mut self.ramps {
            r.gain = level::limit_gain(limits, r.gain);
        }
    }
}

/// The gain the saved `patch` gives `param`, linear; `channels` are the device outputs this
/// machine maps its cue outputs to (`None`: not known), for a crosspoint the patch does not list
/// (0 dB on the mapped pair, else silent). `None` for a level the patch does not have.
pub fn saved_patch_gain(
    patch: &OutputPatch,
    channels: Option<&[u32]>,
    param: PatchParam,
) -> Option<f32> {
    let output = |o: u32| patch.outputs.get(usize::try_from(o).ok()?);
    Some(match param {
        PatchParam::Master => db_to_gain(patch.master_db),
        PatchParam::Output(o) => db_to_gain(output(o)?.level_db),
        PatchParam::Crosspoint {
            output: o,
            device_output: d,
        } => {
            output(o)?;
            if d >= MAX_DEVICE_OUTPUTS {
                return None;
            }
            match patch.crosspoint(o, d) {
                Some(db) => db_to_gain(db),
                None => {
                    let mapped = channels
                        .and_then(|c| c.get(usize::try_from(o).ok()?))
                        .is_some_and(|&ch| ch == d);
                    if mapped { 1.0 } else { 0.0 }
                }
            }
        }
        PatchParam::DeviceOutput(d) => {
            if d >= MAX_DEVICE_OUTPUTS {
                return None;
            }
            db_to_gain(patch.device_output(d).level_db)
        }
    })
}

/// What a Fade's `patch_levels` move `patch`'s levels to: absolute levels within `limits`, or (no
/// limits) changes in dB as gains to multiply by. Levels the patch does not have are left out.
fn wanted(
    levels: &crate::cue::PatchFadeLevels,
    patch: &OutputPatch,
    limits: Option<LevelLimits>,
) -> Vec<(PatchParam, f32)> {
    let gain = |db: f64| db_to_gain(limits.map_or(db, |l| l.apply(db)));
    let outputs = patch.outputs.len().min(MAX_CUE_OUTPUTS as usize);
    let mut out = Vec::new();
    if let Some(db) = levels.master_db {
        out.push((PatchParam::Master, gain(db)));
    }
    for (o, db) in levels.output_db.iter().enumerate().take(outputs) {
        if let (Some(db), Ok(o)) = (db, u32::try_from(o)) {
            out.push((PatchParam::Output(o), gain(*db)));
        }
    }
    for c in &levels.crosspoints {
        if usize::try_from(c.output).is_ok_and(|o| o < outputs)
            && c.device_output < MAX_DEVICE_OUTPUTS
        {
            out.push((
                PatchParam::Crosspoint {
                    output: c.output,
                    device_output: c.device_output,
                },
                gain(c.db),
            ));
        }
    }
    for (d, db) in levels
        .device_output_db
        .iter()
        .enumerate()
        .take(MAX_DEVICE_OUTPUTS as usize)
    {
        if let (Some(db), Ok(d)) = (db, u32::try_from(d)) {
            out.push((PatchParam::DeviceOutput(d), gain(*db)));
        }
    }
    out
}

impl CueEngine {
    /// The action of Fade cue `cue` (run `seq`) aimed at a patch starts on `at`, ending on `end`
    /// (`offset` samples into the action for a load to time): each level it sets ramps from
    /// where the patch has it now to the Fade's level, with the Fade's curve.
    pub(super) fn patch_fade_begin(
        &mut self,
        cue: CueId,
        (seq, at, end, offset): (u64, SampleTime, SampleTime, SampleTime),
        cx: &mut Ctx,
    ) -> Option<PatchFadeRun> {
        let ws = cx.ws;
        let Some(CueKind::Fade {
            curve,
            patch_levels,
            mode,
            ..
        }) = self.cue_in(ws, cue).map(|c| &c.kind)
        else {
            return None;
        };
        // Static problems keep such a Fade from its action; this acts only when they are out of
        // date (an unsignalled edit).
        let Some(id) = self.cue_in(ws, cue).and_then(|c| c.kind.target_patch()) else {
            cx.warn(EngineWarning::NoTarget { cue });
            return None;
        };
        let Some(patch) = ws.patches.iter().find(|p| p.id == id) else {
            cx.warn(EngineWarning::NoTarget { cue });
            return None;
        };
        let relative = *mode == FadeMode::Relative;
        let limits = ws.settings.limits();
        let curve = RampCurve::of_fade(curve, curve.audio_domain, limits.min_db);
        let channels = self.mapped_channels(id).map(<[u32]>::to_vec);
        let live = self.patch_live.entry(id).or_default();
        let start = at.max(cx.now).max(live.committed);
        live.committed = start;
        let frames = end.saturating_sub(start);
        let mut run = PatchFadeRun {
            patch: id,
            ramps: Vec::new(),
        };
        for (param, gain) in wanted(patch_levels, patch, (!relative).then_some(limits)) {
            let saved = saved_patch_gain(patch, channels.as_deref(), param).unwrap_or(0.0);
            let from = live
                .levels
                .get(&param)
                .map_or(saved, |(l, _)| l.value(start));
            let gain = if relative {
                // A silent level stays silent, as a relative Fade of a cue's does.
                if from == 0.0 {
                    continue;
                }
                level::limit_gain(limits, from * gain)
            } else {
                gain
            };
            // A patch has no voice start: a 0-frame ramp is always de-zippered.
            let (heard_frames, heard_curve) =
                level::heard(start, frames, &curve, 0, self.config.sample_rate().get());
            let level = Level {
                owner: Some((cue, seq)),
                cause: None,
                from,
                to: gain,
                start,
                frames: heard_frames,
                curve: heard_curve,
                turn: None,
                path: None,
            };
            live.levels.insert(param, (level, saved));
            cx.out.push(Action::PatchRamp {
                patch: id,
                at: start,
                param,
                gain: Some(gain),
                frames,
                curve: curve.clone(),
            });
            run.ramps.push(PatchFadeRamp {
                param,
                gain,
                from,
                lead: start.saturating_sub(at).saturating_add(offset),
                frames,
            });
        }
        Some(run)
    }

    /// The Fade completed: the levels it moved stay where they are, no longer its own.
    pub(super) fn patch_fade_release(&mut self, cue: CueId, seq: u64, run: &PatchFadeRun) {
        let Some(live) = self.patch_live.get_mut(&run.patch) else {
            return;
        };
        for r in &run.ramps {
            if let Some((level, _)) = live.levels.get_mut(&r.param)
                && level.owner == Some((cue, seq))
            {
                level.owner = None;
            }
        }
    }

    /// Holds the Fade's levels where they are on `at` (a pause, a stop, a re-timed end). A
    /// pause (`keep`) keeps them the Fade's, for its resume.
    pub(super) fn patch_fade_hold(
        &mut self,
        (cue, seq): (CueId, u64),
        run: &PatchFadeRun,
        at: SampleTime,
        keep: bool,
        cx: &mut Ctx,
    ) {
        let Some(live) = self.patch_live.get_mut(&run.patch) else {
            return;
        };
        for r in &run.ramps {
            let Some((level, _)) = live.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some((cue, seq)) {
                continue;
            }
            let when = at.max(level.start).max(live.committed);
            if when >= level.end() {
                level.owner = None;
                continue;
            }
            live.committed = when;
            let gain = level.value(when);
            *level = Level::held(gain, when, keep.then_some((cue, seq)));
            cx.out.push(Action::PatchRamp {
                patch: run.patch,
                at: when,
                param: r.param,
                gain: Some(gain),
                frames: 0,
                curve: RampCurve::LINEAR,
            });
        }
    }

    /// The Fade is moved to `to` samples into its action: the levels it still moves are at once
    /// what its curve has `glide` samples on, when they are there, held for
    /// [`Self::patch_fade_resume`], or if they do not go on (`on`) what it has at `to`.
    pub(super) fn patch_fade_move(
        &mut self,
        owner: (CueId, u64),
        run: &PatchFadeRun,
        to: SampleTime,
        (curve, glide, on): (&RampCurve, SampleTime, bool),
        cx: &mut Ctx,
    ) {
        let limits = cx.ws.settings.limits();
        let Some(live) = self.patch_live.get_mut(&run.patch) else {
            return;
        };
        let when = cx.now.max(live.committed);
        for r in run.ramps.iter().filter(|r| r.frames > 0) {
            let Some((level, _)) = live.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some(owner) {
                continue;
            }
            live.committed = when;
            let ahead = if on { glide } else { 0 };
            let into = to.saturating_add(ahead).saturating_sub(r.lead);
            let gain = level::limit_gain(limits, curve.gain(r.from, r.gain, into, r.frames));
            *level = Level::held(gain, when.saturating_add(glide), Some(owner));
            cx.out.push(Action::PatchRamp {
                patch: run.patch,
                at: when,
                param: r.param,
                gain: Some(gain),
                frames: glide,
                curve: RampCurve::LINEAR,
            });
        }
    }

    /// A paused Fade on a patch resumes on `at`: its held levels carry on to where its plan
    /// ends (`length`: its action's length; `retimed`: a duration edit made it differ from the
    /// plan), with the action ending on `end` (`action_start`, `offset` as `resume_fade`'s).
    pub(super) fn patch_fade_resume(
        &mut self,
        (cue, seq): (CueId, u64),
        run: &PatchFadeRun,
        (at, action_start, end, offset): (SampleTime, SampleTime, SampleTime, SampleTime),
        (retimed, curve): (bool, &RampCurve),
        cx: &mut Ctx,
    ) {
        let rate = self.config.sample_rate().get();
        let limits = cx.ws.settings.limits();
        let now = cx.now;
        let length = end.saturating_sub(action_start).saturating_add(offset);
        let Some(live) = self.patch_live.get_mut(&run.patch) else {
            return;
        };
        for r in &run.ramps {
            let Some((level, _)) = live.levels.get_mut(&r.param) else {
                continue;
            };
            if level.owner != Some((cue, seq)) {
                continue;
            }
            let start = at.max(now).max(level.start).max(live.committed);
            live.committed = start;
            let planned =
                action_start.saturating_add(r.lead.saturating_add(r.frames).saturating_sub(offset));
            let frames = end.min(planned).saturating_sub(start);
            let gain = if retimed && r.frames > 0 {
                level::limit_gain(
                    limits,
                    curve.gain(r.from, r.gain, length.saturating_sub(r.lead), r.frames),
                )
            } else {
                r.gain
            };
            let from = level.value(start);
            let (heard_frames, heard_curve) = level::heard(start, frames, curve, 0, rate);
            *level = Level {
                owner: Some((cue, seq)),
                cause: None,
                from,
                to: gain,
                start,
                frames: heard_frames,
                curve: heard_curve,
                turn: None,
                path: None,
            };
            cx.out.push(Action::PatchRamp {
                patch: run.patch,
                at: start,
                param: r.param,
                gain: Some(gain),
                frames,
                curve: curve.clone(),
            });
        }
    }

    /// A Reset aimed at `patch`, on `at`: every level a Fade set or moves on it is the saved
    /// one again at once (QLab 5 manual p. 681); a Fade still running on it no longer moves it.
    /// Nothing that plays through the patch stops.
    pub(super) fn reset_patch(&mut self, patch: PatchId, at: SampleTime, cx: &mut Ctx) {
        let Some(live) = self.patch_live.remove(&patch) else {
            return;
        };
        let at = at.max(cx.now).max(live.committed);
        for param in live.levels.keys() {
            cx.out.push(Action::PatchRamp {
                patch,
                at,
                param: *param,
                gain: None,
                frames: 0,
                curve: RampCurve::LINEAR,
            });
        }
    }

    /// Reset All: every patch's saved levels again.
    pub(super) fn reset_patches(&mut self, cx: &mut Ctx) {
        let patches: Vec<PatchId> = self.patch_live.keys().copied().collect();
        for patch in patches {
            self.reset_patch(patch, cx.now, cx);
        }
    }

    /// After a model change: a patch that went away has no live levels (nothing plays through
    /// it), and a level whose saved value was edited (the patch editor, an undo) is the saved
    /// one again: the operator took it over, as an edit of a playing cue's level does. A Fade
    /// moving it lets go of it.
    pub(super) fn follow_patch_edits(&mut self, cx: &mut Ctx) {
        if self.patch_live.is_empty() {
            return;
        }
        let ws: &Workspace = cx.ws;
        let now = cx.now;
        let ids: Vec<PatchId> = self.patch_live.keys().copied().collect();
        for id in ids {
            let Some(patch) = ws.patches.iter().find(|p| p.id == id) else {
                self.reset_patch(id, now, cx);
                continue;
            };
            let channels = self.mapped_channels(id).map(<[u32]>::to_vec);
            let Some(live) = self.patch_live.get_mut(&id) else {
                continue;
            };
            let at = now.max(live.committed);
            live.levels.retain(|param, (_, saved)| {
                let still = saved_patch_gain(patch, channels.as_deref(), *param);
                if still.is_some_and(|g| g.to_bits() == saved.to_bits()) {
                    return true;
                }
                cx.out.push(Action::PatchRamp {
                    patch: id,
                    at,
                    param: *param,
                    gain: None,
                    frames: 0,
                    curve: RampCurve::LINEAR,
                });
                false
            });
            if live.levels.is_empty() {
                self.patch_live.remove(&id);
            }
        }
    }

    /// The clock went back: dates on the old clock hold nothing back.
    pub(super) fn patch_clock_went_back(&mut self, now: SampleTime) {
        for live in self.patch_live.values_mut() {
            live.committed = live.committed.min(now);
            for (level, _) in live.levels.values_mut() {
                level.start = level.start.min(now);
            }
        }
    }

    /// Every level of `patch` a Fade cue set or is moving, as of sample `at`: its gain then and
    /// the gain it is going to (the same while it does not move). Empty: the patch is at its
    /// saved levels.
    pub fn patch_levels(&self, patch: PatchId, at: SampleTime) -> Vec<(PatchParam, f32, f32)> {
        self.patch_live.get(&patch).map_or_else(Vec::new, |live| {
            live.levels
                .iter()
                .map(|(param, (l, _))| {
                    let to = if at < l.end() { l.to } else { l.value(at) };
                    (*param, l.value(at), to)
                })
                .collect()
        })
    }

    /// The patches a Fade cue has changed a level of.
    pub fn live_patches(&self) -> impl Iterator<Item = PatchId> + '_ {
        self.patch_live.keys().copied()
    }
}
