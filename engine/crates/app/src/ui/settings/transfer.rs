// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace settings to and from a file (docs/file-format.md, section 4.9): Export writes every
//! group; Import reads a file, offers the groups it holds and brings the ticked ones in as one
//! undo step, then where patches play and routes are shown on the machine it came from. The file
//! is read and written off the window's thread, so a slow disk never holds up GO.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc;

use eframe::egui::{
    self, Color32, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use openlab_core::protocol::Request;
use openlab_core::{
    AuditionRow, Command, CueKind, Hotkey, NetworkPatch, NetworkPatchProperty, OscControlAction,
    OscRights, OscRightsTarget, OutputPatch, OutputRoute, PatchProperty, RouteProperty, Stage,
    StageProperty, Workspace, WorkspaceSetting,
};
use openlab_core::{DisplayChoice, PatchMapping};
use serde_json::{Map, Value};

use super::State;
use crate::client::{Answer, Doc};
use crate::strings::settings as words;
use crate::ui::App;
use crate::ui::controls::{self, Button};
use crate::ui::files::Wanted;
use crate::ui::window::{Do, View};

pub const VERSION: u64 = 1;
pub const TAG: &str = "openlab_settings";
pub const EXTENSION: &str = "openlabsettings";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PATCHES: usize = 256;
const MAX_ROWS: usize = 64;

const GENERAL: [&str; 14] = [
    "panic_duration",
    "min_go_interval",
    "auto_number_increment",
    "new_cues_auto_load",
    "auto_number_new_cues",
    "lock_playhead",
    "go_needs_key_up",
    "copy_media_on_add",
    "cue_list_row_size",
    "autosave",
    "backup_automatically",
    "backup_before_saving",
    "rotate_backups",
    "active_cues_newest_top",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    General,
    Keys,
    OscControls,
    Templates,
    Audio,
    Network,
    Video,
    Osc,
    Audition,
}

impl Group {
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::Keys,
        Self::OscControls,
        Self::Templates,
        Self::Audio,
        Self::Network,
        Self::Video,
        Self::Osc,
        Self::Audition,
    ];
}

/// A settings file as read: what each group holds, and what was left out.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub settings: Map<String, Value>,
    pub patches: Option<Vec<OutputPatch>>,
    pub network_patches: Option<Vec<NetworkPatch>>,
    pub routes: Option<Vec<OutputRoute>>,
    pub stages: Option<Vec<Stage>>,
    pub patch_mappings: BTreeMap<String, PatchMapping>,
    pub route_displays: BTreeMap<String, DisplayChoice>,
    pub warnings: Vec<String>,
}

impl File {
    /// Keeps the audition rows openLab has, each with a value it can take, and names the others.
    fn read_audition(&mut self, value: &Value) {
        let Some(rows) = value.as_object() else {
            self.warnings.push(words::left_out("audition"));
            return;
        };
        let mut kept = Map::new();
        for (name, value) in rows {
            if audition_row(name, value).is_some() {
                kept.insert(name.clone(), value.clone());
            } else {
                self.warnings
                    .push(words::left_out(&format!("audition.{name}")));
            }
        }
        if !kept.is_empty() {
            self.settings.insert("audition".into(), Value::Object(kept));
        }
    }

    pub fn has(&self, group: Group) -> bool {
        let any = |keys: &[&str]| keys.iter().any(|k| self.settings.contains_key(*k));
        match group {
            Group::General => any(&GENERAL),
            Group::Keys => any(&["hotkeys"]),
            Group::OscControls => any(&["osc_controls"]),
            Group::Templates => any(&["cue_templates"]),
            Group::Audio => self.patches.is_some() || any(&["output_max_db", "output_min_db"]),
            Group::Network => self.network_patches.is_some(),
            Group::Video => self.routes.is_some() || self.stages.is_some(),
            Group::Osc => any(&["osc_enabled", "osc_port", "osc_text_port", "osc_access"]),
            Group::Audition => any(&["audition"]),
        }
    }
}

/// An import being chosen: the file and the groups ticked.
pub struct Import {
    pub file: File,
    /// Where it was read from: the file's name.
    pub source: String,
    pub ticked: HashSet<Group>,
}

