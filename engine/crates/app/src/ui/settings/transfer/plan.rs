// SPDX-License-Identifier: GPL-3.0-or-later

//! What an import does to the workspace: the engine's own editing commands, sent as one undo step,
//! then where the imported patches play and routes are shown on this computer, and what was kept.

use std::collections::{BTreeMap, HashSet};

use openlab_core::{
    Command, Cue, CueKind, DisplayChoice, Hotkey, NetworkPatch, NetworkPatchProperty, OscAccess,
    OscControlAction, OscControls, OscRightsTarget, OutputPatch, OutputRoute, PatchId,
    PatchMapping, PatchProperty, RegionId, RouteId, RouteProperty, Stage, StageProperty,
    TransportHotkeys, Workspace, WorkspaceSetting,
};
use serde_json::Value;
use uuid::Uuid;

use super::file::{File, Group, audition_row, parsed, port};
use crate::strings::settings as words;

#[derive(Default)]
pub struct Plan {
    pub commands: Vec<Command>,
    pub mappings: Vec<(PatchId, PatchMapping)>,
    pub displays: Vec<(RouteId, DisplayChoice)>,
    /// What the import left alone, for the operator.
    pub notes: Vec<String>,
}

fn put(setting: WorkspaceSetting) -> Command {
    Command::SetWorkspaceSetting { setting }
}

impl Plan {
    pub fn new(workspace: &Workspace, file: &File, ticked: &HashSet<Group>) -> Self {
        let mut plan = Self::default();
        for group in Group::ALL.into_iter().filter(|g| ticked.contains(g)) {
            for key in group.keys() {
                if let Some(value) = file.settings.get(*key) {
                    plan.setting(workspace, key, value);
                }
            }
        }
        if ticked.contains(&Group::Osc) {
            plan.ports(workspace, file);
        }
        let used = used(workspace);
        if ticked.contains(&Group::Audio)
            && let Some(patches) = &file.patches
        {
            let kept = plan.table(patches, &workspace.patches, &used, false);
            plan.note(kept, words::kept_patches);
            for patch in patches {
                if let Some(mapping) = file.patch_mappings.get(&patch.id.0.to_string()) {
                    plan.mappings.push((patch.id, mapping.clone()));
                }
            }
        }
        if ticked.contains(&Group::Network)
            && let Some(patches) = &file.network_patches
        {
            let kept = plan.table(patches, &workspace.network_patches, &used, false);
            plan.note(kept, words::kept_destinations);
        }
        if ticked.contains(&Group::Video) {
            plan.video(workspace, file, &used);
        }
        // Last: its rows name the patches and stages brought in above.
        if ticked.contains(&Group::Audition) {
            plan.audition(workspace, file);
        }
        plan
    }

    fn note(&mut self, count: usize, words: fn(usize) -> String) {
        if count > 0 {
            self.notes.push(words(count));
        }
    }

    fn setting(&mut self, workspace: &Workspace, key: &str, value: &Value) {
        let now = &workspace.settings;
        match key {
            "hotkeys" => {
                let Some(mut map) = parsed::<TransportHotkeys>(value) else {
                    return;
                };
                let left = beside_cues(workspace, &mut map);
                let value = Box::new(map);
                self.commands.push(put(WorkspaceSetting::Hotkeys { value }));
                self.note(left, words::keys_left);
            }
            // Every address that changes is cleared before any is set, so that two actions trading
            // theirs are never refused as a repeat on the way.
            "osc_controls" => {
                let wanted: OscControls = parsed(value).unwrap_or_default();
                let mut set = Vec::new();
                for action in OscControlAction::ALL {
                    let (new, old) = (wanted.get(action), now.osc_controls.get(action));
                    if new == old {
                        continue;
                    }
                    let to = |address: Option<&str>| {
                        let address = address.map(str::to_owned);
                        put(WorkspaceSetting::OscControl { action, address })
                    };
                    if old.is_some() {
                        self.commands.push(to(None));
                    }
                    if new.is_some() {
                        set.push(to(new));
                    }
                }
                self.commands.extend(set);
            }
            // A type the file has no template for goes back to the built-in default.
            "cue_templates" => {
                let mut wanted: BTreeMap<String, Cue> = parsed(value).unwrap_or_default();
                for kind in crate::ui::actions::toolbox(&[]) {
                    let new = wanted.remove(kind);
                    if new.as_ref() != now.cue_templates.get(kind) {
                        self.commands.push(Command::SetCueTemplate {
                            kind: kind.to_owned(),
                            template: new.map(Box::new),
                        });
                    }
                }
            }
            "osc_access" => {
                let Some(wanted) = parsed::<OscAccess>(value) else {
                    return;
                };
                self.commands.push(Command::SetOscRights {
                    target: OscRightsTarget::NoPasscode,
                    rights: wanted.no_passcode,
                });
                for old in &now.osc_access.passcodes {
                    let passcode = old.passcode.clone();
                    (self.commands).push(Command::RemoveOscPasscode { passcode });
                }
                for (index, row) in wanted.passcodes.into_iter().enumerate() {
                    self.commands.push(Command::AddOscPasscode {
                        index,
                        passcode: row.passcode,
                        rights: row.rights,
                    });
                }
            }
            "osc_port" | "osc_text_port" | "audition" => {}
            _ => {
                let setting = parsed(&serde_json::json!({ "type": key, "value": value }));
                self.commands.extend(setting.map(put));
            }
        }
    }

