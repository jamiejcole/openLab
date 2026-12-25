// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of a playing cue's sound (AUD-16) and picture (VID-10): what a Fade cue does to
//! them, and edits of them while the cue plays. A parameter a Fade holds or moves is a level of
//! the target's run as any other ([`LevelParam::Effect`]), so ownership, pause, resume, stop and
//! revert are the levels' own. The binary sends a sound's to the mixer, a picture's to the stage
//! host.

use std::collections::BTreeSet;

use crate::cue::CueKind;
use crate::effects::{Effect, EffectKind, Effects, Medium, ParamRange, ParamSpec, ParamValue};
use crate::fade_curve::RampCurve;
use crate::model::{CueId, EffectId};

use super::level::{self, LevelParam};
use super::run::{Run, Slot, Voice};
use super::seek::regive;
use super::time::SampleTime;
use super::types::Action;
use super::{Ctx, CueEngine};

/// Whether some effect of `effects` is heard: on, and one openLab has.
pub(super) fn any_on(effects: &[Effect]) -> bool {
    effects.iter().any(|e| e.on && e.kind().is_some())
}

/// A parameter's value as it is ramped: a switch is 0 or 1.
fn number(value: ParamValue) -> f32 {
    match value {
        ParamValue::Switch(on) => f32::from(u8::from(on)),
        ParamValue::Number(v) => v as f32,
    }
}

/// `value` of parameter `spec` within its range, whatever it was worked out from.
fn within(spec: &ParamSpec, value: f32) -> f32 {
    match spec.range {
        ParamRange::Number { .. } => number(spec.nearest(ParamValue::Number(f64::from(value)))),
        ParamRange::Switch { .. } | ParamRange::Choice { .. } => value,
    }
}

/// The model's effects as of the last comparison: what the run's sound and its picture go
/// through, but for the values Fade cues hold or move (`Run::levels`). None before its voice
/// starts.
#[derive(Clone, Debug, Default)]
pub(super) struct RunEffects {
    sound: Effects,
    picture: Effects,
}

impl RunEffects {
    /// What a voice starts with.
    pub(super) fn of(kind: &CueKind) -> Self {
        let own = |list| kind.own_effects(list).cloned().unwrap_or_default();
        Self {
            sound: own(Medium::Sound),
            picture: own(Medium::Picture),
        }
    }

    fn list(&mut self, list: Medium) -> &mut Effects {
        match list {
            Medium::Sound => &mut self.sound,
            Medium::Picture => &mut self.picture,
        }
    }
}

/// One parameter of its target's effects a Fade moves.
pub(super) struct EffectMove {
    pub param: LevelParam,
    pub from: f32,
    pub to: f32,
    /// A switch or one of a few values does not glide: it takes the new value on the first
    /// sample.
    pub glides: bool,
}

/// What a Fade cue does to the effects of its target `run` from `start` on, `wanted` being what
/// it holds for the target's sound and for its picture: each parameter it moves
/// ([`Effect::faded`]) goes from where it is to the Fade's value or, a number of a picture in a
/// `relative` Fade, on by it, within its range. An effect the target lacks is passed over, and so
/// is a value that is where the Fade wants it and that no Fade has a hold on.
pub(super) fn effect_moves(
    run: &Run,
    wanted: [&Effects; 2],
    relative: bool,
    start: SampleTime,
) -> Vec<EffectMove> {
    let mut moves = Vec::new();
    for (wanted, held) in wanted
        .into_iter()
        .zip([&run.effects.sound, &run.effects.picture])
    {
        for effect in wanted.iter() {
            let Some(own) = held.get(effect.id).filter(|o| o.kind() == effect.kind()) else {
                continue;
            };
            let Some(kind) = effect.kind() else { continue };
            for (spec, value) in effect.faded() {
                let Some(now) = own.param(&spec.key) else {
                    continue;
                };
                let param = LevelParam::Effect {
                    effect: effect.id,
                    kind,
                    param: spec.key.as_ref(),
                };
                let held = run.levels.get(&param);
                let from = within(spec, held.map_or(number(now), |l| l.value(start)));
                let by = relative && kind.medium() == Medium::Picture;
                let to = within(spec, number(value) + if by { from } else { 0.0 });
                if from == to && held.is_none_or(|l| l.owner.is_none() && l.end() <= start) {
                    continue;
                }
                moves.push(EffectMove {
                    param,
                    from,
                    to,
                    glides: matches!(spec.range, ParamRange::Number { .. }),
                });
            }
        }
    }
    moves
}