/// A file being read or written beside the window.
pub enum Job {
    Reading(mpsc::Receiver<Result<File, &'static str>>, String),
    Writing(mpsc::Receiver<Result<(), String>>),
}

pub fn buttons(ui: &mut Ui, view: &mut View<'_>) {
    if Button::new(words::IMPORT).show(ui).clicked() {
        view.out.push(Do::Pick(
            Wanted::Settings { save: None },
            Box::new(move |app, key, path| {
                let (send, receive) = mpsc::channel();
                let source = path.file_name().map_or_else(String::new, |n| {
                    format!("\u{201c}{}\u{201d}", n.to_string_lossy())
                });
                let _ = std::thread::Builder::new()
                    .name("settings file".into())
                    .spawn(move || {
                        let _ = send.send(read_file(&path));
                    });
                if let Some(window) = app.window_mut(key) {
                    window.settings.job = Some(Job::Reading(receive, source));
                }
            }),
        ));
    }
    if Button::new(words::EXPORT).show(ui).clicked() {
        let file = export(view.doc, &view.win.settings);
        let name = format!("{}.{EXTENSION}", view.doc.name());
        view.out.push(Do::Pick(
            Wanted::Settings { save: Some(name) },
            Box::new(move |app, key, path| {
                let (send, receive) = mpsc::channel();
                let _ = std::thread::Builder::new()
                    .name("settings file".into())
                    .spawn(move || {
                        let written = serde_json::to_vec_pretty(&file)
                            .map_err(|e| e.to_string())
                            .and_then(|bytes| {
                                std::fs::write(path, bytes).map_err(|e| e.to_string())
                            });
                        let _ = send.send(written);
                    });
                if let Some(window) = app.window_mut(key) {
                    window.settings.job = Some(Job::Writing(receive));
                }
            }),
        ));
    }
}

fn read_file(path: &PathBuf) -> Result<File, &'static str> {
    let size = std::fs::metadata(path)
        .map_err(|_| words::FILE_UNREADABLE)?
        .len();
    if size > MAX_BYTES {
        return Err(words::FILE_TOO_LARGE);
    }
    let bytes = std::fs::read(path).map_err(|_| words::FILE_UNREADABLE)?;
    read(&bytes)
}

/// Takes in a file read or written beside the window.
fn poll(ctx: &egui::Context, state: &mut State) {
    let Some(job) = state.job.take() else { return };
    match job {
        Job::Reading(receive, source) => match receive.try_recv() {
            Ok(Ok(file)) => {
                // Nothing is ticked at first, so a group is replaced only when chosen.
                let ticked = HashSet::new();
                state.import = Some(Import {
                    file,
                    source,
                    ticked,
                });
            }
            Ok(Err(why)) => state.problem = Some(why.to_owned()),
            Err(mpsc::TryRecvError::Empty) => state.job = Some(Job::Reading(receive, source)),
            Err(mpsc::TryRecvError::Disconnected) => {
                state.problem = Some(words::FILE_UNREADABLE.to_owned());
            }
        },
        Job::Writing(receive) => match receive.try_recv() {
            Ok(Ok(())) => state.problem = Some(words::EXPORTED.to_owned()),
            Ok(Err(why)) => state.problem = Some(words::not_written(&why)),
            Err(mpsc::TryRecvError::Empty) => state.job = Some(Job::Writing(receive)),
            Err(mpsc::TryRecvError::Disconnected) => {
                state.problem = Some(words::not_written("-"));
            }
        },
    }
    if state.job.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// The settings file of a workspace.
pub fn export(doc: &Doc, state: &State) -> Value {
    let workspace = doc.store.workspace();
    let mut file = Map::new();
    file.insert(TAG.into(), Value::from(VERSION));
    let all = serde_json::to_value(&workspace.settings).unwrap_or_default();
    let mut settings = Map::new();
    let keys = GENERAL.iter().chain(&[
        "hotkeys",
        "osc_controls",
        "cue_templates",
        "output_max_db",
        "output_min_db",
        "osc_enabled",
        "osc_port",
        "osc_text_port",
        "osc_access",
    ]);
    for key in keys {
        let value = all.get(*key).cloned().unwrap_or_else(|| match *key {
            "osc_controls" | "cue_templates" => Value::Object(Map::new()),
            _ => Value::Null,
        });
        if !value.is_null() {
            settings.insert((*key).to_owned(), value);
        }
    }
    // Every row, the defaults too, so an import replaces what is there.
    settings.insert("audition".into(), json(&workspace.settings.audition));
    file.insert("settings".into(), Value::Object(settings));
    file.insert("patches".into(), json(&workspace.patches));
    file.insert("network_patches".into(), json(&workspace.network_patches));
    file.insert("routes".into(), json(&workspace.routes));
    let stages: Vec<Stage> = workspace
        .stages
        .iter()
        .cloned()
        .map(|mut s| {
            s.mask = None;
            s
        })
        .collect();
    file.insert("stages".into(), json(&stages));
    let mappings: Map<String, Value> = state
        .mappings
        .iter()
        .flatten()
        .filter_map(|e| Some((e.patch.0.to_string(), json(e.mapping.as_ref()?))))
        .collect();
    file.insert("patch_mappings".into(), Value::Object(mappings));
    let displays: Map<String, Value> = state
        .route_displays
        .iter()
        .flat_map(|(routes, _)| routes)
        .filter_map(|e| Some((e.route.0.to_string(), json(e.mapping.as_ref()?))))
        .collect();
    file.insert("route_displays".into(), Value::Object(displays));
    Value::Object(file)
}

/// Reads a settings file: what is of the wrong form is left out and named.
pub fn read(bytes: &[u8]) -> Result<File, &'static str> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(words::FILE_TOO_LARGE);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| words::FILE_DAMAGED)?;
    let object = value.as_object().ok_or(words::FILE_DAMAGED)?;
    match object.get(TAG).and_then(Value::as_u64) {
        Some(v) if v > VERSION => return Err(words::FILE_NEWER),
        Some(_) => {}
        None => return Err(words::FILE_DAMAGED),
    }
    let mut file = File::default();
    if let Some(settings) = object.get("settings").and_then(Value::as_object) {
        for (key, value) in settings {
            if key == "audition" {
                file.read_audition(value);
                continue;
            }
            let known = GENERAL.contains(&key.as_str())
                || [
                    "hotkeys",
                    "osc_controls",
                    "cue_templates",
                    "output_max_db",
                    "output_min_db",
                    "osc_enabled",
                    "osc_port",
                    "osc_text_port",
                    "osc_access",
                ]
                .contains(&key.as_str());
            if known && setting(key, value).is_some_and(|s| !s.is_empty()) {
                file.settings.insert(key.clone(), value.clone());
            } else {
                file.warnings.push(words::left_out(key));
            }
        }
    }
    file.patches = list(object, "patches", MAX_PATCHES, &mut file.warnings);
    file.network_patches = list(object, "network_patches", MAX_PATCHES, &mut file.warnings);
    file.routes = list(object, "routes", MAX_ROWS, &mut file.warnings);
    file.stages = list::<Stage>(object, "stages", MAX_ROWS, &mut file.warnings).map(|stages| {
        stages
            .into_iter()
            .map(|mut s| {
                s.mask = None;
                s
            })
            .collect()
    });
    file.patch_mappings = table(object, "patch_mappings", &mut file.warnings);
    file.route_displays = table(object, "route_displays", &mut file.warnings);
    if !Group::ALL.iter().any(|g| file.has(*g)) {
        return Err(words::FILE_EMPTY);
    }
    Ok(file)
}

