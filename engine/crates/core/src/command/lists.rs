// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue list's own settings (`SetCueListProperty`): judged and written by the edit of a cue's
//! property, on a cue that stands in for the list.

use crate::list_settings::ListSettings;
use crate::model::{CueListId, Workspace};

use super::properties::set_property;
use super::templates::shadow;
use super::{Command, CommandError, CueProperty, Inverse, no_change};

/// `SetCueListProperty`: one of a list's own settings, judged as `SetCueProperty` judges it on a
/// cue.
pub(crate) fn set_list_property(
    ws: &mut Workspace,
    id: CueListId,
    property: &CueProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if !matches!(
        property,
        CueProperty::Notes { .. }
            | CueProperty::Color { .. }
            | CueProperty::Flagged { .. }
            | CueProperty::Armed { .. }
            | CueProperty::AutoLoad { .. }
            | CueProperty::Triggers { .. }
            | CueProperty::SecondTrigger { .. }
            | CueProperty::SecondTriggerOnRelease { .. }
            | CueProperty::FadeAndStopOthers { .. }
            | CueProperty::DuckOthers { .. }
    ) {
        return Err(CommandError::InvalidValue(
            "a cue list or cart has no such setting",
        ));
    }
    let at = ws
        .cue_lists
        .iter()
        .position(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))?;
    let list = ws.cue_lists.get(at).ok_or(CommandError::Internal)?;
    let cue = list.settings.as_cue(id);
    let cue_id = cue.id;
    let mut shadow = shadow(ws, cue);
    let inverse = set_property(&mut shadow, cue_id, property.clone(), restoring)?;
    let Command::SetCueProperty { property: old, .. } = inverse else {
        return Ok(no_change());
    };
    let new = shadow
        .cue_lists
        .first_mut()
        .and_then(|list| list.cues.pop())
        .ok_or(CommandError::Internal)?;
    let list = ws.cue_lists.get_mut(at).ok_or(CommandError::Internal)?;
    *list.settings = ListSettings::from_cue(new);
    Ok(Command::SetCueListProperty { id, property: old })
}

/// The commands that give a new list `settings`: one for each that is not a new list's.
pub(crate) fn list_settings_commands(id: CueListId, settings: ListSettings) -> Vec<Command> {
    let new = ListSettings::default();
    let all = [
        (
            settings.notes != new.notes || settings.notes_runs != new.notes_runs,
            CueProperty::Notes {
                value: settings.notes,
                runs: settings.notes_runs,
            },
        ),
        (
            settings.color != new.color,
            CueProperty::Color {
                value: settings.color,
            },
        ),
        (
            settings.flagged != new.flagged,
            CueProperty::Flagged {
                value: settings.flagged,
            },
        ),
        (
            settings.armed != new.armed,
            CueProperty::Armed {
                value: settings.armed,
            },
        ),
        (
            settings.auto_load != new.auto_load,
            CueProperty::AutoLoad {
                value: settings.auto_load,
            },
        ),
        (
            settings.triggers != new.triggers,
            CueProperty::Triggers {
                value: settings.triggers,
            },
        ),
        (
            settings.second_trigger != new.second_trigger,
            CueProperty::SecondTrigger {
                value: settings.second_trigger,
            },
        ),
        (
            settings.second_trigger_on_release != new.second_trigger_on_release,
            CueProperty::SecondTriggerOnRelease {
                value: settings.second_trigger_on_release,
            },
        ),
        (
            settings.fade_and_stop_others != new.fade_and_stop_others,
            CueProperty::FadeAndStopOthers {
                value: settings.fade_and_stop_others,
            },
        ),
        (
            settings.duck_others != new.duck_others,
            CueProperty::DuckOthers {
                value: settings.duck_others,
            },
        ),
    ];
    all.into_iter()
        .filter(|(differs, _)| *differs)
        .map(|(_, property)| Command::SetCueListProperty { id, property })
        .collect()
}
