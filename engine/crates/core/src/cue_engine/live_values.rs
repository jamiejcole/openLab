// SPDX-License-Identifier: GPL-3.0-or-later

//! Live values: a level, its rate or a value of its picture set on a cue as it plays, kept nowhere but in its
//! run (`Input::SetLive`), as an OSC remote rides a fader without editing the show. It is held as a level no
//! Fade owns, over the edit ramp: a pause and a loop keep it, a later Fade starts from it, an edit of
//! the same saved value takes it over, and the run's end is its end. A rate has no ramp: the binary follows
//! it as it does an edit of the saved one (`Action::SetSpeed`).
//!
//! A cue that is loaded, or in its pre-wait, has no voice to move yet. Its values wait with it, and the
//! voice starts at them on its first sample, so nothing is heard to step. A stream is made for one rate, so
//! the binary makes the cue's again at the one that waits ([`CueEngine::live_rate`]). One at rest keeps
//! nothing.
//!
//! The live fade preview (`preview_fade.rs`) holds its values the same way ([`hold`]).

use std::collections::{BTreeMap, BTreeSet};

use crate::cue::{Cue, CueKind, LevelLimits, MAX_CHANNELS};
use crate::fade_curve::RampCurve;
use crate::model::{CueId, Workspace};
use crate::playback_rate::{MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE};
use crate::video_geometry::{PictureParam, Turn};

use super::level::{self, Level, LevelParam};
use super::run::{Run, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, RunId};
use super::{Ctx, CueEngine};

/// The values that wait for a cue's voice to start, by what they are of.
pub(super) type Waiting = BTreeMap<LevelParam, WaitingValue>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WaitingValue {
    to: f32,
    /// What the model had then: an edit of it takes the value over, as it does while the cue plays.
    saved: f32,
}

/// What the model gives `cue` for `param`, gains linear; `outputs` as for [`level::cue_outputs`]. `None`:
/// it has no such value to set, or a mute is on it, which stays.
fn saved(cue: &CueKind, param: LevelParam, outputs: usize) -> Option<f32> {
    if let LevelParam::Crosspoint { input, output } = param
        && (input >= MAX_CHANNELS || usize::try_from(output).is_ok_and(|o| o >= outputs))
    {
        return None;
    }
    match cue {
        CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. }
            if param.picture().is_some() =>
        {
            param.picture().map(|p| p.of(geometry) as f32)
        }
        kind if param == LevelParam::Rate => kind.playback_rate().map(|r| r as f32),
        kind => level::model_gain(kind.levels()?, param, outputs),
    }
}

/// `value` as a live value of `param`: a level, given in dB, as a gain within the workspace's limits, a rate
/// or one of the picture within its own. `None`: it is none.
fn within(param: LevelParam, value: f64, limits: LevelLimits) -> Option<f32> {
    if !value.is_finite() {
        return None;
    }
    match param {
        // Only a turn a Fade makes: a picture has no angle of its own.
        LevelParam::Picture(PictureParam::Rotation) => None,
        LevelParam::Picture(p) => Some(p.clamp(value) as f32),
        // As for a saved one: none stands still or runs backwards.
        LevelParam::Rate => {
            (value > 0.0).then(|| value.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE) as f32)
        }
        _ => (param.is_gain()).then(|| level::db_to_gain(limits.apply(value))),
    }
}

/// `value` as the decimal number it was set as: 1.1, not the 1.10000002 it widens to. Whoever asks for a live
/// rate gets the same one.
fn decimal(value: f32) -> f64 {
    (value.to_string().parse()).unwrap_or_else(|_| f64::from(value))
}

/// What of a playing cue a [`hold`] needs.
pub(super) struct Playing<'a> {
    pub run: &'a mut Run,
    pub cue: &'a Cue,
    /// [`level::cue_outputs`].
    pub outputs: usize,
    pub at: SampleTime,
    /// Its voice's first sample, on which nothing has been heard yet.
    pub first: SampleTime,
    /// The edit ramp.
    pub frames: SampleTime,
}

/// The run of `slot`, if its voice has started and is not broken, with the sample a command for it now is
/// dated.
pub(super) fn sounding(
    slot: Option<&mut Slot>,
    now: SampleTime,
) -> Option<(&mut Run, SampleTime, SampleTime)> {
    let Some(Slot::Active(run)) = slot else {
        return None;
    };
    let Voice::Started {
        at: started, first, ..
    } = run.voice
    else {
        return None;
    };
    if run.is_broken() {
        return None;
    }
    let at = run.commit(now.max(started));
    Some((run, at, first))
}