fn list<T: serde::de::DeserializeOwned>(
    object: &Map<String, Value>,
    key: &str,
    most: usize,
    warnings: &mut Vec<String>,
) -> Option<Vec<T>> {
    let items = object.get(key)?.as_array()?;
    let mut out = Vec::new();
    for (at, item) in items.iter().enumerate() {
        match serde_json::from_value(item.clone()) {
            Ok(one) if out.len() < most => out.push(one),
            _ => warnings.push(words::left_out(&format!("{key} {}", at + 1))),
        }
    }
    Some(out)
}

fn table<T: serde::de::DeserializeOwned>(
    object: &Map<String, Value>,
    key: &str,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, T> {
    let mut out = BTreeMap::new();
    for (id, item) in object
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match serde_json::from_value(item.clone()) {
            Ok(one) if out.len() < MAX_PATCHES => {
                out.insert(id.clone(), one);
            }
            _ => warnings.push(words::left_out(&format!("{key} {id}"))),
        }
    }
    out
}

/// `value`, a key map, with every key present, as the edit wants it: one an older file does not
/// have gets its default, or none where the file gives that key to another action.
fn whole_key_map(value: &Value) -> Option<Value> {
    let mut map = value.as_object()?.clone();
    let defaults = serde_json::to_value(openlab_core::TransportHotkeys::default()).ok()?;
    for (name, default) in defaults.as_object()? {
        if !map.contains_key(name) {
            let taken = map.values().any(|v| v == default);
            let key = if taken { Value::Null } else { default.clone() };
            map.insert(name.clone(), key);
        }
    }
    Some(Value::Object(map))
}

