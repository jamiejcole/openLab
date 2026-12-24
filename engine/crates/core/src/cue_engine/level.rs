// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio levels as the mixer applies them: linear gains, fade curves and ramps. The formulas are
//! the mixer's (`openlab-audio::gain`), duplicated here because
//! core does not depend on the audio crate; a test compares the two sample by sample.

use std::collections::{BTreeMap, BTreeSet};

use crate::cue::{
    CueKind, CueLevels, FadeCurve, FadeLevels, LevelLimits, MAX_CHANNELS, MAX_CUE_OUTPUTS,
    SILENCE_DB,
};
use crate::effects::{EffectKind, Medium};
use crate::fade_curve::RampCurve;
use crate::fade_path::PathRamp;
use crate::model::{CueId, EffectId, Workspace};
use crate::video_geometry::{Orientation, PictureParam, Turn};

use super::types::Action;

use super::time::SampleTime;

/// One gain of an audio cue's voice, as the mixer's `GainTarget` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LevelParam {
    /// The cue's master level.
    Master,
    /// Cue output `n` (0-based).
    Output(u32),
    /// The crosspoint from file channel `input` to cue output `output`.
    Crosspoint { input: u32, output: u32 },
    /// File channel `n`'s level into the routing matrix (0-based). Only a Fade cue aimed at the
    /// cue itself moves it, never one aimed at a Group around it.
    Input(u32),
    /// The cue's trim, after its levels and fades. No Fade cue moves it.
    Trim,
    /// Cue output `n`'s trim, after its level and fades. No Fade cue moves it.
    OutputTrim(u32),
    /// A value of a Video cue's picture (VID-05): carried out on the stage host, never by the
    /// mixer. Not a gain: no limits, no de-zipper (0 frames is at once), relative by its own
    /// rule ([`PictureParam::relative`]).
    Picture(PictureParam),
    /// How fast an Audio or Video cue's file plays (AUD-13). Not a gain: a rate, carried out on
    /// the voice's disk stream and the picture's plan.
    Rate,
    /// Parameter `param` of the cue's effect `effect`, by its key in the catalogue. `kind` says
    /// whether it is one of its sound (AUD-16, the mixer's) or of its picture (VID-10, the stage
    /// host's): an id is its own only within its list, and a Video cue has both. Not a gain: its
    /// own unit, a switch 0 or 1; a change of 0 frames is taken up over a sound effect's own
    /// short glide, and by a picture at once.
    Effect {
        effect: EffectId,
        kind: EffectKind,
        param: &'static str,
    },
}

impl LevelParam {
    /// Its picture value, if it is one.
    pub fn picture(self) -> Option<PictureParam> {
        match self {
            Self::Picture(p) => Some(p),
            _ => None,
        }
    }

    /// Whether it is a gain of the mixer's: within the volume limits, and never changed in one
    /// step.
    pub(super) fn is_gain(self) -> bool {
        !matches!(self, Self::Picture(_) | Self::Rate | Self::Effect { .. })
    }

    /// Whether it is something of the picture: a value of its geometry or of one of its effects.
    pub(super) fn is_drawn(self) -> bool {
        matches!(self, Self::Picture(_)) || self.effect_of(Medium::Picture)
    }

    /// Whether it is a parameter of an effect of the cue's sound or its picture (`list`).
    pub(super) fn effect_of(self, list: Medium) -> bool {
        matches!(self, Self::Effect { kind, .. } if kind.medium() == list)
    }

    /// What a voice plays it at when its levels do not list it: an input level or a trim at
    /// 0 dB (unity), any other gain silent.
    fn unlisted(self) -> Played {
        match self {
            Self::Input(_) | Self::Trim | Self::OutputTrim(_) => (1.0, false),
            _ => SILENT,
        }
    }
}

/// `action` (a `Ramp`) as the binary is to carry it out: a picture value with a turn or a path
/// (`level`'s) goes as a `Picture` from `from`; anything else is left as it is.
pub(super) fn with_shape(action: Action, level: &Level, from: f32) -> Action {
    match action {
        Action::Ramp {
            cue,
            run,
            at,
            param: LevelParam::Picture(param),
            gain,
            frames,
            curve,
        } if level.turn.is_some() || level.path.is_some() => Action::Picture {
            cue,
            run,
            at,
            param,
            from,
            to: gain,
            frames,
            curve,
            turn: level.turn,
            path: level.path.clone(),
        },
        action => action,
    }
}

