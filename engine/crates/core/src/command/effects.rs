// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits of one list of effects (AUD-16, VID-10): a cue's, a Fade cue's or a patch output's. An edit is
//! made to the list as it is when the command arrives, so two clients changing different
//! parameters both hold; what undoes it is the whole list before, so a drag of a parameter, sent
//! with one `coalesce` key, is one undo step that holds one list.

use serde::{Deserialize, Serialize};

use crate::command_model::PatchProperty;
use crate::cue::{Cue, CueKind, OscArg};
use crate::effects::{Effect, EffectIssue, Effects, ParamValue};
use crate::model::{CueId, DeviceOutputLevel, EffectId, PatchId, PatchOutput};
use crate::network::MessageIssue;
use crate::validate::{IssueKind, Severity, ValidationIssue, visit};

use super::{Command, CommandError, CueProperty};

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

impl Command {
    /// The refusal of a command that holds effects which could not be read whole, or an OSC
    /// argument whose number is not finite: what applying it says of them. What was wrong with
    /// effects is known only where the message was read, and is lost when it is written again, so
    /// one that is passed on instead of applied is asked this first; whoever got it would take
    /// what was left of them for all there is.
    pub fn damaged_values(&self) -> Option<CommandError> {
        let mut issues = Vec::new();
        match self {
            Self::AddCue { cue, .. } => in_cues(std::slice::from_ref(cue), &mut issues),
            Self::Paste { cues, .. } | Self::PasteClipboard { cues, .. } => {
                in_cues(cues, &mut issues);
            }
            Self::SetCueTemplate { template, .. } => {
                if let Some(cue) = template {
                    in_cues(std::slice::from_ref(cue), &mut issues);
                }
            }
            Self::SetCueProperty { id, property } => return in_property(Some(*id), property),
            Self::BatchSet { ids, property } => {
                let error = in_property(ids.first().copied(), property)?;
                // Applying it is refused at the first cue, as the first command of a transaction.
                return Some(CommandError::InTransaction {
                    index: 0,
                    source: Box::new(error),
                });
            }
            Self::SetCueTemplateProperty { property, .. }
            | Self::SetCueListProperty { property, .. } => return in_property(None, property),
            Self::AddPatch { patch, .. } => {
                in_outputs(patch.id, &patch.outputs, &mut issues);
                in_device_outputs(patch.id, &patch.device_outputs, &mut issues);
            }
            Self::SetPatchProperty { id, property } => match property {
                PatchProperty::Effects { value, .. } => {
                    issues.extend(issue(None, Some(*id), value));
                }
                PatchProperty::Outputs { value } => in_outputs(*id, value, &mut issues),
                PatchProperty::DeviceOutputs { value } => {
                    in_device_outputs(*id, value, &mut issues);
                }
                // An edit's own effect is not read at all unless it can be read whole.
                PatchProperty::EditEffects { .. }
                | PatchProperty::Name { .. }
                | PatchProperty::MasterDb { .. }
                | PatchProperty::OutputLevel { .. }
                | PatchProperty::OutputMute { .. }
                | PatchProperty::OutputPolarity { .. }
                | PatchProperty::OutputName { .. }
                | PatchProperty::ChannelCount { .. }
                | PatchProperty::Crosspoint { .. }
                | PatchProperty::Crosspoints { .. }
                | PatchProperty::DeviceOutputLevel { .. }
                | PatchProperty::DeviceOutputMute { .. }
                | PatchProperty::DeviceOutputSolo { .. }
                | PatchProperty::Channels { .. } => {}
            },
            Self::Transaction { commands } => {
                return commands.iter().enumerate().find_map(|(index, command)| {
                    // One inside another is refused as it is; it is not looked into.
                    if matches!(command, Self::Transaction { .. }) {
                        return None;
                    }
                    let source = Box::new(command.damaged_values()?);
                    Some(CommandError::InTransaction { index, source })
                });
            }
            // Every command is listed, so one that gains effects is looked at.
            Self::RemoveCue { .. }
            | Self::MoveCue { .. }
            | Self::ReparentCue { .. }
            | Self::SetCueNumbers { .. }
            | Self::Renumber { .. }
            | Self::SetWorkspaceSetting { .. }
            | Self::RemovePatch { .. }
            | Self::MovePatch { .. }
            | Self::AddNetworkPatch { .. }
            | Self::RemoveNetworkPatch { .. }
            | Self::MoveNetworkPatch { .. }
            | Self::SetNetworkPatchProperty { .. }
            | Self::AddMidiPatch { .. }
            | Self::RemoveMidiPatch { .. }
            | Self::MoveMidiPatch { .. }
            | Self::SetMidiPatchProperty { .. }
            | Self::AddInputPatch { .. }
            | Self::RemoveInputPatch { .. }
            | Self::MoveInputPatch { .. }
            | Self::SetInputPatchProperty { .. }
            | Self::AddStage { .. }
            | Self::RemoveStage { .. }
            | Self::MoveStage { .. }
            | Self::SetStageProperty { .. }
            | Self::AddRoute { .. }
            | Self::RemoveRoute { .. }
            | Self::MoveRoute { .. }
            | Self::SetRouteProperty { .. }
            | Self::AddRegion { .. }
            | Self::RemoveRegion { .. }
            | Self::SetRegionProperty { .. }
            | Self::AddCueList { .. }
            | Self::RemoveCueList { .. }
            | Self::MoveCueList { .. }
            | Self::RenameCueList { .. }
            | Self::SetCueListNumber { .. }
            | Self::SetCueListTimecode { .. }
            | Self::AddCart { .. }
            | Self::SetCartGrid { .. }
            | Self::MoveCartCue { .. }
            | Self::SwapCartCues { .. }
            | Self::RenameWorkspace { .. }
            | Self::AddOscPasscode { .. }
            | Self::RemoveOscPasscode { .. }
            | Self::SetOscRights { .. } => {}
        }
        if issues.is_empty() {
            None
        } else if matches!(self, Self::AddPatch { .. } | Self::SetPatchProperty { .. }) {
            Some(CommandError::InvalidModel(issues))
        } else {
            Some(CommandError::InvalidCue(issues))
        }
    }
}