    /// The two ports, the plain-text one first when the new OSC port is the one it has now: a port
    /// takes one of the two at a time.
    fn ports(&mut self, workspace: &Workspace, file: &File) {
        let get = |key: &str| file.settings.get(key).and_then(port);
        let osc = get("osc_port");
        let mut ports = [
            osc.map(|value| put(WorkspaceSetting::OscPort { value })),
            get("osc_text_port").map(|value| put(WorkspaceSetting::OscTextPort { value })),
        ];
        if osc == Some(workspace.settings.osc_text_port) {
            ports.reverse();
        }
        self.commands.extend(ports.into_iter().flatten());
    }

    /// The audition rows become the file's, after the patches and stages this plan brings and takes
    /// away. A row that names one the workspace will not have goes nowhere, never to the show's
    /// output, as when a show without that patch is opened.
    fn audition(&mut self, workspace: &Workspace, file: &File) {
        let rows = file.settings.get("audition").and_then(Value::as_object);
        let mut then = workspace.clone();
        for command in &self.commands {
            match command {
                Command::AddPatch { patch, .. } => then.patches.push(patch.clone()),
                Command::RemovePatch { id, .. } => then.patches.retain(|p| p.id != *id),
                Command::AddNetworkPatch { patch, .. } => then.network_patches.push(patch.clone()),
                Command::RemoveNetworkPatch { id, .. } => {
                    then.network_patches.retain(|p| p.id != *id);
                }
                Command::AddStage { stage, .. } => then.stages.push(stage.clone()),
                Command::RemoveStage { id } => then.stages.retain(|s| s.id != *id),
                _ => {}
            }
        }
        let mut missing = 0;
        for (name, value) in rows.into_iter().flatten() {
            let Some(mut row) = audition_row(name, value) else {
                continue;
            };
            if row.check(&then).is_err() {
                row = row.silenced();
                missing += 1;
            }
            self.commands.push(put(WorkspaceSetting::Audition { row }));
        }
        self.note(missing, words::auditions_silenced);
    }

    /// Routes, then the stages, whose regions name routes.
    fn video(&mut self, workspace: &Workspace, file: &File, used: &HashSet<Uuid>) {
        if let Some(routes) = &file.routes {
            // A route is never kept: no cue names one.
            self.table(routes, &workspace.routes, &HashSet::new(), true);
            for route in routes {
                if let Some(choice) = file.route_displays.get(&route.id.0.to_string()) {
                    self.displays.push((route.id, choice.clone()));
                }
            }
        }
        if let Some(stages) = &file.stages {
            // A region's id is the workspace's only one: a stage added here takes new ones for any
            // the workspace has already.
            let regions = workspace.stages.iter().flat_map(|s| &s.regions);
            let mut taken: HashSet<RegionId> = regions.map(|r| r.id).collect();
            let mut stages = stages.clone();
            for stage in &mut stages {
                if workspace.stages.iter().any(|s| s.id == stage.id) {
                    continue;
                }
                for region in &mut stage.regions {
                    if !taken.insert(region.id) {
                        region.id = RegionId(Uuid::new_v4());
                        taken.insert(region.id);
                    }
                }
            }
            let kept = self.table(&stages, &workspace.stages, used, true);
            self.note(kept, words::kept_stages);
        }
    }

