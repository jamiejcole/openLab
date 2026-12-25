// SPDX-License-Identifier: GPL-3.0-or-later

//! An undo or redo of settings, patches, stages, routes or regions after somebody else has edited
//! the show: a new edit made now, by one rule for all of them.
//! 1. What it puts back depends on what the show is by now (a key somebody else has given to
//!    something else, a limit under a level, a cue or patch that is gone), so it passes the checks
//!    the edit would pass if it were made by hand.
//! 2. It changes what stands as the step left it. A value somebody else set since stays theirs.
//! 3. It takes an object away only if nobody else changed anything in it since, and nothing refers
//!    to it.
//!
//! Where 1 or 3 fails nothing of the step is applied: the person is told why, and the step is done
//! with, so the next undo reaches the one before. Cues in such a step follow the rule of
//! [`super`]: what does not fit is left out.

use super::*;
use crate::audition::AuditionRow;

/// Why a step stopped before its end.
pub(super) enum Stop {
    /// It may not be done as the show is now, and why, in words for the person.
    Refused(String),
    /// Something is wrong with the workspace.
    Failed(CommandError),
}

impl From<CommandError> for Stop {
    fn from(error: CommandError) -> Self {
        match error {
            CommandError::RollbackFailed { .. } => Self::Failed(error),
            other => Self::Refused(plain(&other)),
        }
    }
}

/// Why an edit made again is refused. The person did not type it just now, so the words are about
/// what they had, not about a value.
fn plain(error: &CommandError) -> String {
    match error {
        CommandError::HotkeyRefused { .. } => "its key has another use by now".into(),
        CommandError::OscAddressRefused { .. } => "its OSC address has another use by now".into(),
        CommandError::CueNotFound(_) => "a cue it names is gone".into(),
        other => other.to_string(),
    }
}

/// Whether the rule here is for `command`, not that of the cues.
pub(super) fn is_settings(command: &Command) -> bool {
    use Command as C;
    matches!(
        command,
        C::SetWorkspaceSetting { .. }
            | C::SetCueTemplate { .. }
            | C::SetCueTemplateProperty { .. }
            | C::RenameWorkspace { .. }
            | C::AddOscPasscode { .. }
            | C::RemoveOscPasscode { .. }
            | C::SetOscRights { .. }
            | C::AddPatch { .. }
            | C::RemovePatch { .. }
            | C::MovePatch { .. }
            | C::SetPatchProperty { .. }
            | C::AddNetworkPatch { .. }
            | C::RemoveNetworkPatch { .. }
            | C::MoveNetworkPatch { .. }
            | C::SetNetworkPatchProperty { .. }
            | C::AddMidiPatch { .. }
            | C::RemoveMidiPatch { .. }
            | C::MoveMidiPatch { .. }
            | C::SetMidiPatchProperty { .. }
            | C::AddInputPatch { .. }
            | C::RemoveInputPatch { .. }
            | C::MoveInputPatch { .. }
            | C::SetInputPatchProperty { .. }
            | C::AddStage { .. }
            | C::RemoveStage { .. }
            | C::MoveStage { .. }
            | C::SetStageProperty { .. }
            | C::AddRoute { .. }
            | C::RemoveRoute { .. }
            | C::MoveRoute { .. }
            | C::SetRouteProperty { .. }
            | C::AddRegion { .. }
            | C::RemoveRegion { .. }
            | C::SetRegionProperty { .. }
    )
}

impl Histories {
    /// Applies `step`, which has settings in it, as an edit made now.
    pub(super) fn apply_again(
        &self,
        step: &Step,
        who: Editor,
        doing: &mut Doing<'_>,
    ) -> Result<(), Stop> {
        let mut footprint = Footprint::default();
        let settings = || flat(&step.command).filter(|part| is_settings(part));
        settings().for_each(|part| footprint.extend(part.footprint()));
        let before = Weight::before(doing.workspace, &footprint);
        for part in flat(&step.command) {
            if is_settings(part) {
                self.setting_again(part, step.at, who, doing)?;
            } else if let Some(part) = self.without_later_values(part, step.at, who, doing) {
                doing.apply_as_it_fits(part)?;
            }
        }
        doing.weight.after(doing.workspace, &footprint, &before)?;
        Ok(())
    }