/// How long the mixer takes over a gain change that has no fade of its own (5 ms, at least one
/// frame): `Ramp` with 0 frames moves linearly over this many samples, except on the voice's own
/// start sample, where nothing has been heard yet.
pub(super) fn dezip_frames(sample_rate: u32) -> SampleTime {
    let frames = (f64::from(sample_rate) * 0.005).round();
    if frames.is_nan() || frames < 1.0 {
        1
    } else {
        frames as SampleTime
    }
}

/// The ramp a gain change is heard as: what the mixer makes of `Ramp { at, frames, curve }` on a
/// voice that started on `voice_start`. A change with a fade of its own is that fade; one with
/// none is the de-zipper (or immediate, on the voice's start sample).
pub(super) fn heard(
    at: SampleTime,
    frames: SampleTime,
    curve: &RampCurve,
    voice_start: SampleTime,
    sample_rate: u32,
) -> (SampleTime, RampCurve) {
    if frames == 0 && at > voice_start {
        (dezip_frames(sample_rate), RampCurve::LINEAR)
    } else {
        (frames, curve.clone())
    }
}

/// How long an edit of a playing cue's levels (the operator riding a fader, a mute) takes to
/// be heard: a linear ramp of 10 ms, at least one frame. Twice the mixer's 5 ms de-zipper,
/// because an edit can be a full-scale step (a mute, a typed level) that a 5 ms ramp still
/// makes tick; still short enough to feel immediate.
pub(super) fn edit_frames(sample_rate: u32) -> SampleTime {
    let frames = (f64::from(sample_rate) * EDIT_RAMP_SECONDS).round();
    if frames.is_nan() || frames < 1.0 {
        1
    } else {
        frames as SampleTime
    }
}

/// See [`edit_frames`].
pub const EDIT_RAMP_SECONDS: f64 = 0.010;

/// One gain an edit of an audio cue's levels changes on its voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LevelEdit {
    pub param: LevelParam,
    /// What the voice plays it at under the new levels (linear gain, muted).
    pub to: Played,
}

/// What a voice plays one parameter at: its gain and whether it is muted (a mute is gain 0).
pub(super) type Played = (f32, bool);

/// A parameter a voice was given nothing for: silent, not muted.
const SILENT: Played = (0.0, false);

/// What a voice is given under `levels`, as the binary starts one: the master, each listed
/// output (below [`MAX_CUE_OUTPUTS`]) and each listed crosspoint (input below [`MAX_CHANNELS`],
/// output below [`MAX_CUE_OUTPUTS`]; the first listed wins, as for [`model_gain`], and the model
/// has no duplicates once validated). Any other parameter is silent. Bounded by the levels' size
/// (at most 1 + 128 + 64 × 128 entries).
pub(super) fn played(levels: &CueLevels) -> BTreeMap<LevelParam, Played> {
    let gain = |db: f64, mute: bool| {
        if mute {
            (0.0, true)
        } else {
            (db_to_gain(db), false)
        }
    };
    let mut out = BTreeMap::new();
    out.insert(LevelParam::Master, gain(levels.master_db, false));
    for (o, output) in levels.outputs.iter().enumerate() {
        if let Ok(o) = u32::try_from(o)
            && o < MAX_CUE_OUTPUTS
        {
            out.insert(LevelParam::Output(o), gain(output.db, output.mute));
        }
    }
    for c in &levels.crosspoints {
        if c.input < MAX_CHANNELS && c.output < MAX_CUE_OUTPUTS {
            let param = LevelParam::Crosspoint {
                input: c.input,
                output: c.output,
            };
            out.entry(param).or_insert(gain(c.db, c.mute));
        }
    }
    for (i, db) in levels.input_db.iter().enumerate() {
        if let Ok(i) = u32::try_from(i)
            && i < MAX_CHANNELS
        {
            out.insert(LevelParam::Input(i), gain(*db, false));
        }
    }
    out.insert(LevelParam::Trim, gain(levels.trim_db, false));
    for (o, db) in levels.output_trim_db.iter().enumerate() {
        if let Ok(o) = u32::try_from(o)
            && o < MAX_CUE_OUTPUTS
        {
            out.insert(LevelParam::OutputTrim(o), gain(*db, false));
        }
    }
    out
}