/// Moves `param` of a playing cue to `to` (about `turn`, a picture's rotation) and keeps it there as a
/// value no Fade owns. Gives the Fade that had it.
pub(super) fn hold(
    p: &mut Playing<'_>,
    param: LevelParam,
    to: f32,
    turn: Option<Turn>,
    cx: &mut Ctx,
) -> Option<(CueId, u64)> {
    let was = p.run.levels.get(&param);
    let from = match (turn, was) {
        // A turn is counted from where the picture is.
        (Some(_), _) => 0.0,
        (None, Some(held)) => held.value(p.at),
        (None, None) => saved(&p.cue.kind, param, p.outputs).unwrap_or(0.0),
    };
    let owner = was.and_then(|l| l.owner);
    let rate = param == LevelParam::Rate;
    let frames = if rate || p.at <= p.first { 0 } else { p.frames };
    let level = Level {
        owner: None,
        cause: None,
        from,
        to,
        start: p.at,
        frames,
        curve: RampCurve::LINEAR,
        turn,
        path: None,
    };
    let (cue, run, at) = (p.cue.id, p.run.run, p.at);
    let action = if rate {
        Action::SetSpeed {
            cue,
            run,
            at,
            rate: Some(decimal(to)),
            keep_pitch: (p.cue.kind.playback()).is_some_and(|own| own.keep_pitch),
        }
    } else {
        let ramp = Action::Ramp {
            cue,
            run,
            at,
            param,
            gain: to,
            frames,
            curve: RampCurve::LINEAR,
        };
        level::with_shape(ramp, &level, from)
    };
    cx.out.push(action);
    p.run.levels.insert(param, level);
    if param.picture().is_some()
        && p.run.geometry.is_none()
        && let CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. } = &p.cue.kind
    {
        p.run.geometry = Some(*geometry);
    }
    owner
}

impl CueEngine {
    /// Sets live values of `cue`: `values` by what they are of, levels in dB. A Fade moving one of them
    /// ends as for an edit (`complete_fades_now`).
    pub(super) fn set_live(&mut self, cue: CueId, values: &[(LevelParam, f64)], cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(model) = self.cue_in(ws, cue) else {
            return;
        };
        let limits = ws.settings.limits();
        let outputs = level::cue_outputs(ws, &model.kind);
        let values: Vec<(LevelParam, f32, f32)> = (values.iter())
            .filter_map(|&(param, value)| {
                let saved = saved(&model.kind, param, outputs)?;
                Some((param, within(param, value, limits)?, saved))
            })
            .collect();
        if values.is_empty() {
            return;
        }
        if let Some(waiting) = self.slots.get_mut(&cue).and_then(waiting_of) {
            let rated = values.iter().any(|(param, ..)| *param == LevelParam::Rate);
            for (param, to, saved) in values {
                waiting.insert(param, WaitingValue { to, saved });
            }
            if rated {
                self.load_ahead(model, cx);
            }
            return;
        }
        let before = self.state(cue);
        let frames = level::edit_frames(self.config.sample_rate().get());
        let Some((run, at, first)) = sounding(self.slots.get_mut(&cue), cx.now) else {
            return;
        };
        let mut playing = Playing {
            run,
            cue: model,
            outputs,
            at,
            first,
            frames,
        };
        let mut ended = BTreeSet::new();
        for (param, to, _) in values {
            ended.extend(hold(&mut playing, param, to, None, cx));
        }
        self.report(cue, before, at, cx);
        self.complete_fades_now(&ended, cx);
    }

    /// A cue in its pre-wait has no voice before its action starts, and what stands by for the start is at
    /// the saved rate. With a live rate waiting it is loaded, as a load to time leaves it, so that one at
    /// that rate is ready by then.
    fn load_ahead(&mut self, model: &Cue, cx: &mut Ctx) {
        if !self.is_armed(model) || !model.kind.has_media() {
            return;
        }
        let Some(Slot::Active(run)) = self.slots.get_mut(&model.id) else {
            return;
        };
        if run.voice != Voice::None {
            return;
        }
        let (cue, id) = (model.id, run.run);
        cx.out.push(match run.seek {
            Some(position) => Action::LoadVoiceAt {
                cue,
                run: id,
                position,
            },
            None => Action::LoadVoice {
                cue,
                run: id,
                offset: run.action_offset,
            },
        });
        run.voice = Voice::Loaded;
    }