/// Takes from the key map `command` brings each action's default key that is a cue's hotkey in
/// `workspace` and that the action does not have now: the cue keeps it, as when a show without
/// that key is opened, where the engine would refuse the whole step. A key the map gives an
/// action of its own choice is left for the engine to refuse. How many actions got none.
fn beside_cues(workspace: &Workspace, command: &mut Command) -> usize {
    let Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Hotkeys { value },
    } = command
    else {
        return 0;
    };
    let defaults = openlab_core::TransportHotkeys::default();
    let names = |keys: &openlab_core::TransportHotkeys| serde_json::to_value(keys).ok();
    let (Some(mut map), Some(defaults), Some(now)) = (
        names(value),
        names(&defaults),
        names(&workspace.settings.hotkeys),
    ) else {
        return 0;
    };
    let mut left = 0;
    for (name, key) in map.as_object_mut().into_iter().flatten() {
        let held = |key: &Value| {
            serde_json::from_value::<Hotkey>(key.clone()).is_ok_and(|key| {
                (workspace.cues()).any(|cue| cue.triggers.hotkey.as_ref() == Some(&key))
            })
        };
        if Some(&*key) == defaults.get(name) && Some(&*key) != now.get(name) && held(key) {
            *key = Value::Null;
            left += 1;
        }
    }
    if let Ok(map) = serde_json::from_value(map) {
        **value = map;
    }
    left
}

/// The audition row `name` with `value`, or `None` when it is of the wrong form.
fn audition_row(name: &str, value: &Value) -> Option<AuditionRow> {
    let row = serde_json::json!({ "type": name, "value": value });
    serde_json::from_value(row).ok()
}

/// The edits that make the audition rows the file's, after the patches and stages `out` brings and
/// takes away. A row that names one the workspace will not have goes nowhere, never to the show's
/// output, as when a show without that patch is opened. How many went nowhere so.
fn audition(workspace: &Workspace, file: &File, out: &mut Vec<Command>) -> usize {
    let rows = file.settings.get("audition").and_then(Value::as_object);
    let mut then = workspace.clone();
    for command in out.iter() {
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
        let setting = WorkspaceSetting::Audition { row };
        out.push(Command::SetWorkspaceSetting { setting });
    }
    missing
}

/// The workspace edits a `settings` entry makes, or `None` when it is of the wrong form.
fn setting(key: &str, value: &Value) -> Option<Vec<Command>> {
    let put = |setting: WorkspaceSetting| Command::SetWorkspaceSetting { setting };
    let typed = |key: &str, value: &Value| -> Option<WorkspaceSetting> {
        let mut object = Map::new();
        object.insert("type".into(), Value::from(key));
        object.insert("value".into(), value.clone());
        serde_json::from_value(Value::Object(object)).ok()
    };
    match key {
        "hotkeys" => typed(key, &whole_key_map(value)?).map(|s| vec![put(s)]),
        "osc_controls" => {
            let controls: openlab_core::OscControls = serde_json::from_value(value.clone()).ok()?;
            Some(
                OscControlAction::ALL
                    .into_iter()
                    .map(|action| {
                        put(WorkspaceSetting::OscControl {
                            action,
                            address: controls.get(action).map(str::to_owned),
                        })
                    })
                    .collect(),
            )
        }
        "cue_templates" => {
            let templates: BTreeMap<String, openlab_core::Cue> =
                serde_json::from_value(value.clone()).ok()?;
            let kinds = crate::ui::actions::toolbox(&[]);
            Some(
                kinds
                    .into_iter()
                    .map(|kind| Command::SetCueTemplate {
                        kind: kind.to_owned(),
                        template: templates.get(kind).cloned().map(Box::new),
                    })
                    .collect(),
            )
        }
        "osc_access" => {
            let access: openlab_core::OscAccess = serde_json::from_value(value.clone()).ok()?;
            (access.passcodes.len() <= 16).then_some(())?;
            // Taken apart when applied: it replaces the table.
            Some(vec![Command::SetOscRights {
                target: OscRightsTarget::NoPasscode,
                rights: access.no_passcode,
            }])
        }
        _ => typed(key, value).map(|s| vec![put(s)]),
    }
}

/// The edits importing these groups of the file makes to the workspace, in one step, the requests
/// for this machine after it, and how many audition rows name what the workspace does not have.
pub fn commands(
    workspace: &Workspace,
    file: &File,
    ticked: &HashSet<Group>,
) -> (Vec<Command>, Vec<Request>, usize) {
    let mut out = Vec::new();
    let mut after = Vec::new();
    let take = |out: &mut Vec<Command>, keys: &[&str]| {
        for key in keys {
            if let Some(value) = file.settings.get(*key) {
                out.extend(setting(key, value).unwrap_or_default());
            }
        }
    };
    if ticked.contains(&Group::General) {
        take(&mut out, &GENERAL);
    }
    if ticked.contains(&Group::Keys) {
        take(&mut out, &["hotkeys"]);
    }
    if ticked.contains(&Group::OscControls) {
        take(&mut out, &["osc_controls"]);
    }
    if ticked.contains(&Group::Templates) {
        take(&mut out, &["cue_templates"]);
    }
    if ticked.contains(&Group::Audio) {
        take(&mut out, &["output_max_db", "output_min_db"]);
        if let Some(patches) = &file.patches {
            audio(workspace, patches, &mut out);
            for patch in patches {
                if let Some(mapping) = file.patch_mappings.get(&patch.id.0.to_string()) {
                    after.push(Request::StorePatchMapping {
                        patch: patch.id,
                        mapping: mapping.clone(),
                    });
                }
            }
        }
    }
    if ticked.contains(&Group::Network)
        && let Some(patches) = &file.network_patches
    {
        network(workspace, patches, &mut out);
    }
    if ticked.contains(&Group::Video) {
        video(workspace, file, &mut out);
        for route in file.routes.iter().flatten() {
            if let Some(choice) = file.route_displays.get(&route.id.0.to_string()) {
                after.push(Request::StoreRouteDisplay {
                    route: route.id,
                    choice: choice.clone(),
                });
            }
        }
    }
    if ticked.contains(&Group::Osc) {
        osc(workspace, file, &mut out);
    }
    // Last: its rows name the patches and stages brought in above.
    let missing = if ticked.contains(&Group::Audition) {
        audition(workspace, file, &mut out)
    } else {
        0
    };
    (out, after, missing)
}