/// Every parameter whose gain or mute under `now` (from [`played`]) differs from what the
/// voice was `given`, in parameter order. Ganging alone changes nothing.
pub(super) fn level_edits(
    given: &BTreeMap<LevelParam, Played>,
    now: &BTreeMap<LevelParam, Played>,
) -> Vec<LevelEdit> {
    let params: BTreeSet<LevelParam> = given.keys().chain(now.keys()).copied().collect();
    params
        .into_iter()
        .filter_map(|param| {
            let was = given.get(&param).copied().unwrap_or(param.unlisted());
            let is = now.get(&param).copied().unwrap_or(param.unlisted());
            (was != is).then_some(LevelEdit { param, to: is })
        })
        .collect()
}

/// `gain` (linear) within `limits`: above the maximum is the maximum, at or below the minimum is
/// silence (the same rule as [`LevelLimits::apply`], for a gain worked out from others).
pub(super) fn limit_gain(limits: LevelLimits, gain: f32) -> f32 {
    let max = db_to_gain(limits.max_db);
    if gain > max {
        max
    } else if gain <= db_to_gain(limits.min_db) {
        0.0
    } else {
        gain
    }
}

/// dB to linear amplitude, exactly as the mixer converts it: at or below [`SILENCE_DB`] (and
/// NaN) is exactly 0.0.
pub fn db_to_gain(db: f64) -> f32 {
    if db.is_nan() || db <= SILENCE_DB {
        0.0
    } else {
        10f64.powf(db / 20.0) as f32
    }
}

/// `ln 1000`: the exponential curve spans 60 dB.
const EXP_K: f64 = 6.907_755_278_982_137;

fn exp_shape(t: f64) -> f64 {
    // The top end is exact whatever the platform's `exp_m1` does: the quotient is 1 only if both
    // calls round alike, and Miri (like a hostile libm) is allowed to differ between calls.
    if t >= 1.0 {
        return 1.0;
    }
    (EXP_K * t).exp_m1() / EXP_K.exp_m1()
}

/// The rising shape `f(t)` of a curve, `t` clamped to `[0, 1]` (NaN counts as 0).
pub fn curve_shape(curve: FadeCurve, t: f64) -> f64 {
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    // Both ends are exact whatever `sin`/`cos` round to (Miri, like a hostile libm, may land
    // one ulp short of 1 at t = 1). The audio crate's `Curve::shape` has the same guard.
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let v = match curve {
        FadeCurve::Linear => t,
        FadeCurve::EqualPower => (t * std::f64::consts::FRAC_PI_2).sin(),
        FadeCurve::SCurve => (1.0 - (t * std::f64::consts::PI).cos()) * 0.5,
        FadeCurve::Logarithmic => 1.0 - exp_shape(1.0 - t),
        FadeCurve::Exponential => exp_shape(t),
    };
    v.clamp(0.0, 1.0)
}

/// Gain at step `pos` of a ramp from `from` to `to` over `len` steps: step 0 is exactly `from`,
/// step `len` and beyond exactly `to`; a falling ramp traces the rising one backwards.
pub fn ramp_gain(from: f32, to: f32, pos: u64, len: u64, curve: FadeCurve) -> f32 {
    if pos == 0 {
        return from;
    }
    if pos >= len {
        return to;
    }
    ramp_value(f64::from(from), f64::from(to), pos, len, curve) as f32
}

/// [`ramp_gain`] for any value, in f64 (a picture's geometry: VID-05): the same steps and
/// curve, so a picture's fade moves as a level's does.
pub fn ramp_value(from: f64, to: f64, pos: u64, len: u64, curve: FadeCurve) -> f64 {
    if pos == 0 {
        return from;
    }
    if pos >= len {
        return to;
    }
    let t = pos as f64 / len as f64;
    let s = if to >= from {
        curve_shape(curve, t)
    } else {
        1.0 - curve_shape(curve, 1.0 - t)
    };
    from + (to - from) * s
}