    fn setting_again(
        &self,
        part: &Command,
        at: u64,
        who: Editor,
        doing: &mut Doing<'_>,
    ) -> Result<(), Stop> {
        let ws: &Workspace = doing.workspace;
        let changed = &self.changed;
        let step_part = part;
        let mut part = step_part.clone();
        // Rule 2, and an object somebody took away is as they left it too.
        let mut theirs = !object_of(&part).is_none_or(|object| object.is_there(ws));
        if let Some(object) = taken_away(&part).filter(|_| !theirs) {
            // Rule 3.
            if changed.object_since(object, at, who) || is_referred_to(object, ws) {
                let what = object.label(ws);
                return Err(Stop::Refused(format!(
                    "{what} has been changed or put to use"
                )));
            }
        } else {
            each_slot(&part, &mut |slot| theirs |= changed.since(&slot, at, who));
        }
        if let Command::AddRoute { regions, .. } = &mut part {
            regions.retain(|id| {
                stage_of(ws, *id).is_some_and(|stage| {
                    !changed.since(&Slot::Setting(stage, region_value(*id, "route")), at, who)
                })
            });
        }
        if theirs {
            doing.out.left_out += 1;
            return Ok(());
        }
        let routed = routed_by(step_part);
        let Some(part) = fitted(part, doing) else {
            doing.out.left_out += 1;
            return Ok(());
        };
        // Regions that are gone or on another route by now.
        doing.out.left_out += usize::from(routed_by(&part) < routed);
        each_noted(&part, doing.workspace, &mut |slot| doing.slots.push(slot));
        // Rule 1.
        let footprint = part.footprint();
        let inverse = judged(doing.workspace, part)?;
        if !matches!(&inverse, Command::Transaction { commands } if commands.is_empty()) {
            doing.inverses.push(inverse);
            doing.out.footprint.extend(footprint);
        }
        Ok(())
    }
}

/// Applies `part` with every check that rests on the rest of the show. What it says of itself
/// alone was in the show before, maybe loaded with a warning, and is not judged again: a patch
/// with an odd name must be able to come back.
fn judged(ws: &mut Workspace, part: Command) -> Result<Inverse, CommandError> {
    let rests_on_others = match &part {
        Command::SetWorkspaceSetting { .. }
        | Command::SetCueTemplate { .. }
        | Command::SetCueTemplateProperty { .. } => true,
        Command::SetPatchProperty { property, .. } => !matches!(
            property,
            PatchProperty::Name { .. } | PatchProperty::OutputName { .. }
        ),
        Command::AddMidiPatch { .. } => ws.midi_patches.len() >= crate::MAX_MIDI_PATCHES,
        Command::AddInputPatch { .. } => ws.input_patches.len() >= crate::MAX_INPUT_PATCHES,
        // Checked in full whoever sets them, but for a name.
        _ => false,
    };
    if rests_on_others {
        return ws.apply(part);
    }
    let part = match part {
        Command::AddPatch { index, mut patch } => {
            patch.limit_levels(ws.settings.limits());
            Command::AddPatch { index, patch }
        }
        other => other,
    };
    ws.apply_restoring(part)
}

impl Doing<'_> {
    /// Puts the levels of the cues the step set or brought back within the limits, as those of an
    /// edit made now are.
    pub(super) fn keep_to_the_limits(&mut self) -> Result<(), CommandError> {
        let footprint = &self.out.footprint;
        let mut over = Vec::new();
        for id in footprint.edited.iter().chain(&footprint.added) {
            let Some(cue) = self.workspace.find_cue(*id) else {
                continue;
            };
            for cue in std::iter::once(cue).chain(descendants(cue.children())) {
                if matches!(cue.kind, CueKind::Group { .. }) {
                    continue;
                }
                let mut value = cue.kind.clone();
                self.workspace.clamp_kind(&mut value);
                if value != cue.kind {
                    let property = CueProperty::Kind { value };
                    over.push(Command::SetCueProperty {
                        id: cue.id,
                        property,
                    });
                }
            }
        }
        over.into_iter().try_for_each(|command| self.apply(command))
    }
}

/// What a step can take away while others edit.
#[derive(Clone, Copy, Debug)]
pub(super) enum Object {
    Item(SettingItem),
    Region(StageId, RegionId),
}

/// The object `part` is about, which has to be there for it.
fn object_of(part: &Command) -> Option<Object> {
    use Command as C;
    Some(match part {
        C::MovePatch { id, .. } | C::SetPatchProperty { id, .. } => {
            Object::Item(SettingItem::Patch(*id))
        }
        C::MoveNetworkPatch { id, .. } | C::SetNetworkPatchProperty { id, .. } => {
            Object::Item(SettingItem::Network(*id))
        }
        C::MoveMidiPatch { id, .. } | C::SetMidiPatchProperty { id, .. } => {
            Object::Item(SettingItem::Midi(*id))
        }
        C::MoveInputPatch { id, .. } | C::SetInputPatchProperty { id, .. } => {
            Object::Item(SettingItem::Input(*id))
        }
        C::MoveStage { id, .. } | C::SetStageProperty { id, .. } => {
            Object::Item(SettingItem::Stage(*id))
        }
        C::MoveRoute { id, .. } | C::SetRouteProperty { id, .. } => {
            Object::Item(SettingItem::Route(*id))
        }
        C::SetRegionProperty { stage, id, .. } => Object::Region(*stage, *id),
        other => return taken_away(other),
    })
}

