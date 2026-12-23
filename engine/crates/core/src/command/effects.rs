// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits of one list of effects (AUD-16, VID-10): a cue's, a Fade cue's or a patch output's. An edit is
//! made to the list as it is when the command arrives, so two clients changing different
//! parameters both hold; what undoes it is the whole list before, so a drag of a parameter, sent
//! with one `coalesce` key, is one undo step that holds one list.

use serde::{Deserialize, Serialize};

use crate::effects::{Effect, Effects, ParamValue};
use crate::model::EffectId;

use super::CommandError;

/// One change to a list of effects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EffectEdit {
    /// Puts `effect`, whose id is new to the list, at `index` (0 to the current count).
    Add {
        index: usize,
        effect: Effect,
    },
    Remove {
        id: EffectId,
    },
    /// Moves an effect to `index` among the others (counted after taking it out).
    Move {
        id: EffectId,
        index: usize,
    },
    /// Switches an effect on or off.
    SetOn {
        id: EffectId,
        value: bool,
    },
    /// Sets one parameter of an effect openLab has, by its catalogue key (`band_1.freq`).
    SetParam {
        id: EffectId,
        param: String,
        value: ParamValue,
    },
    /// Ticks or clears one number of a picture's effect in a Fade cue: whether the Fade moves it.
    SetFade {
        id: EffectId,
        param: String,
        value: bool,
    },
}

/// `effects` with `edit` made. Ranges and limits are not looked at: the caller judges the result
/// as it judges a whole new list.
pub(crate) fn edited(effects: &Effects, edit: &EffectEdit) -> Result<Effects, CommandError> {
    const NO_PLACE: CommandError = CommandError::InvalidValue("that place is past the last effect");
    let mut effects = effects.clone();
    let list = effects.list_mut();
    let find = |list: &[Effect], id: EffectId| {
        list.iter()
            .position(|e| e.id == id)
            .ok_or(CommandError::EffectNotFound(id))
    };
    match edit {
        EffectEdit::Add { index, effect } => {
            if *index > list.len() {
                return Err(NO_PLACE);
            }
            list.insert(*index, effect.clone());
        }
        EffectEdit::Remove { id } => {
            let at = find(list, *id)?;
            list.remove(at);
        }
        EffectEdit::Move { id, index } => {
            let at = find(list, *id)?;
            if *index >= list.len() {
                return Err(NO_PLACE);
            }
            let effect = list.remove(at);
            list.insert(*index, effect);
        }
        EffectEdit::SetOn { id, value } => {
            let at = find(list, *id)?;
            if let Some(effect) = list.get_mut(at) {
                effect.on = *value;
            }
        }
        EffectEdit::SetParam { id, param, value } => {
            let at = find(list, *id)?;
            if !(list.get_mut(at)).is_some_and(|effect| effect.set_param(param, *value)) {
                return Err(CommandError::InvalidValue(
                    "that effect has no such parameter",
                ));
            }
        }
        EffectEdit::SetFade { id, param, value } => {
            let at = find(list, *id)?;
            if !(list.get_mut(at)).is_some_and(|effect| effect.set_tick(param, *value)) {
                return Err(CommandError::InvalidValue(
                    "that effect has no such number to fade",
                ));
            }
        }
    }
    Ok(effects)
}