/// A gain a Fade cue has set or is moving, as [`CueEngine::fade_ramps`](super::CueEngine::fade_ramps)
/// reports it on a sample: what a voice restarted there needs.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelRamp {
    pub param: LevelParam,
    /// The gain (linear) on that sample.
    pub value: f32,
    /// Where the ramp is going; equal to `value` once it has ended.
    pub to: f32,
    /// The sample the ramp ends on; at or before the sample asked about when it is not moving.
    pub end: SampleTime,
    pub curve: RampCurve,
    /// A picture's turn angle's turn (`Picture(Rotation)` only).
    pub turn: Option<Turn>,
    /// The path a picture value follows.
    pub path: Option<PathRamp>,
}

/// A gain a Fade cue has set or is moving: a ramp from `from` on sample `start` to `to` on
/// `start + frames`, then `to`. A picture's turn (`Picture(Rotation)`) holds the turn its
/// angle turns.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Level {
    /// The Fade cue and run (`seq`) moving it, while that fade may still move it.
    pub owner: Option<(CueId, u64)>,
    /// The Fade cue and run whose change this value is, kept after the fade lets go of it and
    /// lost to anything else that changes it (an edit, another Fade): what Revert Fade Action
    /// may put back (`revert.rs`).
    pub cause: Option<(CueId, u64)>,
    pub from: f32,
    pub to: f32,
    pub start: SampleTime,
    pub frames: SampleTime,
    pub curve: RampCurve,
    pub turn: Option<Turn>,
    /// A Fade's path the value follows while it moves (`frames` above 0); held (0 frames), the
    /// share of the way along it was held at, for a resume.
    pub path: Option<PathRamp>,
}

impl Level {
    pub fn held(gain: f32, at: SampleTime, owner: Option<(CueId, u64)>) -> Self {
        Self {
            owner,
            cause: None,
            from: gain,
            to: gain,
            start: at,
            frames: 0,
            curve: RampCurve::LINEAR,
            turn: None,
            path: None,
        }
    }

    /// The picture's orientation on sample `at` while it turns (`None`: not a turn).
    pub fn orientation(&self, at: SampleTime) -> Option<Orientation> {
        self.turn.map(|t| t.at(f64::from(self.value(at))))
    }

    /// The gain on sample `at` (the start value for a sample before the ramp starts).
    pub fn value(&self, at: SampleTime) -> f32 {
        // A change with no ramp (on the voice's start sample, or a hold) is in force from its
        // own sample, where a ramp would still be on its start value.
        if self.frames == 0 && at >= self.start {
            return self.to;
        }
        if let Some(path) = &self.path {
            if at < self.start {
                return self.from;
            }
            return path.value(f64::from(self.from), at - self.start) as f32;
        }
        self.curve.gain(
            self.from,
            self.to,
            at.saturating_sub(self.start),
            self.frames,
        )
    }

    pub fn end(&self) -> SampleTime {
        self.start.saturating_add(self.frames)
    }
}

/// The cue outputs an audio cue has: one per output of its patch (QLab 5 manual p. 204), each its
/// levels do not list being silent, or as many as its levels list where that is more or its patch
/// is gone. At most [`MAX_CUE_OUTPUTS`].
pub(super) fn cue_outputs(ws: &Workspace, kind: &CueKind) -> usize {
    let listed = kind.levels().map_or(0, |l| l.outputs.len());
    let patch = kind
        .sound_patch()
        .and_then(|id| ws.patches.iter().find(|p| p.id == id))
        .map_or(0, |p| p.outputs.len());
    let most = usize::try_from(MAX_CUE_OUTPUTS).unwrap_or(usize::MAX);
    listed.max(patch).min(most)
}