/// The object `part` removes.
fn taken_away(part: &Command) -> Option<Object> {
    Some(match part {
        Command::RemovePatch { id, .. } => Object::Item(SettingItem::Patch(*id)),
        Command::RemoveNetworkPatch { id, .. } => Object::Item(SettingItem::Network(*id)),
        Command::RemoveMidiPatch { id, .. } => Object::Item(SettingItem::Midi(*id)),
        Command::RemoveInputPatch { id, .. } => Object::Item(SettingItem::Input(*id)),
        Command::RemoveStage { id } => Object::Item(SettingItem::Stage(*id)),
        Command::RemoveRoute { id } => Object::Item(SettingItem::Route(*id)),
        Command::RemoveRegion { stage, id } => Object::Region(*stage, *id),
        _ => return None,
    })
}

impl Object {
    fn is_there(self, ws: &Workspace) -> bool {
        match self {
            Self::Item(item) => item.is_there(ws),
            Self::Region(stage, id) => {
                (ws.stages.iter()).any(|s| s.id == stage && s.regions.iter().any(|r| r.id == id))
            }
        }
    }

    /// What it is called in a sentence.
    fn label(self, ws: &Workspace) -> String {
        fn named(what: &str, name: Option<&String>) -> String {
            match name.filter(|n| !n.is_empty()) {
                Some(name) => format!("the {what} “{name}”"),
                None => format!("a {what}"),
            }
        }
        let stage = |id| ws.stages.iter().find(|s| s.id == id).map(|s| &s.name);
        match self {
            Self::Region(id, _) => match stage(id) {
                Some(name) => format!("a region of the stage “{name}”"),
                None => "a region".to_owned(),
            },
            Self::Item(SettingItem::Workspace) => "a setting".to_owned(),
            Self::Item(SettingItem::Patch(id)) => {
                let patch = ws.patches.iter().find(|p| p.id == id);
                named("patch", patch.map(|p| &p.name))
            }
            Self::Item(SettingItem::Network(id)) => {
                let patch = ws.network_patches.iter().find(|p| p.id == id);
                named("network patch", patch.map(|p| &p.name))
            }
            Self::Item(SettingItem::Midi(id)) => {
                let patch = ws.midi_patches.iter().find(|p| p.id == id);
                named("MIDI patch", patch.map(|p| &p.name))
            }
            Self::Item(SettingItem::Input(id)) => {
                let patch = ws.input_patches.iter().find(|p| p.id == id);
                named("input patch", patch.map(|p| &p.name))
            }
            Self::Item(SettingItem::Stage(id)) => named("stage", stage(id)),
            Self::Item(SettingItem::Route(id)) => {
                let route = ws.routes.iter().find(|r| r.id == id);
                named("output route", route.map(|r| &r.name))
            }
        }
    }
}

/// Whether a cue, a cue template, a cue list, a region or an audition output refers to `object`.
fn is_referred_to(object: Object, ws: &Workspace) -> bool {
    let Object::Item(item) = object else {
        return false;
    };
    let by_kind = |uses: &dyn Fn(&CueKind) -> bool| {
        (ws.cues().chain(ws.settings.cue_templates.values())).any(|c| uses(&c.kind))
    };
    let audition = &ws.settings.audition;
    match item {
        SettingItem::Workspace => true,
        SettingItem::Patch(id) => {
            by_kind(&|k| k.sound_patch() == Some(id) || k.target_patch() == Some(id))
                || [audition.audio, audition.timecode]
                    .iter()
                    .any(|o| o.patch() == Some(id))
        }
        SettingItem::Network(id) => {
            by_kind(&|k| matches!(k, CueKind::Network { destination, .. } if *destination == id))
                || audition.network.patch() == Some(id)
        }
        SettingItem::Midi(id) => {
            by_kind(&|k| matches!(k, CueKind::Midi { patch: Some(p), .. } if *p == id))
                || audition.midi.patch() == Some(id)
        }
        SettingItem::Input(id) => {
            by_kind(&|k| matches!(k, CueKind::Mic { input_patch: Some(p), .. } if *p == id))
                || (ws.cue_lists.iter()).any(|l| l.timecode.input_patch == Some(id))
        }
        SettingItem::Stage(id) => {
            by_kind(
                &|k| matches!(k, CueKind::Video { stage: Some(s), .. } | CueKind::Text { stage: Some(s), .. } if *s == id),
            ) || audition.video.stage() == Some(id)
        }
        SettingItem::Route(id) => {
            (ws.stages.iter().flat_map(|s| &s.regions)).any(|r| r.route == Some(id))
        }
    }
}