fn kinds(workspace: &Workspace) -> Vec<&CueKind> {
    let mut out = Vec::new();
    fn walk<'w>(cues: &'w [openlab_core::Cue], out: &mut Vec<&'w CueKind>) {
        for cue in cues {
            out.push(&cue.kind);
            if let CueKind::Group { children, .. } = &cue.kind {
                walk(children, out);
            }
        }
    }
    for list in &workspace.cue_lists {
        walk(&list.cues, &mut out);
    }
    out
}

fn audio(workspace: &Workspace, patches: &[OutputPatch], out: &mut Vec<Command>) {
    let used: Vec<_> = kinds(workspace)
        .iter()
        .filter_map(|k| k.sound_patch())
        .collect();
    for old in &workspace.patches {
        if !patches.iter().any(|p| p.id == old.id) && !used.contains(&old.id) {
            out.push(Command::RemovePatch {
                id: old.id,
                even_if_used: false,
            });
        }
    }
    for patch in patches {
        if !workspace.patches.iter().any(|p| p.id == patch.id) {
            out.push(Command::AddPatch {
                index: usize::MAX,
                patch: patch.clone(),
            });
            continue;
        }
        let id = patch.id;
        let mut put = |property| out.push(Command::SetPatchProperty { id, property });
        put(PatchProperty::Name {
            value: patch.name.clone(),
        });
        put(PatchProperty::MasterDb {
            value: patch.master_db,
        });
        put(PatchProperty::Outputs {
            value: patch.outputs.clone(),
        });
        put(PatchProperty::Crosspoints {
            value: patch.crosspoints.clone(),
        });
        put(PatchProperty::DeviceOutputs {
            value: patch.device_outputs.clone(),
        });
    }
}

fn network(workspace: &Workspace, patches: &[NetworkPatch], out: &mut Vec<Command>) {
    let used: Vec<_> = kinds(workspace)
        .iter()
        .filter_map(|k| match k {
            CueKind::Network { destination, .. } => Some(*destination),
            _ => None,
        })
        .collect();
    for old in &workspace.network_patches {
        if !patches.iter().any(|p| p.id == old.id) && !used.contains(&old.id) {
            out.push(Command::RemoveNetworkPatch {
                id: old.id,
                even_if_used: false,
            });
        }
    }
    for patch in patches {
        if !workspace.network_patches.iter().any(|p| p.id == patch.id) {
            out.push(Command::AddNetworkPatch {
                index: usize::MAX,
                patch: patch.clone(),
            });
            continue;
        }
        let id = patch.id;
        for property in [
            NetworkPatchProperty::Name {
                value: patch.name.clone(),
            },
            NetworkPatchProperty::Host {
                value: patch.host.clone(),
            },
            NetworkPatchProperty::Port { value: patch.port },
            NetworkPatchProperty::Protocol {
                value: patch.protocol,
            },
            NetworkPatchProperty::Interface {
                value: patch.interface.clone(),
            },
        ] {
            out.push(Command::SetNetworkPatchProperty { id, property });
        }
    }
}