/// The gain the model gives an audio cue's parameter (what its voice starts with), the cue having
/// `outputs` cue outputs ([`cue_outputs`]): an output its levels do not list is silent. A muted
/// output or crosspoint has none: a fade never changes mutes, so it leaves it alone.
pub(super) fn model_gain(levels: &CueLevels, param: LevelParam, outputs: usize) -> Option<f32> {
    match param {
        LevelParam::Master => Some(db_to_gain(levels.master_db)),
        LevelParam::Output(o) => {
            let o = usize::try_from(o).ok()?;
            match levels.outputs.get(o) {
                Some(out) => (!out.mute).then(|| db_to_gain(out.db)),
                None => (o < outputs).then_some(0.0),
            }
        }
        LevelParam::Crosspoint { input, output } => {
            match levels
                .crosspoints
                .iter()
                .find(|c| c.input == input && c.output == output)
            {
                Some(c) if c.mute => None,
                Some(c) => Some(db_to_gain(c.db)),
                // Unlisted crosspoints are silent; a fade can bring them up.
                None => Some(0.0),
            }
        }
        // An input the levels do not list is at 0 dB.
        LevelParam::Input(i) => (i < MAX_CHANNELS).then(|| {
            let db = usize::try_from(i)
                .ok()
                .and_then(|i| levels.input_db.get(i))
                .copied()
                .unwrap_or(0.0);
            db_to_gain(db)
        }),
        // Not a Fade cue's to move.
        LevelParam::Trim | LevelParam::OutputTrim(_) | LevelParam::Rate => None,
        LevelParam::Effect { .. } => None,
        LevelParam::Picture(_) => None,
    }
}