    /// The rate run `run` of `cue` was set to live, while it holds: what a voice made for the run plays at
    /// instead of its cue's rate. `None` once a Fade moves the rate, and for a preview, which has none.
    pub fn live_rate(&self, cue: CueId, run: RunId) -> Option<f64> {
        let rate = &LevelParam::Rate;
        let to = match self.holder(run).slots.get(&cue)? {
            Slot::Loaded(loaded) if loaded.run == run => loaded.live().get(rate)?.to,
            Slot::Active(r) if r.run == run => match r.waiting.get(rate) {
                Some(waits) => waits.to,
                None => (r.levels.get(rate)).filter(|l| l.cause.is_none())?.to,
            },
            _ => return None,
        };
        Some(decimal(to))
    }

    /// The action of `model`'s run has started: its voice does with the values that waited for it, but for
    /// those an edit has taken over.
    pub(super) fn start_live(&mut self, model: &Cue, cx: &mut Ctx) {
        let Some(Slot::Active(run)) = self.slots.get_mut(&model.id) else {
            return;
        };
        let mut waiting = std::mem::take(&mut run.waiting);
        if waiting.is_empty() {
            return;
        }
        // Disarmed or broken, it plays nothing.
        let Voice::Started { at, first, .. } = run.voice else {
            return;
        };
        keep_unedited(&mut waiting, cx.ws, &model.kind);
        let mut playing = Playing {
            run,
            cue: model,
            outputs: level::cue_outputs(cx.ws, &model.kind),
            at,
            first,
            frames: 0,
        };
        for (param, value) in waiting {
            hold(&mut playing, param, value.to, None, cx);
        }
    }

    /// An edit of a value a live one waits to be heard instead of takes it over, though the cue does not
    /// play yet. One look at each cue that has a runtime.
    pub(super) fn follow_waiting_edits(&mut self, cx: &mut Ctx) {
        let ids: Vec<CueId> = (self.slots.iter())
            .filter(|(_, slot)| match slot {
                Slot::Loaded(loaded) => !loaded.live().is_empty(),
                Slot::Active(run) => !run.waiting.is_empty(),
                Slot::Broken(_) | Slot::Lost(_) => false,
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let model = self.cue_in(cx.ws, id);
            let slot = self.slots.get_mut(&id);
            let waiting = slot.and_then(waiting_of);
            if let (Some(model), Some(waiting)) = (model, waiting) {
                keep_unedited(waiting, cx.ws, &model.kind);
            }
        }
    }

    /// The values `cue` has now that are not the model's, set live or by a Fade, as of sample `at`: levels
    /// in linear gain. One that is on its way over the edit ramp counts as there, so that a step counted
    /// from it does not begin midway; one whose Fade was taken over may be on a longer way. What waits for
    /// the cue's start is among them. In the show, or, for a cue that only auditions, in its audition.
    pub fn live_values(&self, cue: CueId, at: SampleTime) -> Vec<(LevelParam, f32)> {
        if self.shows_audition(cue)
            && let Some(side) = self.awake()
        {
            return side.live_values(cue, at);
        }
        let edit = level::edit_frames(self.config.sample_rate().get());
        let waits = |waiting: &Waiting| waiting.iter().map(|(p, v)| (*p, v.to)).collect();
        match self.slots.get(&cue) {
            Some(Slot::Loaded(loaded)) => waits(loaded.live()),
            Some(Slot::Active(run)) if !run.waiting.is_empty() => waits(&run.waiting),
            Some(Slot::Active(run)) => (run.levels.iter())
                .map(|(param, l)| {
                    let set = l.owner.is_none() && l.frames <= edit;
                    let value = if set { l.to } else { l.value(at) };
                    (*param, value)
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Where the live values of a cue that is to start wait; `None`: it is not to.
fn waiting_of(slot: &mut Slot) -> Option<&mut Waiting> {
    match slot {
        Slot::Loaded(loaded) => Some(&mut loaded.aim.get_or_insert_default().live),
        Slot::Active(run) if run.is_before_its_action() && !run.is_broken() => {
            Some(&mut run.waiting)
        }
        _ => None,
    }
}

/// Drops from `waiting` what an edit has taken over. The limits put in force since are no edit, but hold.
fn keep_unedited(waiting: &mut BTreeMap<LevelParam, WaitingValue>, ws: &Workspace, kind: &CueKind) {
    let limits = ws.settings.limits();
    let outputs = level::cue_outputs(ws, kind);
    waiting.retain(|param, value| {
        let limited = |v: f32| {
            if param.is_gain() {
                level::limit_gain(limits, v)
            } else {
                v
            }
        };
        let now = saved(kind, *param, outputs);
        let kept = now == Some(value.saved) || now == Some(limited(value.saved));
        value.saved = now.unwrap_or(value.saved);
        value.to = limited(value.to);
        kept
    });
}
