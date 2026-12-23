// SPDX-License-Identifier: GPL-3.0-or-later

//! Blend modes and effects of pictures on their way to the stage host (VID-10): the values Fade
//! cues move, one path with the geometry's (`Live::ramps`), and what the operator is told when
//! the stage host does not draw them. The picture then plays plain; nothing waits for it.

use openlab_core::protocol::LogLevel;
use openlab_core::stage_link::{EffectsState, ToStage, effect_range};
use openlab_core::{
    CueId, EffectId, EffectKind, LevelParam, Medium, ParamValue, PictureLook, PictureRamp,
};

use super::{DocCx, DocId, Effects, Engine, Live, Place};

/// Whether `param` is a value of the picture: of its geometry, or of one of its effects.
pub(super) fn is_drawn(param: LevelParam) -> bool {
    match param {
        LevelParam::Picture(_) => true,
        LevelParam::Effect { kind, .. } => kind.medium() == Medium::Picture,
        _ => false,
    }
}

/// `value` within what picture value `param` may be; `None`: it is none that moves (a level, a
/// sound's effect, an effect's switch or choice).
pub(super) fn within(param: LevelParam, value: f64) -> Option<f64> {
    match param {
        LevelParam::Picture(p) => Some(p.clamp(value)),
        LevelParam::Effect { kind, param, .. } => {
            let (min, max) = effect_range(kind, param)?;
            Some(value.clamp(min, max))
        }
        _ => None,
    }
}

/// Picture value `param` of `load` as its cue has it; `None`: it has no such value.
pub(super) fn own_value(load: &ToStage, param: LevelParam) -> Option<f64> {
    let ToStage::Load { geometry, look, .. } = load else {
        return None;
    };
    match param {
        LevelParam::Picture(p) => Some(p.of(geometry)),
        param => number(look, param),
    }
}

/// Number `param` of one of `look`'s effects, if it has it.
fn number(look: &PictureLook, param: LevelParam) -> Option<f64> {
    let LevelParam::Effect {
        effect,
        kind,
        param,
    } = param
    else {
        return None;
    };
    let own = (look.picture_effects.get(effect)).filter(|e| e.kind() == Some(kind))?;
    match own.param(param)? {
        ParamValue::Number(v) => Some(v),
        ParamValue::Switch(_) => None,
    }
}

/// Whether both looks have effect number `param`, at one value: an edit from the one to the
/// other leaves it to the Fade that holds it.
pub(super) fn same_value(a: &PictureLook, b: &PictureLook, param: LevelParam) -> bool {
    number(a, param).is_some_and(|v| number(b, param) == Some(v))
}

/// Puts effect number `param` of `look` at `value`; `false` if it is no effect's.
pub(super) fn set_value(look: &mut PictureLook, param: LevelParam, value: f64) -> bool {
    let LevelParam::Effect {
        effect,
        kind,
        param,
    } = param
    else {
        return false;
    };
    (look.picture_effects).set_number(effect, kind, param, value);
    true
}

/// The message that moves value `param` of `picture` as `ramp` says.
pub(super) fn ramp_message(picture: u64, param: LevelParam, ramp: PictureRamp) -> Option<ToStage> {
    match param {
        LevelParam::Picture(param) => Some(ToStage::Ramp {
            picture,
            param,
            ramp,
        }),
        LevelParam::Effect {
            effect,
            kind,
            param,
        } => Some(ToStage::EffectRamp {
            picture,
            effect,
            kind,
            param: param.to_owned(),
            ramp,
        }),
        _ => None,
    }
}

/// Whether two looks have the same effects in the same order, whatever their values and
/// switches: the ramps sent for the one then go on in the other (`ToStage::Geometry`).
pub(super) fn same_chain(a: &PictureLook, b: &PictureLook) -> bool {
    fn chain(look: &PictureLook) -> impl Iterator<Item = (EffectId, Option<EffectKind>)> {
        look.picture_effects.iter().map(|e| (e.id, e.kind()))
    }
    chain(a).eq(chain(b))
}

/// Why a picture is drawn without its blend mode and effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NotDrawn {
    /// This stage host has none, or could not build them.
    Unavailable,
    /// Left out since a crash or hang put down to them.
    Crashed,
    /// Left out while a display skips frames.
    Overloaded,
    /// This picture's alone could not be drawn.
    Picture,
}

/// Blend modes and effects as the stage host that is up draws them.
#[derive(Default)]
pub(in crate::control) struct StageEffects {
    /// It draws them.
    can: bool,
    /// Some stage host crashed or hung over them: none is given any for as long as the engine runs.
    pub(in crate::control) crashed: bool,
    /// It leaves them out for now, and why, as it last said of every picture.
    out: Option<(EffectsState, Option<String>)>,
    /// The docs told of an overload since they were last drawn.
    overload_told: Vec<DocId>,
}

impl StageEffects {
    /// Another stage host is up.
    pub(in crate::control) fn started(&mut self, can: bool) {
        self.can = can;
        self.out = None;
        self.overload_told.clear();
    }