    /// Makes a table the file's: rows it has are updated by their id, others added, ones it lacks
    /// removed unless a cue uses them, and the order made the file's, then the kept ones'.
    /// `remove_first` for a table with a most, which may be full. How many were kept.
    fn table<T: Row>(
        &mut self,
        wanted: &[T],
        now: &[T],
        used: &HashSet<Uuid>,
        remove_first: bool,
    ) -> usize {
        let names = |id: Uuid| wanted.iter().any(|w| w.id() == id);
        let mut order: Vec<Uuid> = now.iter().map(Row::id).collect();
        let gone: Vec<Uuid> = (order.iter().copied())
            .filter(|id| !names(*id) && !used.contains(id))
            .collect();
        let kept = order.iter().filter(|id| !names(**id)).count() - gone.len();
        let removals = gone.iter().map(|id| T::remove(*id));
        if remove_first {
            self.commands.extend(removals.clone());
            order.retain(|id| !gone.contains(id));
        }
        for row in wanted {
            match now.iter().find(|old| old.id() == row.id()) {
                Some(old) => self.commands.extend(row.update(old)),
                None => {
                    self.commands.push(row.add(order.len()));
                    order.push(row.id());
                }
            }
        }
        if !remove_first {
            self.commands.extend(removals);
            order.retain(|id| !gone.contains(id));
        }
        let mut target: Vec<Uuid> = wanted.iter().map(Row::id).collect();
        target.extend(order.iter().copied().filter(|id| !names(*id)));
        for (at, id) in target.into_iter().enumerate() {
            if order.get(at) != Some(&id) {
                self.commands.push(T::move_to(id, at));
                order.retain(|o| *o != id);
                order.insert(at.min(order.len()), id);
            }
        }
        kept
    }
}

/// A row of a table an import replaces.
trait Row {
    fn id(&self) -> Uuid;
    fn add(&self, index: usize) -> Command;
    fn remove(id: Uuid) -> Command;
    fn move_to(id: Uuid, index: usize) -> Command;
    /// The edits that make `old` this row: of what differs alone, for a table in use by a show is
    /// touched as little as can be.
    fn update(&self, old: &Self) -> Vec<Command>;
}

impl Row for OutputPatch {
    fn id(&self) -> Uuid {
        self.id.0
    }

    fn add(&self, index: usize) -> Command {
        let patch = self.clone();
        Command::AddPatch { index, patch }
    }

    fn remove(id: Uuid) -> Command {
        Command::RemovePatch {
            id: PatchId(id),
            even_if_used: false,
        }
    }

    fn move_to(id: Uuid, index: usize) -> Command {
        let id = PatchId(id);
        Command::MovePatch { id, index }
    }

    fn update(&self, old: &Self) -> Vec<Command> {
        let id = self.id;
        let mut out = Vec::new();
        let mut put = |differs: bool, property: PatchProperty| {
            if differs {
                out.push(Command::SetPatchProperty { id, property });
            }
        };
        let value = self.name.clone();
        put(self.name != old.name, PatchProperty::Name { value });
        let value = self.master_db;
        put(value != old.master_db, PatchProperty::MasterDb { value });
        let value = self.outputs.clone();
        put(value != old.outputs, PatchProperty::Outputs { value });
        let value = self.crosspoints.clone();
        put(
            value != old.crosspoints,
            PatchProperty::Crosspoints { value },
        );
        let value = self.device_outputs.clone();
        put(
            value != old.device_outputs,
            PatchProperty::DeviceOutputs { value },
        );
        out
    }
}

impl Row for NetworkPatch {
    fn id(&self) -> Uuid {
        self.id.0
    }

    fn add(&self, index: usize) -> Command {
        let patch = self.clone();
        Command::AddNetworkPatch { index, patch }
    }

    fn remove(id: Uuid) -> Command {
        Command::RemoveNetworkPatch {
            id: openlab_core::NetworkPatchId(id),
            even_if_used: false,
        }
    }

    fn move_to(id: Uuid, index: usize) -> Command {
        let id = openlab_core::NetworkPatchId(id);
        Command::MoveNetworkPatch { id, index }
    }

    fn update(&self, old: &Self) -> Vec<Command> {
        let id = self.id;
        let mut out = Vec::new();
        let mut put = |differs: bool, property: NetworkPatchProperty| {
            if differs {
                out.push(Command::SetNetworkPatchProperty { id, property });
            }
        };
        let value = self.name.clone();
        put(value != old.name, NetworkPatchProperty::Name { value });
        let value = self.host.clone();
        put(value != old.host, NetworkPatchProperty::Host { value });
        let value = self.port;
        put(value != old.port, NetworkPatchProperty::Port { value });
        let value = self.protocol;
        put(
            value != old.protocol,
            NetworkPatchProperty::Protocol { value },
        );
        let value = self.interface.clone();
        put(
            value != old.interface,
            NetworkPatchProperty::Interface { value },
        );
        let value = self.message;
        put(
            value != old.message,
            NetworkPatchProperty::Message { value },
        );
        out
    }
}

impl Row for OutputRoute {
    fn id(&self) -> Uuid {
        self.id.0
    }

    fn add(&self, index: usize) -> Command {
        Command::AddRoute {
            index,
            route: self.clone(),
            regions: Vec::new(),
        }
    }

    fn remove(id: Uuid) -> Command {
        Command::RemoveRoute { id: RouteId(id) }
    }