fn video(workspace: &Workspace, file: &File, out: &mut Vec<Command>) {
    if let Some(routes) = &file.routes {
        for old in &workspace.routes {
            if !routes.iter().any(|r| r.id == old.id) {
                out.push(Command::RemoveRoute { id: old.id });
            }
        }
        for route in routes {
            if !workspace.routes.iter().any(|r| r.id == route.id) {
                out.push(Command::AddRoute {
                    index: usize::MAX,
                    route: route.clone(),
                    regions: Vec::new(),
                });
                continue;
            }
            let id = route.id;
            for property in [
                RouteProperty::Name {
                    value: route.name.clone(),
                },
                RouteProperty::Size {
                    width: route.width,
                    height: route.height,
                },
                RouteProperty::Rotation {
                    value: route.rotation,
                },
                RouteProperty::Scaling {
                    value: route.scaling,
                },
                RouteProperty::RearProjection {
                    value: route.rear_projection,
                },
                RouteProperty::GuideColour {
                    value: route.guide_colour,
                },
                RouteProperty::WarpKind { value: route.warp },
            ] {
                out.push(Command::SetRouteProperty { id, property });
            }
        }
    }
    let Some(stages) = &file.stages else { return };
    let used: Vec<_> = kinds(workspace)
        .iter()
        .filter_map(|k| match k {
            CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => *stage,
            _ => None,
        })
        .collect();
    for old in &workspace.stages {
        if !stages.iter().any(|s| s.id == old.id) && !used.contains(&old.id) {
            out.push(Command::RemoveStage { id: old.id });
        }
    }
    for stage in stages {
        if !workspace.stages.iter().any(|s| s.id == stage.id) {
            out.push(Command::AddStage {
                index: usize::MAX,
                stage: stage.clone(),
            });
            continue;
        }
        let id = stage.id;
        for property in [
            StageProperty::Name {
                value: stage.name.clone(),
            },
            StageProperty::Size {
                width: stage.width,
                height: stage.height,
                regions: Some(stage.regions.clone()),
            },
            StageProperty::KeepBlack {
                value: stage.keep_black,
            },
            StageProperty::Layer { value: stage.layer },
            StageProperty::BlendGamma {
                value: stage.blend_gamma,
            },
        ] {
            out.push(Command::SetStageProperty { id, property });
        }
    }
}