/// How many regions `part` sends to a route it adds.
fn routed_by(part: &Command) -> usize {
    match part {
        Command::AddRoute { regions, .. } => regions.len(),
        _ => 0,
    }
}

/// The stage region `id` is on.
fn stage_of(ws: &Workspace, id: RegionId) -> Option<SettingItem> {
    let on = |s: &&Stage| s.regions.iter().any(|r| r.id == id);
    ws.stages.iter().find(on).map(|s| SettingItem::Stage(s.id))
}

/// Calls `f` with each value `command` changes, before it is applied to `ws`: those it names
/// ([`each_slot`]) and those of other objects. What adds or removes an object is not held up by
/// the latter.
pub(super) fn each_noted(command: &Command, ws: &Workspace, f: &mut impl FnMut(Slot)) {
    match command {
        // It moves and scales the regions; given whole, they may be on other routes too.
        Command::SetStageProperty {
            id,
            property: property @ StageProperty::Size { regions, .. },
        } => {
            let stage = SettingItem::Stage(*id);
            let size = SettingValue::whole(std::mem::discriminant(property));
            f(Slot::Setting(stage, size));
            let there = ws.stages.iter().find(|s| s.id == *id);
            for region in there.into_iter().flat_map(|s| &s.regions) {
                let new = regions.iter().flatten().find(|r| r.id == region.id);
                let changed = [
                    ("bounds", true),
                    ("blend", true),
                    ("route", new.is_some_and(|r| r.route != region.route)),
                    ("warp", new.is_some_and(|r| r.warp != region.warp)),
                ];
                for (what, _) in changed.into_iter().filter(|(_, changed)| *changed) {
                    f(Slot::Setting(stage, region_value(region.id, what)));
                }
            }
            return;
        }
        _ => each_slot(command, f),
    }
    let mut routed = |id: RegionId| {
        if let Some(stage) = stage_of(ws, id) {
            f(Slot::Setting(stage, region_value(id, "route")));
        }
    };
    match command {
        Command::AddRoute { regions, .. } => regions.iter().for_each(|id| routed(*id)),
        Command::RemoveRoute { id } => {
            let all = ws.stages.iter().flat_map(|s| &s.regions);
            all.filter(|r| r.route == Some(*id))
                .for_each(|r| routed(r.id));
        }
        Command::AddRegion { stage, region, .. } => {
            let value = region_value(region.id, "there");
            f(Slot::Setting(SettingItem::Stage(*stage), value));
        }
        Command::RemoveRegion { stage, id } => {
            let value = region_value(*id, "there");
            f(Slot::Setting(SettingItem::Stage(*stage), value));
        }
        // An audition output that names it goes nowhere from then on.
        _ => {
            let Some(Object::Item(item)) = taken_away(command) else {
                return;
            };
            for row in ws.settings.audition.rows() {
                let names = match row {
                    AuditionRow::Audio { value } | AuditionRow::Timecode { value } => {
                        value.patch().map(SettingItem::Patch)
                    }
                    AuditionRow::Midi { value } => value.patch().map(SettingItem::Midi),
                    AuditionRow::Network { value } => value.patch().map(SettingItem::Network),
                    AuditionRow::Video { value } => value.stage().map(SettingItem::Stage),
                    AuditionRow::PatchCues { .. } => None,
                };
                if names == Some(item) {
                    let value = SettingValue::at("audition", row.name());
                    f(Slot::Setting(SettingItem::Workspace, value));
                }
            }
        }
    }
}

/// The value of region `id` called `what`, on its stage.
pub(super) fn region_value(id: RegionId, what: &str) -> SettingValue {
    SettingValue::at("regions", (id, what))
}

impl Changed {
    /// Whether somebody but `who` changed anything in `object` after `at`.
    fn object_since(&self, object: Object, at: u64, who: Editor) -> bool {
        match object {
            Object::Item(item) => (self.settings.iter())
                .filter(|((of, _), _)| *of == item)
                .any(|(_, places)| places.values().any(|l| l.since(at, who))),
            Object::Region(stage, id) => REGION_VALUES.iter().any(|what| {
                self.since(
                    &Slot::Setting(SettingItem::Stage(stage), region_value(id, what)),
                    at,
                    who,
                )
            }),
        }
    }
}

const REGION_VALUES: [&str; 5] = ["there", "bounds", "blend", "route", "warp"];