    fn move_to(id: Uuid, index: usize) -> Command {
        let id = RouteId(id);
        Command::MoveRoute { id, index }
    }

    fn update(&self, old: &Self) -> Vec<Command> {
        let id = self.id;
        let mut out = Vec::new();
        let mut put = |differs: bool, property: RouteProperty| {
            if differs {
                out.push(Command::SetRouteProperty { id, property });
            }
        };
        let value = self.name.clone();
        put(value != old.name, RouteProperty::Name { value });
        let (width, height) = (self.width, self.height);
        put(
            (width, height) != (old.width, old.height),
            RouteProperty::Size { width, height },
        );
        let value = self.rotation;
        put(value != old.rotation, RouteProperty::Rotation { value });
        let value = self.scaling;
        put(value != old.scaling, RouteProperty::Scaling { value });
        let value = self.rear_projection;
        put(
            value != old.rear_projection,
            RouteProperty::RearProjection { value },
        );
        let value = self.warp;
        put(value != old.warp, RouteProperty::WarpKind { value });
        let value = self.guide_colour;
        put(
            value.is_some() && value != old.guide_colour,
            RouteProperty::GuideColour { value },
        );
        out
    }
}

impl Row for Stage {
    fn id(&self) -> Uuid {
        self.id.0
    }

    fn add(&self, index: usize) -> Command {
        let stage = self.clone();
        Command::AddStage { index, stage }
    }

    fn remove(id: Uuid) -> Command {
        Command::RemoveStage {
            id: openlab_core::StageId(id),
        }
    }

    fn move_to(id: Uuid, index: usize) -> Command {
        let id = openlab_core::StageId(id);
        Command::MoveStage { id, index }
    }

    fn update(&self, old: &Self) -> Vec<Command> {
        let id = self.id;
        let mut out = Vec::new();
        let mut put = |differs: bool, property: StageProperty| {
            if differs {
                out.push(Command::SetStageProperty { id, property });
            }
        };
        let value = self.name.clone();
        put(value != old.name, StageProperty::Name { value });
        let value = self.keep_black;
        put(value != old.keep_black, StageProperty::KeepBlack { value });
        let value = self.layer;
        put(value != old.layer, StageProperty::Layer { value });
        let value = self.blend_gamma;
        put(
            value != old.blend_gamma,
            StageProperty::BlendGamma { value },
        );
        // The size and the regions go together, the regions exactly as the file has them.
        let size = StageProperty::Size {
            width: self.width,
            height: self.height,
            regions: Some(self.regions.clone()),
        };
        let differs = (self.width, self.height) != (old.width, old.height);
        put(differs || self.regions != old.regions, size);
        out
    }
}

/// Every patch, destination and stage a cue names.
fn used(workspace: &Workspace) -> HashSet<Uuid> {
    let mut out = HashSet::new();
    for cue in workspace.cues() {
        out.extend(cue.kind.sound_patch().map(|p| p.0));
        match &cue.kind {
            // Kept beside a target cue too, for when it is chosen again.
            CueKind::Fade { target_patch, .. } | CueKind::Reset { target_patch, .. } => {
                out.extend(target_patch.map(|p| p.0));
            }
            CueKind::Network { destination, .. } => {
                out.insert(destination.0);
            }
            CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => {
                out.extend(stage.map(|s| s.0));
            }
            _ => {}
        }
    }
    out
}

/// Takes from `map` each action's default key that is the hotkey of a cue, list or cart and that
/// the action does not have now: the cue keeps it, as when a show without that key is opened,
/// where the engine would refuse the whole step. A key the map gives an action of its own choice
/// is left for the engine to refuse. How many actions got none.
fn beside_cues(workspace: &Workspace, map: &mut TransportHotkeys) -> usize {
    let names = |keys: &TransportHotkeys| serde_json::to_value(keys).ok();
    let defaults = names(&TransportHotkeys::default());
    let (Some(mut all), Some(defaults), Some(now)) =
        (names(map), defaults, names(&workspace.settings.hotkeys))
    else {
        return 0;
    };
    let lists = (workspace.cue_lists.iter()).filter_map(|l| l.settings.triggers.hotkey.as_ref());
    let held: Vec<&Hotkey> = (workspace.cues())
        .filter_map(|cue| cue.triggers.hotkey.as_ref())
        .chain(lists)
        .collect();
    let mut left = 0;
    for (name, key) in all.as_object_mut().into_iter().flatten() {
        let is_held = parsed::<Hotkey>(key).is_some_and(|key| held.contains(&&key));
        if Some(&*key) == defaults.get(name) && Some(&*key) != now.get(name) && is_held {
            *key = Value::Null;
            left += 1;
        }
    }
    if let Some(all) = parsed(&all) {
        *map = all;
    }
    left
}
