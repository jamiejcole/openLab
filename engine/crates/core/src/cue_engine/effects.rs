// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of a playing cue (AUD-16): what a Fade cue does to them, and edits of them while
//! the cue plays. A parameter a Fade holds or moves is a level of the target's run as any other
//! ([`LevelParam::Effect`]), so ownership, pause, resume, stop and revert are the levels' own.

use std::collections::BTreeSet;

use crate::effects::{Effect, EffectKind, Effects, ParamRange, ParamValue};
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

/// One parameter of its target's effects a Fade moves.
pub(super) struct EffectMove {
    pub param: LevelParam,
    pub from: f32,
    pub to: f32,
    /// A switch or one of a few values does not glide: it takes the new value on the first
    /// sample.
    pub glides: bool,
}

/// What a Fade cue holding `wanted` does to the effects of its target `run` from `start` on:
/// each it has ticked goes to the Fade's values from where it is. One the target lacks is passed
/// over, and so is a value that is where the Fade wants it and that no Fade has a hold on.
pub(super) fn effect_moves(run: &Run, wanted: &Effects, start: SampleTime) -> Vec<EffectMove> {
    let Some(given) = &run.given else {
        return Vec::new();
    };
    let mut moves = Vec::new();
    for effect in wanted.iter().filter(|e| e.on) {
        let Some(own) = (given.effects.get(effect.id)).filter(|o| o.kind() == effect.kind()) else {
            continue;
        };
        for ((spec, to), (_, now)) in effect.params().zip(own.params()) {
            let param = LevelParam::Effect {
                effect: effect.id,
                param: spec.key.as_ref(),
            };
            let held = run.levels.get(&param);
            let from = held.map_or(number(now), |l| l.value(start));
            let to = number(to);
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
    moves
}

/// The effects the sound goes through, in order; those openLab does not have are not heard.
fn chain(effects: &Effects) -> impl Iterator<Item = (EffectId, EffectKind)> {
    effects.iter().filter_map(|e| Some((e.id, e.kind()?)))
}

impl CueEngine {
    /// An edit of a playing cue's effects reaches its voice: an effect added, removed or moved as
    /// the new list (`SetEffects`), one ticked or unticked as `SwitchEffect`, a value as a `Ramp`
    /// over the edit ramp. An edited value a Fade holds or moves is taken over as an edited level
    /// is (that Fade's run goes in `ended`). An effect that goes takes its values from the Fade,
    /// which carries on with what is left. Work: one comparison per started voice with levels.
    pub(super) fn follow_effect_edits(&mut self, ended: &mut BTreeSet<(CueId, u64)>, cx: &mut Ctx) {
        let ws = cx.ws;
        let edit = level::edit_frames(self.config.sample_rate().get());
        let tree = self.problems.tree();
        let duplicates = tree.has_duplicates();
        for (id, slot) in &mut self.slots {
            let Slot::Active(run) = slot else { continue };
            let Voice::Started {
                at: started, first, ..
            } = run.voice
            else {
                continue;
            };
            if run.is_broken() || run.given.is_none() {
                continue;
            }
            let cue = if duplicates {
                ws.find_cue(*id)
            } else {
                tree.locate(ws, *id)
            };
            // A cue that holds none has no list to follow (its kind was changed).
            let Some(now) = cue.and_then(|c| c.kind.effects()) else {
                continue;
            };
            let Some(given) = run.given.as_mut().filter(|g| g.effects != *now) else {
                continue;
            };
            let was = std::mem::replace(&mut given.effects, now.clone());
            given.may_ring |= any_on(now);
            let at = run.commit(cx.now.max(started));
            let relaid = !chain(&was).eq(chain(now));
            let stays =
                |id: EffectId| now.get(id).map(Effect::kind) == was.get(id).map(Effect::kind);
            // Values, those a Fade had hold of too.
            let mut ramps = Vec::new();
            for (old, new) in now.iter().filter_map(|n| Some((was.get(n.id)?, n))) {
                if old.kind() != new.kind() {
                    continue;
                }
                for ((spec, from), (_, to)) in old.params().zip(new.params()) {
                    if from == to {
                        continue;
                    }
                    let param = LevelParam::Effect {
                        effect: new.id,
                        param: spec.key.as_ref(),
                    };
                    if let Some(held) = run.levels.remove(&param) {
                        ended.extend(held.owner);
                    }
                    let glides = at > first && matches!(spec.range, ParamRange::Number { .. });
                    ramps.push(Action::Ramp {
                        cue: *id,
                        run: run.run,
                        at,
                        param,
                        gain: number(to),
                        frames: if glides { edit } else { 0 },
                        curve: RampCurve::LINEAR,
                    });
                }
            }
            if relaid {
                // The list has the edited values.
                run.levels.retain(
                    |param, _| !matches!(param, LevelParam::Effect { effect, .. } if !stays(*effect)),
                );
                cx.out.push(Action::SetEffects {
                    cue: *id,
                    run: run.run,
                    at,
                    effects: now.clone(),
                });
                let own = |param| matches!(param, LevelParam::Effect { .. });
                regive(*id, run, at, own, cx);
                continue;
            }
            for (old, new) in now.iter().filter_map(|n| Some((was.get(n.id)?, n))) {
                if old.on != new.on && new.kind().is_some() {
                    cx.out.push(Action::SwitchEffect {
                        cue: *id,
                        run: run.run,
                        at,
                        effect: new.id,
                        on: new.on,
                    });
                }
            }
            cx.out.extend(ramps);
        }
    }
}