fn issue(cue: Option<CueId>, patch: Option<PatchId>, effects: &Effects) -> Option<ValidationIssue> {
    effects.is_damaged().then_some(ValidationIssue {
        severity: Severity::Warning,
        cue_id: cue,
        kind: IssueKind::Effect {
            patch,
            issue: EffectIssue::Damaged,
        },
    })
}

fn in_kind(id: Option<CueId>, kind: &CueKind, issues: &mut Vec<ValidationIssue>) {
    let lists = [kind.effects(), kind.picture_effects()];
    issues.extend(
        lists
            .into_iter()
            .flatten()
            .filter_map(|l| issue(id, None, l)),
    );
    match kind {
        CueKind::Group { children, .. } => in_cues(children, issues),
        CueKind::Network { args, .. } => {
            let damaged = args.iter().filter(|a| a.is_damaged());
            issues.extend(damaged.map(|_| ValidationIssue {
                severity: Severity::Warning,
                cue_id: id,
                kind: IssueKind::InvalidValue {
                    field: "args.value",
                },
            }));
        }
        _ => {}
    }
}

fn in_cues(cues: &[Cue], issues: &mut Vec<ValidationIssue>) {
    // Walks the groups itself, without recursion: the message may nest them as deep as it likes.
    visit(cues, &mut |cue| {
        if !matches!(cue.kind, CueKind::Group { .. }) {
            in_kind(Some(cue.id), &cue.kind, issues);
        }
    });
}

fn in_property(id: Option<CueId>, property: &CueProperty) -> Option<CommandError> {
    let mut issues = Vec::new();
    match property {
        CueProperty::Args { value } => {
            let damaged = value.iter().any(OscArg::is_damaged);
            return damaged.then_some(CommandError::InvalidMessage(MessageIssue::FloatNotFinite));
        }
        CueProperty::Kind { value } => in_kind(id, value, &mut issues),
        CueProperty::Effects { value, .. } => issues.extend(issue(id, None, value)),
        // Passed on as it was written.
        CueProperty::KindFields { .. }
        // Not read at all unless its effect can be read whole.
        | CueProperty::EditEffects { .. }
        | CueProperty::Name { .. }
        | CueProperty::Notes { .. }
        | CueProperty::Color { .. }
        | CueProperty::SecondColor { .. }
        | CueProperty::Flagged { .. }
        | CueProperty::Armed { .. }
        | CueProperty::AutoLoad { .. }
        | CueProperty::SkipIfDisarmed { .. }
        | CueProperty::PreWait { .. }
        | CueProperty::PostWait { .. }
        | CueProperty::ContinueMode { .. }
        | CueProperty::Triggers { .. }
        | CueProperty::SecondTrigger { .. }
        | CueProperty::SecondTriggerOnRelease { .. }
        | CueProperty::FadeAndStopOthers { .. }
        | CueProperty::DuckOthers { .. }
        | CueProperty::Target { .. }
        | CueProperty::GroupMode { .. }
        // Judged with the edit itself (`set_property`).
        | CueProperty::Crossfade { .. }
        | CueProperty::Media { .. }
        | CueProperty::Stage { .. }
        | CueProperty::BlendMode { .. }
        | CueProperty::Destination { .. }
        | CueProperty::Address { .. }
        | CueProperty::Duration { .. }
        | CueProperty::LoadToTime { .. } => {}
    }
    (!issues.is_empty()).then_some(CommandError::InvalidCue(issues))
}

fn in_outputs(id: PatchId, outputs: &[PatchOutput], issues: &mut Vec<ValidationIssue>) {
    let lists = outputs.iter().map(|o| &o.chain.effects);
    issues.extend(lists.filter_map(|l| issue(None, Some(id), l)));
}

fn in_device_outputs(
    id: PatchId,
    outputs: &[DeviceOutputLevel],
    issues: &mut Vec<ValidationIssue>,
) {
    let lists = outputs.iter().map(|o| &o.chain.effects);
    issues.extend(lists.filter_map(|l| issue(None, Some(id), l)));
}