/// The effects a sound or a picture goes through, in order; those openLab does not have do
/// nothing to it.
fn chain(effects: &Effects) -> impl Iterator<Item = (EffectId, EffectKind)> {
    effects.iter().filter_map(|e| Some((e.id, e.kind()?)))
}

impl CueEngine {
    /// An edit of a playing cue's effects reaches its voice, or its picture: an effect added,
    /// removed or moved as the new list (`SetEffects`), one ticked or unticked as `SwitchEffect`,
    /// a value as a `Ramp` over the edit ramp. An edited value a Fade holds or moves is taken over
    /// as an edited level is (that Fade's run goes in `ended`). An effect that goes takes its
    /// values from the Fade, which carries on with what is left. Work: two comparisons per started
    /// voice.
    pub(super) fn follow_effect_edits(&mut self, ended: &mut BTreeSet<(CueId, u64)>, cx: &mut Ctx) {
        let ws = cx.ws;
        let edit = level::edit_frames(self.config.sample_rate().get());
        let tree = self.problems.tree();
        let duplicates = tree.has_duplicates();
        let mut walk = self.slots.walk(|_, run| run.has_voice());
        while let Some((id, slot)) = walk.next() {
            let Slot::Active(run) = slot else { continue };
            if !matches!(run.voice, Voice::Started { .. }) || run.is_broken() {
                continue;
            }
            let cue = if duplicates {
                ws.find_cue(id)
            } else {
                tree.locate(ws, id)
            };
            for list in Medium::ALL {
                // A cue that holds none has no list to follow (its kind was changed).
                if let Some(now) = cue.and_then(|c| c.kind.own_effects(list))
                    && run.effects.list(list) != now
                {
                    follow_list(id, run, (list, now), edit, ended, cx);
                }
            }
        }
    }
}

/// [`CueEngine::follow_effect_edits`] for one list of a started run, which is `now` (not what the
/// run was last given).
fn follow_list(
    id: CueId,
    run: &mut Run,
    (list, now): (Medium, &Effects),
    edit: SampleTime,
    ended: &mut BTreeSet<(CueId, u64)>,
    cx: &mut Ctx,
) {
    let Voice::Started {
        at: started, first, ..
    } = run.voice
    else {
        return;
    };
    let was = std::mem::replace(run.effects.list(list), now.clone());
    if let Some(given) = run.given.as_mut().filter(|_| list == Medium::Sound) {
        given.may_ring |= any_on(now);
    }
    let at = run.commit(cx.now.max(started));
    // Values, those a Fade had hold of too.
    let mut ramps = Vec::new();
    for (old, new) in now.iter().filter_map(|n| Some((was.get(n.id)?, n))) {
        let Some(kind) = new.kind().filter(|k| old.kind() == Some(*k)) else {
            continue;
        };
        for ((spec, from), (_, to)) in old.params().zip(new.params()) {
            if from == to {
                continue;
            }
            let param = LevelParam::Effect {
                effect: new.id,
                kind,
                param: spec.key.as_ref(),
            };
            if let Some(held) = run.levels.remove(&param) {
                ended.extend(held.owner);
            }
            let glides = at > first && matches!(spec.range, ParamRange::Number { .. });
            ramps.push(Action::Ramp {
                cue: id,
                run: run.run,
                at,
                param,
                gain: within(spec, number(to)),
                frames: if glides { edit } else { 0 },
                curve: RampCurve::LINEAR,
            });
        }
    }
    if !chain(&was).eq(chain(now)) {
        // The list has the edited values; an effect that went, or is of another kind now, leaves
        // the Fades.
        run.levels.retain(|param, _| match param {
            LevelParam::Effect { effect, kind, .. } if kind.medium() == list => {
                now.get(*effect).is_some_and(|e| e.kind() == Some(*kind))
            }
            _ => true,
        });
        cx.out.push(Action::SetEffects {
            cue: id,
            run: run.run,
            at,
            list,
            effects: now.clone(),
        });
        regive(id, run, at, |param, _| param.effect_of(list), cx);
        return;
    }
    for (old, new) in now.iter().filter_map(|n| Some((was.get(n.id)?, n))) {
        if let Some(kind) = new.kind().filter(|_| old.on != new.on) {
            cx.out.push(Action::SwitchEffect {
                cue: id,
                run: run.run,
                at,
                effect: new.id,
                kind,
                on: new.on,
            });
        }
    }
    cx.out.extend(ramps);
}