fn osc(workspace: &Workspace, file: &File, out: &mut Vec<Command>) {
    let put = |out: &mut Vec<Command>, setting| out.push(Command::SetWorkspaceSetting { setting });
    let get = |key: &str| file.settings.get(key);
    if let Some(value) = get("osc_enabled").and_then(Value::as_bool) {
        put(out, WorkspaceSetting::OscEnabled { value });
    }
    let port = get("osc_port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok());
    let text = get("osc_text_port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok());
    // The plain-text port moves first when the new OSC port is the one it has now.
    let text_first = port == Some(workspace.settings.osc_text_port);
    if text_first && let Some(value) = text {
        put(out, WorkspaceSetting::OscTextPort { value });
    }
    if let Some(value) = port {
        put(out, WorkspaceSetting::OscPort { value });
    }
    if !text_first && let Some(value) = text {
        put(out, WorkspaceSetting::OscTextPort { value });
    }
    let access: Option<openlab_core::OscAccess> =
        get("osc_access").and_then(|v| serde_json::from_value(v.clone()).ok());
    if let Some(access) = access {
        for old in &workspace.settings.osc_access.passcodes {
            out.push(Command::RemoveOscPasscode {
                passcode: old.passcode.clone(),
            });
        }
        for (index, row) in access.passcodes.iter().enumerate() {
            out.push(Command::AddOscPasscode {
                index,
                passcode: row.passcode.clone(),
                rights: row.rights.consistent(),
            });
        }
        out.push(Command::SetOscRights {
            target: OscRightsTarget::NoPasscode,
            rights: access.no_passcode.consistent(),
        });
    }
    let _ = OscRights::NONE;
}

/// Takes in a settings file read or written beside the window.
pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    poll(ctx, &mut view.win.settings);
}

/// Words drawn on the sheet, read out as a label.
fn said(ui: &Ui, rect: Rect, text: &str) {
    let id = ui.make_persistent_id(("import sheet words", text));
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// The Import sheet over the settings window, as the macOS app's: what the file holds, a box
/// each with what it includes, what was left out of the file, Cancel and Import. Nothing is
/// ticked at first. While it is up the window behind it takes no clicks.
pub fn sheet(ui: &mut Ui, view: &mut View<'_>, whole: Rect) {
    // Under the sheet: a click anywhere else in the window does nothing.
    let _ = ui.interact(
        whole,
        ui.make_persistent_id("import sheet blocker"),
        Sense::click_and_drag(),
    );
    let look = view.look;
    let Some(import) = view.win.settings.import.as_ref() else {
        return;
    };
    let groups: Vec<Group> = Group::ALL
        .into_iter()
        .filter(|g| import.file.has(*g))
        .collect();
    let warnings = import.file.warnings.clone();
    let width = SHEET_WIDTH;
    let inner = width - 2.0 * SHEET_INSET;
    let painter = ui.painter().clone();
    let font = |size: controls::Size| controls::font(size);
    let prompt = painter.layout(
        words::import_prompt(&import.source),
        font(controls::Size::Regular),
        look.label,
        inner,
    );
    let hint = painter.layout(
        words::IMPORT_KEYS.to_owned(),
        font(controls::Size::Small),
        look.label_dim,
        inner,
    );
    let warn = (!warnings.is_empty()).then(|| {
        let mut job = egui::text::LayoutJob::simple(
            format!("{}\n{}", words::LEFT_OUT, warnings.join("\n")),
            font(controls::Size::Small),
            look.orange,
            inner,
        );
        job.wrap.max_rows = 6;
        painter.layout_job(job)
    });
    let rows = groups.len().clamp(1, 5) as f32;
    let table_h = rows * SHEET_ROW + 4.0;
    let mut height = SHEET_INSET
        + prompt.size().y
        + SHEET_GAP
        + hint.size().y
        + SHEET_GAP
        + table_h
        + SHEET_GAP
        + controls::Size::Regular.height()
        + SHEET_INSET;
    if let Some(warn) = &warn {
        height += warn.size().y + SHEET_GAP;
    }
    let rect = Rect::from_min_size(
        pos2(whole.center().x - width / 2.0, whole.top()),
        vec2(width, height),
    );
    // A sheet: the window's own colour a step lighter, rounded at its foot, a shadow under it.
    let shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if look.dark { 140 } else { 60 }),
    };
    painter.add(shadow.as_shape(rect, controls::rounded(10.0)));
    let fill = if look.dark {
        Color32::from_gray(40)
    } else {
        Color32::from_gray(246)
    };
    painter.rect(
        rect,
        controls::rounded(10.0),
        fill,
        Stroke::new(1.0, look.line),
        StrokeKind::Inside,
    );
    let mut y = rect.top() + SHEET_INSET;
    let left = rect.left() + SHEET_INSET;
    let prompt_text = words::import_prompt(&import.source);
    said(
        ui,
        Rect::from_min_size(pos2(left, y), prompt.size()),
        &prompt_text,
    );
    painter.galley(pos2(left, y), prompt.clone(), look.label);
    y += prompt.size().y + SHEET_GAP;
    said(
        ui,
        Rect::from_min_size(pos2(left, y), hint.size()),
        words::IMPORT_KEYS,
    );
    painter.galley(pos2(left, y), hint.clone(), look.label_dim);
    y += hint.size().y + SHEET_GAP;
    let table = Rect::from_min_size(pos2(left, y), vec2(inner, table_h));
    painter.rect_stroke(table, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let mut toggled = None;
    let mut list = super::part(ui, table.shrink(2.0), whole);
    ScrollArea::vertical()
        .id_salt("import groups")
        .auto_shrink(false)
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for (i, group) in groups.iter().enumerate() {
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), SHEET_ROW), Sense::hover());
                ui.painter()
                    .rect_filled(row, 0, controls::row_fill(&look, i, false, true));
                let on = view
                    .win
                    .settings
                    .import
                    .as_ref()
                    .is_some_and(|im| im.ticked.contains(group));
                let tick = if on {
                    controls::Tick::On
                } else {
                    controls::Tick::Off
                };
                let has_note = words::includes(*group).is_some();
                let top = if has_note {
                    row.top() + 6.0
                } else {
                    row.center().y - 8.0
                };
                let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                    pos2(row.left() + 4.0, top),
                    pos2(row.right() - 4.0, row.bottom()),
                )));
                if controls::check(
                    &mut cell,
                    tick,
                    words::group(*group),
                    controls::Size::Regular,
                )
                .clicked()
                {
                    toggled = Some(*group);
                }
                if let Some(note) = words::includes(*group) {
                    let galley = controls::truncated(
                        ui,
                        note,
                        controls::Size::Small,
                        row.width() - 8.0,
                        look.label_dim,
                    );
                    ui.painter()
                        .galley(pos2(row.left() + 4.0, top + 18.0), galley, look.label_dim);
                }
            }
        });
    y += table_h + SHEET_GAP;
    if let Some(warn) = warn {
        let h = warn.size().y;
        painter.galley(pos2(left, y), warn, look.orange);
        y += h + SHEET_GAP;
    }
    let mut cancel = false;
    let mut go = false;
    let mut buttons = super::part(
        ui,
        Rect::from_min_size(pos2(left, y), vec2(inner, controls::Size::Regular.height())),
        whole,
    );
    let any = view
        .win
        .settings
        .import
        .as_ref()
        .is_some_and(|i| !i.ticked.is_empty());
    buttons.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        go = ui
            .add_enabled_ui(any, |ui| {
                Button::new(words::IMPORT_GO).default_button(true).show(ui)
            })
            .inner
            .clicked();
        cancel = Button::new(words::CANCEL).show(ui).clicked();
    });
    let (enter, escape) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::Enter),
            i.key_pressed(egui::Key::Escape),
        )
    });
    go |= any && enter;
    cancel |= escape;
    if let Some(group) = toggled
        && let Some(import) = view.win.settings.import.as_mut()
        && !import.ticked.remove(&group)
    {
        import.ticked.insert(group);
    }
    if go && let Some(import) = view.win.settings.import.take() {
        let workspace = view.doc.store.workspace();
        let (mut commands, after, missing) = commands(workspace, &import.file, &import.ticked);
        let left: usize = (commands.iter_mut())
            .map(|command| beside_cues(workspace, command))
            .sum();
        let commands = place_at_end(workspace, commands);
        if !commands.is_empty() {
            let command = Command::Transaction { commands };
            let notes: Vec<String> = [
                (left > 0).then(|| words::keys_left(left)),
                (missing > 0).then(|| words::auditions_silenced(missing)),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !notes.is_empty() {
                // Said once the edit is taken.
                let then = Box::new(move |app: &mut App, key, answer: Answer| {
                    if let Some(window) = app.window_mut(key) {
                        window.settings.say(match answer {
                            Ok(_) => notes.join(" "),
                            Err(why) => crate::strings::failure(&why),
                        });
                    }
                });
                view.out.push(Do::SettingsThen(command, None, then));
            } else {
                super::set(view, command);
            }
        }
        for request in after {
            super::tell(view, request);
        }
        // At once, not as the page is next drawn: that clears its line, and an answer to the edit may
        // have written there by then.
        view.win.settings.clear_line();
        super::ask_for(view, view.win.settings_page);
        return;
    }
    if cancel {
        view.win.settings.import = None;
    }
}