/// What a Fade cue's levels ask of one audio cue with `outputs` cue outputs ([`cue_outputs`]):
/// `(parameter, target gain)` for every set value that names a parameter the cue has and that is
/// not muted. Outputs (and crosspoint outputs) beyond the cue's outputs, and crosspoint inputs of
/// [`MAX_CHANNELS`] or more, are ignored; crosspoint inputs beyond the file's channels are ignored
/// by the mixer. Input levels only when `inputs` (the Fade is aimed at this cue, not a Group).
pub(super) fn fade_targets(
    fade: &FadeLevels,
    target: &CueKind,
    outputs: usize,
    limits: Option<LevelLimits>,
    inputs: bool,
) -> Vec<(LevelParam, f32)> {
    let Some(levels) = target.levels() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut add = |param: LevelParam, db: f64| {
        if model_gain(levels, param, outputs).is_some() {
            // An absolute level ends within the workspace limits whatever the Fade holds; a change
            // in dB (`None`) is limited where it is applied.
            out.push((param, db_to_gain(limits.map_or(db, |l| l.apply(db)))));
        }
    };
    if let Some(db) = fade.master_db {
        add(LevelParam::Master, db);
    }
    for (o, db) in fade.output_db.iter().enumerate().take(outputs) {
        if let (Some(db), Ok(o)) = (db, u32::try_from(o)) {
            add(LevelParam::Output(o), *db);
        }
    }
    for c in &fade.crosspoints {
        if usize::try_from(c.output).is_ok_and(|o| o < outputs) && c.input < MAX_CHANNELS {
            add(
                LevelParam::Crosspoint {
                    input: c.input,
                    output: c.output,
                },
                c.db,
            );
        }
    }
    if inputs {
        for (i, db) in fade.input_db.iter().enumerate() {
            if let (Some(db), Ok(i)) = (db, u32::try_from(i)) {
                add(LevelParam::Input(i), *db);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramps_hit_their_endpoints_exactly() {
        for curve in [
            FadeCurve::Linear,
            FadeCurve::EqualPower,
            FadeCurve::SCurve,
            FadeCurve::Logarithmic,
            FadeCurve::Exponential,
        ] {
            assert_eq!(ramp_gain(1.0, 0.0, 0, 100, curve), 1.0);
            assert_eq!(ramp_gain(1.0, 0.0, 100, 100, curve), 0.0);
            assert_eq!(ramp_gain(0.25, 0.5, 7, 0, curve), 0.5);
            assert_eq!(curve_shape(curve, f64::NAN), 0.0);
            assert_eq!(curve_shape(curve, 0.0), 0.0);
            assert_eq!(curve_shape(curve, 1.0), 1.0);
        }
        assert_eq!(db_to_gain(SILENCE_DB), 0.0);
        assert_eq!(db_to_gain(f64::NAN), 0.0);
        assert_eq!(db_to_gain(0.0), 1.0);
    }

    #[test]
    fn level_edits_list_each_changed_gain_once() {
        use crate::cue::{Crosspoint, CueOutput};
        let out = |db, mute| CueOutput { db, mute };
        let old = CueLevels {
            master_db: 0.0,
            outputs: vec![out(0.0, false), out(-6.0, false)],
            crosspoints: vec![Crosspoint {
                input: 0,
                output: 0,
                db: 0.0,
                mute: false,
            }],
            gangs: vec![],
            input_db: vec![],
            trim_db: 0.0,
            output_trim_db: vec![],
        };
        let edits = |a: &CueLevels, b: &CueLevels| level_edits(&played(a), &played(b));
        assert!(edits(&old, &old).is_empty());
        // An output removed is silent; one added comes up; a muted one at -inf is still a mute.
        let mut new = old.clone();
        new.outputs = vec![out(SILENCE_DB, true)];
        let mut grown = old.clone();
        grown.outputs.push(out(-3.0, false));
        assert_eq!(
            edits(&old, &new),
            vec![
                LevelEdit {
                    param: LevelParam::Output(0),
                    to: (0.0, true)
                },
                LevelEdit {
                    param: LevelParam::Output(1),
                    to: (0.0, false)
                },
            ]
        );
        assert_eq!(
            edits(&old, &grown),
            vec![LevelEdit {
                param: LevelParam::Output(2),
                to: (db_to_gain(-3.0), false)
            }]
        );
        // Crosspoints out of any voice's range are never sent.
        let mut wide = old.clone();
        wide.crosspoints.push(Crosspoint {
            input: MAX_CHANNELS,
            output: 0,
            db: 0.0,
            mute: false,
        });
        assert!(edits(&old, &wide).is_empty());
        assert_eq!(edit_frames(1000), 10);
        assert_eq!(edit_frames(48_000), 480);
        assert_eq!(edit_frames(1), 1);
    }

    /// A trim or an input level a cue no longer lists goes back to 0 dB (unity), never to
    /// silence; a Fade cue has none of them to move.
    #[test]
    fn trims_and_input_levels_edit_to_unity_when_unlisted_and_no_fade_moves_them() {
        let old = CueLevels {
            master_db: 0.0,
            outputs: vec![],
            crosspoints: vec![],
            gangs: vec![],
            input_db: vec![-6.0],
            trim_db: -6.0,
            output_trim_db: vec![0.0, -12.0],
        };
        let mut new = old.clone();
        new.input_db.clear();
        new.output_trim_db.truncate(1);
        new.trim_db = 0.0;
        let edits = level_edits(&played(&old), &played(&new));
        assert_eq!(
            edits,
            vec![
                LevelEdit {
                    param: LevelParam::Input(0),
                    to: (1.0, false)
                },
                LevelEdit {
                    param: LevelParam::Trim,
                    to: (1.0, false)
                },
                LevelEdit {
                    param: LevelParam::OutputTrim(1),
                    to: (1.0, false)
                },
            ]
        );
        for param in [LevelParam::Trim, LevelParam::OutputTrim(1)] {
            assert_eq!(model_gain(&old, param, 2), None, "{param:?}");
        }
        // A Fade moves an input level: from the listed one, else 0 dB; never one past 64.
        assert_eq!(
            model_gain(&old, LevelParam::Input(0), 2),
            Some(db_to_gain(-6.0))
        );
        assert_eq!(model_gain(&old, LevelParam::Input(1), 2), Some(1.0));
        assert_eq!(model_gain(&old, LevelParam::Input(MAX_CHANNELS), 2), None);
    }

    #[test]
    fn a_held_level_keeps_its_value() {
        let level = Level::held(0.5, 10, None);
        assert_eq!(level.value(0), 0.5);
        assert_eq!(level.value(1_000), 0.5);
        assert_eq!(level.end(), 10);
    }
}