    /// Why `l`'s are not drawn, if they are not, with the stage host's own words.
    fn not_drawn<'a>(&'a self, l: &'a Live) -> Option<(NotDrawn, Option<&'a str>)> {
        if self.crashed {
            return Some((NotDrawn::Crashed, None));
        }
        if !self.can {
            return Some((NotDrawn::Unavailable, None));
        }
        let (state, reason, one) = match (&self.out, &l.plain) {
            (Some((state, reason)), _) => (state, reason, NotDrawn::Unavailable),
            (None, Some((state, reason))) => (state, reason, NotDrawn::Picture),
            (None, None) => return None,
        };
        let why = match state {
            EffectsState::Drawn => return None,
            EffectsState::Unavailable => one,
            EffectsState::Overloaded => NotDrawn::Overloaded,
        };
        Some((why, reason.as_deref()))
    }
}

/// The notice (code, message) for blend modes and effects not drawn for `why`, `reason` being
/// what the stage host said.
fn notice(why: NotDrawn, reason: Option<&str>) -> (&'static str, String) {
    let (code, text) = match why {
        NotDrawn::Unavailable => (
            "video_effects_unavailable",
            "this computer's video output cannot draw blend modes and video effects, so the cue \
             plays without its own",
        ),
        NotDrawn::Crashed => (
            "video_effects_off",
            "blend modes and video effects are off since the video output failed, so the cue \
             plays without its own until openLab is restarted",
        ),
        NotDrawn::Overloaded => (
            "video_effects_overloaded",
            "a display cannot keep up, so cues play without their blend modes and video effects",
        ),
        NotDrawn::Picture => (
            "video_effects_failed",
            "the cue's blend mode and video effects could not be drawn, so it plays without them",
        ),
    };
    match reason {
        Some(reason) => (code, format!("{text}: {reason}")),
        None => (code, text.to_owned()),
    }
}

impl Engine {
    /// The stage host said whether it draws blend modes and effects now: of every picture, or of
    /// one. Kept for the docs' next tick, which tells the operator; only a change for every
    /// picture has a log line of its own.
    pub(in crate::control) fn effects_status(
        &mut self,
        picture: Option<u64>,
        state: EffectsState,
        reason: Option<String>,
    ) {
        let out = (state != EffectsState::Drawn).then_some((state, reason));
        if let Some(picture) = picture {
            if let Some(l) = self.pictures.live.get_mut(&picture) {
                l.plain = out;
            }
            return;
        }
        // One it was given none to draw has nothing to say of them.
        if !self.stages.link.effects.can {
            return;
        }
        if out.is_none() {
            self.stages.link.effects.overload_told.clear();
        }
        let was = std::mem::replace(&mut self.stages.link.effects.out, out);
        if was.as_ref().map(|(state, _)| *state) == (state != EffectsState::Drawn).then_some(state)
        {
            return;
        }
        let (level, text) = match state {
            EffectsState::Drawn => (
                LogLevel::Info,
                "blend modes and video effects are drawn again".to_owned(),
            ),
            EffectsState::Unavailable => {
                let why = (self.stages.link.effects.out.as_ref())
                    .and_then(|(_, reason)| reason.as_deref())
                    .unwrap_or("no reason given");
                (
                    LogLevel::Warn,
                    format!("blend modes and video effects cannot be drawn: {why}"),
                )
            }
            EffectsState::Overloaded => (
                LogLevel::Warn,
                "a display skips frames, so blend modes and video effects are left out".to_owned(),
            ),
        };
        match self.place() {
            Place::Windows => self.audition_line(level, &text),
            _ => self.report_line(level, text),
        }
    }
}

impl DocCx<'_> {
    /// `cue`'s blend mode and effects as the stage host takes them: those openLab has.
    pub(super) fn drawn_look(&self, cue: CueId) -> PictureLook {
        (self.cue(cue).and_then(|c| c.kind.picture_look()))
            .map(|look| PictureLook {
                blend_mode: look.blend_mode,
                picture_effects: look.picture_effects.drawable().into(),
            })
            .unwrap_or_default()
    }

    /// Each tick: tells the operator of this doc's pictures that play without the blend mode or
    /// effects their cues ask for, once a run for each reason, however often the stage host
    /// changes its mind. An overload is told once, for all the pictures it takes them from and
    /// every start until they are drawn again.
    pub(in crate::control) fn tell_effects_not_drawn(&mut self, fx: &mut Effects) {
        let doc = self.doc.id;
        let stages = &mut self.eng.stages;
        // One not up, or with no video at all, says so for itself.
        if !stages.link.up || stages.link.video != Some(true) {
            return;
        }
        for l in self.eng.pictures.live.values_mut() {
            let plays = l.doc == doc && l.motion.is_some() && !l.held_back;
            if !plays || !matches!(&l.load, ToStage::Load { look, .. } if look.is_seen()) {
                continue;
            }
            let Some((why, reason)) = stages.link.effects.not_drawn(l) else {
                continue;
            };
            if l.told.contains(&why) {
                continue;
            }
            let (code, text) = notice(why, reason);
            l.told.push(why);
            if why != NotDrawn::Overloaded {
                fx.notices.push((code, text, Some(l.cue)));
            } else if !stages.link.effects.overload_told.contains(&doc) {
                stages.link.effects.overload_told.push(doc);
                fx.notices.push((code, text, None));
            }
        }
    }
}