/// The sheet's size and spacing: the macOS app's.
const SHEET_WIDTH: f32 = 420.0;
const SHEET_INSET: f32 = 16.0;
const SHEET_GAP: f32 = 10.0;
const SHEET_ROW: f32 = 46.0;

fn json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// Adds land after what is there: the indices are worked out in order.
fn place_at_end(workspace: &Workspace, commands: Vec<Command>) -> Vec<Command> {
    let mut counts = [
        workspace.patches.len(),
        workspace.network_patches.len(),
        workspace.routes.len(),
        workspace.stages.len(),
    ];
    commands
        .into_iter()
        .map(|mut command| {
            match &mut command {
                Command::RemovePatch { .. } => counts[0] = counts[0].saturating_sub(1),
                Command::RemoveNetworkPatch { .. } => counts[1] = counts[1].saturating_sub(1),
                Command::RemoveRoute { .. } => counts[2] = counts[2].saturating_sub(1),
                Command::RemoveStage { .. } => counts[3] = counts[3].saturating_sub(1),
                Command::AddPatch { index, .. } => {
                    *index = counts[0];
                    counts[0] += 1;
                }
                Command::AddNetworkPatch { index, .. } => {
                    *index = counts[1];
                    counts[1] += 1;
                }
                Command::AddRoute { index, .. } => {
                    *index = counts[2];
                    counts[2] += 1;
                }
                Command::AddStage { index, .. } => {
                    *index = counts[3];
                    counts[3] += 1;
                }
                _ => {}
            }
            command
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_not_settings_is_refused_with_its_reason() {
        let too_large = vec![b' '; MAX_BYTES as usize + 1];
        assert_eq!(read(&too_large).err(), Some(words::FILE_TOO_LARGE));
        assert_eq!(read(b"[1, 2]").err(), Some(words::FILE_DAMAGED));
        assert_eq!(read(b"{\"settings\": {}}").err(), Some(words::FILE_DAMAGED));
        let newer = format!("{{\"{TAG}\": {}}}", VERSION + 1);
        assert_eq!(read(newer.as_bytes()).err(), Some(words::FILE_NEWER));
        let empty = format!("{{\"{TAG}\": {VERSION}, \"settings\": {{\"nonsense\": 1}}}}");
        assert_eq!(read(empty.as_bytes()).err(), Some(words::FILE_EMPTY));
    }

    #[test]
    fn what_is_unusable_is_left_out_and_said_and_the_rest_is_kept() {
        let text = format!(
            "{{\"{TAG}\": {VERSION}, \"settings\": {{\"min_go_interval\": \"soon\", \
             \"osc_port\": 53100}}, \"network_patches\": [{{\"bad\": true}}]}}"
        );
        let file = read(text.as_bytes()).unwrap();
        assert!(file.settings.contains_key("osc_port"));
        assert!(!file.settings.contains_key("min_go_interval"));
        assert_eq!(file.network_patches.as_ref().map(Vec::len), Some(0));
        assert_eq!(file.warnings.len(), 2);
    }
}
