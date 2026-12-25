// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-machine settings (WS-06, WS-07, AUD-21): what belongs to this computer and never travels
//! with a show file: the mapping of each workspace's logical patches to physical audio devices,
//! each device's buffer size, and the app preferences (autosave interval, log level, duplicate OSC interval). Text in, text out; the engine reads and writes
//! `<app-support>/openLab/settings.json`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::collab::{
    CollabAddress, CollabKey, CollabRights, NEW_GUEST_RIGHTS, RightsChange, computer_name_problem,
};
use crate::cue::MAX_CUE_OUTPUTS;
use crate::model::{OutputPatch, PatchId, RouteId, StageId, WorkspaceId};
use crate::stage_link::MonitorLayout;
use crate::template_name::check_template_name;
use crate::video::MAX_STAGES;

pub const SETTINGS_VERSION: u32 = 1;
/// Larger settings files are ignored.
pub const MAX_SETTINGS_BYTES: usize = 4 * 1024 * 1024;
/// Device channel numbers above this are refused; no interface has more.
pub const MAX_DEVICE_CHANNEL: u32 = 1023;
const MAX_DEVICE_NAME_BYTES: usize = 512;
const MAX_WORKSPACES: usize = 10_000;
/// The smallest buffer size, in frames, a device may be asked for (as QLab 5).
pub const MIN_BUFFER_FRAMES: u32 = 16;
/// The largest buffer size, in frames.
pub const MAX_BUFFER_FRAMES: u32 = 1024;
/// The buffer size of a device with none set.
pub const DEFAULT_BUFFER_FRAMES: u32 = 512;
/// Devices with a buffer size kept; more in a file are dropped.
const MAX_BUFFER_ENTRIES: usize = 256;

/// The autosave interval preference, in seconds (QLab 5, Preferences, General; manual pp.
/// 85-87, 99-102): the shortest, the longest and the default.
pub const MIN_AUTOSAVE_SECS: u32 = 5;
pub const MAX_AUTOSAVE_SECS: u32 = 600;
pub const DEFAULT_AUTOSAVE_SECS: u32 = 30;
/// The debug log level preference: 0 (the show log as it is) to 3 (the most detail).
pub const MAX_LOG_LEVEL: u8 = 3;
/// The duplicate OSC message window preference, in milliseconds (assumed range: the manual
/// names no limits). 0 drops nothing.
pub const MAX_DUPLICATE_OSC_MS: u32 = 1000;
pub const DEFAULT_DUPLICATE_OSC_MS: u32 = 100;

/// What a patch on the system output whose Mac has no default output device resolves to (a
/// device no layer lists, so it is missing).
pub const SYSTEM_OUTPUT: &str = "system output";

/// Where one patch plays on this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchMapping {
    /// The device's name as the device layer lists it; empty on the system output.
    pub device: String,
    /// Device channel (0-based) for each of the patch's first logical outputs, in order; outputs
    /// past the list have no device output of their own (a device with fewer outputs than the
    /// patch, as QLab 5 routes cue output n only where device output n exists). The patch's
    /// crosspoints may still send them anywhere.
    pub channels: Vec<u32>,
    /// Plays on the system output: whichever device the operating system's default output is,
    /// followed when it changes (QLab 5 manual p. 7), rather than on a named device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system: bool,
}

impl PatchMapping {
    /// The explicit "deliberately unmapped" entry: no device, no channels. Stored so
    /// the default mapping does not map the patch again.
    pub fn none() -> Self {
        Self {
            device: String::new(),
            channels: Vec::new(),
            system: false,
        }
    }

    /// Plays on the system output, output `i` of the patch on its channel `channels[i]`.
    pub fn system_output(channels: Vec<u32>) -> Self {
        Self {
            device: String::new(),
            channels,
            system: true,
        }
    }

    pub fn is_none(&self) -> bool {
        !self.system && self.device.is_empty() && self.channels.is_empty()
    }

    /// The device it plays on: the named one, or for the system output `system` (the default
    /// output device now, if there is one). `None` for a cleared entry.
    pub fn device_for<'a>(&'a self, system: Option<&'a str>) -> Option<&'a str> {
        if self.system {
            system
        } else if self.device.is_empty() {
            None
        } else {
            Some(&self.device)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMachineSettings {
    /// Keyed by patch id (lower-case hyphenated UUID).
    #[serde(default)]
    pub patches: BTreeMap<String, PatchMapping>,
    /// Which display each output route is shown on (VID-01), keyed by route id. A route with no
    /// entry has no display on this machine.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<String, DisplayChoice>,
    /// Where each stage's monitor window was last put and whether it floats, keyed by stage id:
    /// it opens there next time (QLab 5 manual p. 157: monitors are windows).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub monitors: BTreeMap<String, MonitorLayout>,
    /// The workspace is shared with other computers from this machine (NET-06). None: it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<ShowSharing>,
}

/// The display one output route is shown on, on this machine. The name and pixel size are what
/// the display was when it was chosen, so the operator can tell which display a missing one was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayChoice {
    /// The display's id as the stage host lists it (on macOS its UUID).
    pub display: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// One part of the display (a splitter's output) rather than the whole of it; `None`: the
    /// whole display. `width` and `height` are the whole display's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<crate::video::Partial>,
}

/// Why `mapping` cannot be stored.
fn display_choice_problem(mapping: &DisplayChoice) -> Option<&'static str> {
    let text_ok = |t: &str| {
        !t.is_empty() && t.len() <= MAX_DEVICE_NAME_BYTES && !t.chars().any(char::is_control)
    };
    if !text_ok(&mapping.display) || !text_ok(&mapping.name) {
        return Some("invalid display id or name");
    }
    if !crate::video::side_ok(mapping.width) || !crate::video::side_ok(mapping.height) {
        return Some("display size out of range");
    }
    mapping
        .partial
        .as_ref()
        .and_then(crate::video::Partial::problem)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSettings {
    pub settings_version: u32,
    /// Seconds a workspace must stay unedited before it is autosaved (NFR-05), the same for
    /// every open workspace: [`MIN_AUTOSAVE_SECS`] to [`MAX_AUTOSAVE_SECS`].
    #[serde(default = "default_autosave_secs")]
    pub autosave_interval: u32,
    /// How much the show log says about what the engine does: 0 (the default) to
    /// [`MAX_LOG_LEVEL`]. Read at start and changed while running.
    #[serde(default)]
    pub log_level: u8,
    /// An identical OSC message from the same peer closer than this many milliseconds to the
    /// last is dropped (0 to [`MAX_DUPLICATE_OSC_MS`]).
    #[serde(default = "default_duplicate_osc_ms")]
    pub duplicate_osc_ms: u32,
    /// The output device the engine opens at start, by the name `list_devices` gives
    /// (`set_output_device`). None: the system default device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,
    /// The template `new` copies, by name; none: the built-in blank workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<String>,
    /// Frames per callback asked of each output device, by name ([`MIN_BUFFER_FRAMES`] to
    /// [`MAX_BUFFER_FRAMES`]); a device not here is asked for [`DEFAULT_BUFFER_FRAMES`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buffer_frames: BTreeMap<String, u32>,
    /// Keyed by workspace id (lower-case hyphenated UUID).
    #[serde(default)]
    pub workspaces: BTreeMap<String, WorkspaceMachineSettings>,
    /// The computers that may join shows shared here, and those whose shows this one has joined
    /// (NET-06). Never in a show file: opening one admits nobody.
    #[serde(default, skip_serializing_if = "CollabSettings::is_empty")]
    pub collaboration: CollabSettings,
    /// Keys this version does not know, kept so a rewrite (the engine adds default mappings)
    /// does not drop what a newer or older build wrote.
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_autosave_secs() -> u32 {
    DEFAULT_AUTOSAVE_SECS
}

fn default_duplicate_osc_ms() -> u32 {
    DEFAULT_DUPLICATE_OSC_MS
}

impl Default for MachineSettings {
    fn default() -> Self {
        Self {
            settings_version: SETTINGS_VERSION,
            autosave_interval: DEFAULT_AUTOSAVE_SECS,
            log_level: 0,
            duplicate_osc_ms: DEFAULT_DUPLICATE_OSC_MS,
            output_device: None,
            default_template: None,
            buffer_frames: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            collaboration: CollabSettings::default(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedSettings {
    pub settings: MachineSettings,
    /// Why anything was replaced by defaults or dropped; empty for a clean file.
    pub warnings: Vec<String>,
}

/// Parses a settings file. Never fails: unreadable content gives the defaults and a warning,
/// invalid entries are dropped with a warning, out-of-range values are clamped.
pub fn load_settings(text: &str) -> LoadedSettings {
    let defaults = |warning: String| LoadedSettings {
        settings: MachineSettings::default(),
        warnings: vec![warning],
    };
    if text.len() > MAX_SETTINGS_BYTES {
        return defaults(format!(
            "settings file is {} bytes; the limit is {MAX_SETTINGS_BYTES}; using defaults",
            text.len()
        ));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let unreadable = |error: serde_json::Error| {
        defaults(format!(
            "settings file is unreadable ({error}); using defaults"
        ))
    };
    let mut value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => return unreadable(error),
    };
    // A wrong-typed device choice drops only itself: the mappings beside it are the operator's.
    let mut warnings = Vec::new();
    if let Some(object) = value.as_object_mut()
        && object
            .get("output_device")
            .is_some_and(|v| !v.is_string() && !v.is_null())
    {
        object.remove("output_device");
        warnings.push("output device is not a name; using the system default".to_owned());
    }
    // And a default template that is not a name a template can have.
    if let Some(object) = value.as_object_mut()
        && object
            .get("default_template")
            .is_some_and(|v| match v.as_str() {
                Some(name) => check_template_name(name).is_err(),
                None => !v.is_null(),
            })
    {
        object.remove("default_template");
        warnings.push("the default template is not a template name; using Blank".to_owned());
    }
    // Likewise a preference that is not a number in its range drops only itself.
    for (key, lo, hi, what) in [
        (
            "autosave_interval",
            u64::from(MIN_AUTOSAVE_SECS),
            u64::from(MAX_AUTOSAVE_SECS),
            "autosave interval",
        ),
        ("log_level", 0, u64::from(MAX_LOG_LEVEL), "log level"),
        (
            "duplicate_osc_ms",
            0,
            u64::from(MAX_DUPLICATE_OSC_MS),
            "duplicate OSC interval",
        ),
    ] {
        if let Some(object) = value.as_object_mut()
            && object
                .get(key)
                .is_some_and(|v| !v.as_u64().is_some_and(|n| (lo..=hi).contains(&n)))
        {
            object.remove(key);
            warnings.push(format!(
                "the {what} is not a number from {lo} to {hi}; using the default"
            ));
        }
    }
    // Likewise a buffer size that is not a frame count drops only itself.
    if let Some(sizes) = value
        .as_object_mut()
        .and_then(|o| o.get_mut("buffer_frames"))
    {
        match sizes.as_object_mut() {
            Some(sizes) => sizes.retain(|device, frames| {
                let ok = frames.as_u64().is_some_and(|f| u32::try_from(f).is_ok());
                if !ok {
                    warnings.push(format!(
                        "buffer size of \"{device}\" is not a frame count; using {DEFAULT_BUFFER_FRAMES}"
                    ));
                }
                ok
            }),
            None => {
                *sizes = serde_json::Value::Object(serde_json::Map::new());
                warnings.push(format!(
                    "buffer sizes are not a list of devices; using {DEFAULT_BUFFER_FRAMES} frames"
                ));
            }
        }
    }
    let collaboration = take_collaboration(&mut value, &mut warnings);
    let mut settings: MachineSettings = match serde_json::from_value(value) {
        Ok(settings) => settings,
        Err(error) => return unreadable(error),
    };
    settings.collaboration = collaboration;
    if settings.settings_version > SETTINGS_VERSION {
        return defaults(format!(
            "settings file version {} is newer than this openLab supports ({SETTINGS_VERSION}); using defaults",
            settings.settings_version
        ));
    }
    sanitise(&mut settings, &mut warnings);
    LoadedSettings { settings, warnings }
}

fn sanitise(settings: &mut MachineSettings, warnings: &mut Vec<String>) {
    settings.settings_version = SETTINGS_VERSION;
    // Written by an earlier build; recent files are app-side now (WS-08).
    settings.extra.remove("recent_files");
    // Backups and the OSC ports are per workspace now, in the show file.
    settings.extra.remove("backup_keep");
    settings.extra.remove("osc_port");
    settings.extra.remove("osc_text_port");
    if settings
        .output_device
        .as_ref()
        .is_some_and(|d| d.is_empty() || d.len() > MAX_DEVICE_NAME_BYTES)
    {
        warnings.push("output device name is invalid; using the system default".into());
        settings.output_device = None;
    }
    let sizes = std::mem::take(&mut settings.buffer_frames);
    for (device, frames) in sizes {
        if settings.buffer_frames.len() >= MAX_BUFFER_ENTRIES {
            warnings.push(format!(
                "buffer sizes for more than {MAX_BUFFER_ENTRIES} devices; the extra ones were dropped"
            ));
            break;
        }
        match buffer_problem(&device, frames) {
            Some(reason) => warnings.push(format!(
                "buffer size of \"{device}\": {reason}; using {DEFAULT_BUFFER_FRAMES}"
            )),
            None => {
                settings.buffer_frames.insert(device, frames);
            }
        }
    }
    if settings.workspaces.len() > MAX_WORKSPACES {
        warnings.push(format!(
            "settings for more than {MAX_WORKSPACES} workspaces; the extra ones were dropped"
        ));
        let first_extra = settings.workspaces.keys().nth(MAX_WORKSPACES).cloned();
        if let Some(key) = first_extra {
            settings.workspaces.split_off(&key);
        }
    }
    // Keys are rebuilt in the one spelling lookups use (lower-case, hyphenated).
    let mut workspaces = BTreeMap::new();
    for (workspace, machine) in std::mem::take(&mut settings.workspaces) {
        let Ok(workspace_id) = Uuid::parse_str(&workspace) else {
            warnings.push(format!(
                "settings for \"{workspace}\" dropped: not a workspace id"
            ));
            continue;
        };
        let mut patches = BTreeMap::new();
        for (patch, mapping) in machine.patches {
            if let Some(reason) = mapping_problem(&patch, &mapping) {
                warnings.push(format!(
                    "workspace {workspace}, patch {patch}: {reason}; mapping dropped"
                ));
            } else if let Ok(patch_id) = Uuid::parse_str(&patch) {
                patches.entry(patch_id.to_string()).or_insert(mapping);
            }
        }
        let mut routes = BTreeMap::new();
        for (route, mapping) in machine.routes {
            let reason = match Uuid::parse_str(&route) {
                Err(_) => Some("not an output route id"),
                Ok(_) => display_choice_problem(&mapping),
            };
            if let Some(reason) = reason {
                warnings.push(format!(
                    "workspace {workspace}, output route {route}: {reason}; display choice dropped"
                ));
            } else if let Ok(route_id) = Uuid::parse_str(&route) {
                routes.entry(route_id.to_string()).or_insert(mapping);
            }
        }
        let mut monitors = BTreeMap::new();
        for (stage, layout) in machine.monitors {
            let reason = match Uuid::parse_str(&stage) {
                Err(_) => Some("not a stage id"),
                Ok(_) if !layout.ok() => Some("monitor position out of range"),
                Ok(_) if monitors.len() >= MAX_STAGES => Some("too many monitors"),
                Ok(_) => None,
            };
            if let Some(reason) = reason {
                warnings.push(format!(
                    "workspace {workspace}, stage {stage}: {reason}; monitor position dropped"
                ));
            } else if let Ok(stage_id) = Uuid::parse_str(&stage) {
                monitors.entry(stage_id.to_string()).or_insert(layout);
            }
        }
        workspaces
            .entry(workspace_id.to_string())
            .or_insert(WorkspaceMachineSettings {
                patches,
                routes,
                monitors,
                sharing: machine.sharing,
            });
    }
    settings.workspaces = workspaces;
}

/// Why `frames` cannot be device `device`'s buffer size.
fn buffer_problem(device: &str, frames: u32) -> Option<String> {
    if device.is_empty() || device.len() > MAX_DEVICE_NAME_BYTES {
        return Some("invalid device name".into());
    }
    if !(MIN_BUFFER_FRAMES..=MAX_BUFFER_FRAMES).contains(&frames) {
        return Some(format!(
            "{frames} frames is outside {MIN_BUFFER_FRAMES} to {MAX_BUFFER_FRAMES}"
        ));
    }
    None
}

fn mapping_problem(patch: &str, mapping: &PatchMapping) -> Option<String> {
    if Uuid::parse_str(patch).is_err() {
        return Some("not a patch id".into());
    }
    if mapping.is_none() {
        return None;
    }
    if mapping.system {
        if !mapping.device.is_empty() {
            return Some("a device name with the system output".into());
        }
    } else if mapping.device.is_empty() || mapping.device.len() > MAX_DEVICE_NAME_BYTES {
        return Some("invalid device name".into());
    }
    if mapping.channels.is_empty() || mapping.channels.len() > MAX_CUE_OUTPUTS as usize {
        return Some("wrong number of channels".into());
    }
    if mapping.channels.iter().any(|&c| c > MAX_DEVICE_CHANNEL) {
        return Some("device channel out of range".into());
    }
    None
}

/// Serialises settings (pretty-printed, trailing newline).
pub fn save_settings(settings: &MachineSettings) -> Result<String, serde_json::Error> {
    let mut text = serde_json::to_string_pretty(settings)?;
    text.push('\n');
    Ok(text)
}

impl MachineSettings {
    /// Where `patch` plays; `None` for a patch with no entry and for one the operator cleared.
    pub fn patch_mapping(&self, workspace: WorkspaceId, patch: PatchId) -> Option<&PatchMapping> {
        self.patch_entry(workspace, patch)
            .filter(|mapping| !mapping.is_none())
    }

    /// The stored entry, a cleared one included: the default mapping leaves a patch that has
    /// any entry alone.
    pub fn patch_entry(&self, workspace: WorkspaceId, patch: PatchId) -> Option<&PatchMapping> {
        self.workspaces
            .get(&workspace.to_string())?
            .patches
            .get(&patch.to_string())
    }

    /// Sets the autosave interval in seconds. Refuses a value outside
    /// [`MIN_AUTOSAVE_SECS`]..=[`MAX_AUTOSAVE_SECS`], naming the range, and changes nothing.
    pub fn set_autosave_interval(&mut self, secs: u32) -> Result<(), String> {
        if !(MIN_AUTOSAVE_SECS..=MAX_AUTOSAVE_SECS).contains(&secs) {
            return Err(format!(
                "the autosave interval is from {MIN_AUTOSAVE_SECS} to {MAX_AUTOSAVE_SECS} seconds"
            ));
        }
        self.autosave_interval = secs;
        Ok(())
    }

    /// Sets the debug log level. Refuses a level above [`MAX_LOG_LEVEL`] and changes nothing.
    pub fn set_log_level(&mut self, level: u8) -> Result<(), String> {
        if level > MAX_LOG_LEVEL {
            return Err(format!("the log level is from 0 to {MAX_LOG_LEVEL}"));
        }
        self.log_level = level;
        Ok(())
    }

    /// Sets the duplicate OSC window in milliseconds. Refuses more than
    /// [`MAX_DUPLICATE_OSC_MS`] and changes nothing.
    pub fn set_duplicate_osc_ms(&mut self, ms: u32) -> Result<(), String> {
        if ms > MAX_DUPLICATE_OSC_MS {
            return Err(format!(
                "the duplicate message interval is from 0 to {MAX_DUPLICATE_OSC_MS} milliseconds"
            ));
        }
        self.duplicate_osc_ms = ms;
        Ok(())
    }

    /// Chooses the output device the engine opens at its next start; `None` goes back to the
    /// system default. Refuses a name no device layer could list and changes nothing.
    pub fn set_output_device(&mut self, device: Option<String>) -> Result<(), String> {
        if let Some(name) = &device
            && (name.is_empty() || name.len() > MAX_DEVICE_NAME_BYTES)
        {
            return Err("invalid device name".into());
        }
        self.output_device = device;
        Ok(())
    }

    /// Chooses the template `new` copies; `None` is Blank. Refuses a name no template can
    /// have and changes nothing.
    pub fn set_default_template(&mut self, name: Option<&str>) -> Result<(), &'static str> {
        self.default_template = name.map(check_template_name).transpose()?;
        Ok(())
    }

    /// Gives workspace `to` what this machine keeps for workspace `from` (patch mappings,
    /// route displays, monitor windows), replacing what it had. Nothing kept for `from`: `to`
    /// is left with nothing either. False when the file keeps no more workspaces. Never that
    /// `from` is shared with other computers: only its operator shares a workspace.
    pub fn copy_workspace(&mut self, from: WorkspaceId, to: WorkspaceId) -> bool {
        match self.workspaces.get(&from.to_string()).cloned() {
            Some(mut entry) => {
                entry.sharing = None;
                let key = to.to_string();
                if !self.workspaces.contains_key(&key) && self.workspaces.len() >= MAX_WORKSPACES {
                    return false;
                }
                self.workspaces.insert(key, entry);
            }
            None => {
                self.workspaces.remove(&to.to_string());
            }
        }
        true
    }

    /// Records where `patch` plays on this machine. Refuses an invalid mapping and changes
    /// nothing.
    pub fn set_patch_mapping(
        &mut self,
        workspace: WorkspaceId,
        patch: PatchId,
        mapping: PatchMapping,
    ) -> Result<(), String> {
        if let Some(reason) = mapping_problem(&patch.to_string(), &mapping) {
            return Err(reason);
        }
        self.workspaces
            .entry(workspace.to_string())
            .or_default()
            .patches
            .insert(patch.to_string(), mapping);
        Ok(())
    }

    /// The buffer size, in frames, device `device` is asked for.
    pub fn buffer_frames_for(&self, device: &str) -> u32 {
        self.buffer_frames
            .get(device)
            .copied()
            .unwrap_or(DEFAULT_BUFFER_FRAMES)
    }

    /// Sets device `device`'s buffer size. Refuses a size outside [`MIN_BUFFER_FRAMES`] to
    /// [`MAX_BUFFER_FRAMES`], an invalid name, or a new device beyond the entries kept, and
    /// changes nothing.
    pub fn set_buffer_frames(&mut self, device: &str, frames: u32) -> Result<(), String> {
        if let Some(reason) = buffer_problem(device, frames) {
            return Err(reason);
        }
        if !self.buffer_frames.contains_key(device)
            && self.buffer_frames.len() >= MAX_BUFFER_ENTRIES
        {
            return Err(format!(
                "buffer sizes are kept for at most {MAX_BUFFER_ENTRIES} devices"
            ));
        }
        self.buffer_frames.insert(device.to_owned(), frames);
        Ok(())
    }

    /// The display `route` is shown on, if one was chosen on this machine.
    pub fn route_display(&self, workspace: WorkspaceId, route: RouteId) -> Option<&DisplayChoice> {
        self.workspaces
            .get(&workspace.to_string())?
            .routes
            .get(&route.to_string())
    }

    /// Chooses the display `route` is shown on (`None`: none). Refuses an invalid choice and
    /// changes nothing.
    pub fn set_route_display(
        &mut self,
        workspace: WorkspaceId,
        route: RouteId,
        choice: Option<DisplayChoice>,
    ) -> Result<(), &'static str> {
        let key = route.to_string();
        match choice {
            Some(choice) => {
                if let Some(reason) = display_choice_problem(&choice) {
                    return Err(reason);
                }
                self.workspaces
                    .entry(workspace.to_string())
                    .or_default()
                    .routes
                    .insert(key, choice);
            }
            None => {
                if let Some(w) = self.workspaces.get_mut(&workspace.to_string()) {
                    w.routes.remove(&key);
                }
            }
        }
        Ok(())
    }

    /// Where `stage`'s monitor window was last put on this machine.
    pub fn monitor_layout(&self, workspace: WorkspaceId, stage: StageId) -> Option<MonitorLayout> {
        self.workspaces
            .get(&workspace.to_string())?
            .monitors
            .get(&stage.to_string())
            .copied()
    }

    /// Remembers where `stage`'s monitor window is. Refuses a layout out of range and changes
    /// nothing; past [`MAX_STAGES`] remembered, a new stage's is not kept.
    pub fn set_monitor_layout(
        &mut self,
        workspace: WorkspaceId,
        stage: StageId,
        layout: MonitorLayout,
    ) -> Result<(), &'static str> {
        if !layout.ok() {
            return Err("monitor position out of range");
        }
        let monitors = &mut self
            .workspaces
            .entry(workspace.to_string())
            .or_default()
            .monitors;
        let key = stage.to_string();
        if !monitors.contains_key(&key) && monitors.len() >= MAX_STAGES {
            return Err("too many monitors");
        }
        monitors.insert(key, layout);
        Ok(())
    }

    /// Stores "deliberately unmapped" for `patch` (an empty entry, [`PatchMapping::none`]).
    pub fn clear_patch_mapping(&mut self, workspace: WorkspaceId, patch: PatchId) {
        self.workspaces
            .entry(workspace.to_string())
            .or_default()
            .patches
            .insert(patch.to_string(), PatchMapping::none());
    }
}

// ---------------------------------------------------------------------------------------------
// Collaboration (NET-06)

/// Most computers kept that may join shows shared here; one more cannot join until another is
/// forgotten.
pub const MAX_COLLAB_GUESTS: usize = 64;
/// Most computers kept whose shows this one has joined; one more drops the one joined longest ago.
pub const MAX_COLLAB_HOSTS: usize = 32;

/// That a workspace is shared, and which file of it: another file with the same workspace id (a
/// copy of the show, or one made to look like it) is not shared by being opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowSharing {
    /// [`crate::path_hash`] of the show file; none: shared before it was first saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_hash: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabSettings {
    /// A computer that is new here and gave the right code is let in to watch without anybody
    /// being asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unasked: bool,
    /// The computers that have joined a show here, by key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub guests: BTreeMap<CollabKey, CollabGuest>,
    /// The computers whose shows this one has joined, the latest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<CollabHost>,
}

impl CollabSettings {
    fn is_empty(&self) -> bool {
        !self.unasked && self.guests.is_empty() && self.hosts.is_empty()
    }
}

/// A computer that may join shows shared here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabGuest {
    /// The name it gave itself.
    pub name: String,
    pub rights: CollabRights,
}

/// A computer whose show this one has joined: its key is checked at every later join.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabHost {
    pub key: CollabKey,
    pub name: String,
    /// Where it was reached last, as typed ([`CollabAddress`]).
    pub address: String,
}

fn guest_problem(guest: &CollabGuest) -> Option<&'static str> {
    if !guest.rights.is_consistent() {
        return Some("Edit and Control need View");
    }
    computer_name_problem(&guest.name)
}

fn host_entry_problem(host: &CollabHost) -> Option<&'static str> {
    if CollabAddress::parse(&host.address).is_none() {
        return Some("not an address");
    }
    computer_name_problem(&host.name)
}

/// Takes the collaboration settings out of a settings file's `value`. Whatever is damaged is
/// dropped by itself with a warning, so it admits nobody and shares nothing, and the device
/// mappings beside it stay.
fn take_collaboration(value: &mut serde_json::Value, warnings: &mut Vec<String>) -> CollabSettings {
    let mut settings = CollabSettings::default();
    let Some(object) = value.as_object_mut() else {
        return settings;
    };
    if let Some(workspaces) = object.get_mut("workspaces").and_then(|w| w.as_object_mut()) {
        for (id, workspace) in workspaces {
            let Some(workspace) = workspace.as_object_mut() else {
                continue;
            };
            let sharing = workspace.get("sharing").filter(|s| !s.is_null());
            if sharing.is_some_and(|s| !is_sharing(s)) {
                workspace.remove("sharing");
                warnings.push(format!(
                    "workspace {id}: sharing is damaged; the workspace is not shared"
                ));
            }
        }
    }
    let Some(mut collaboration) = object.remove("collaboration") else {
        return settings;
    };
    if !collaboration.is_object() && !collaboration.is_null() {
        warnings
            .push("the collaboration settings are damaged; every computer was forgotten".into());
    }
    // Damaged, or not said: ask.
    settings.unasked = collaboration.get("unasked") == Some(&serde_json::Value::Bool(true));
    let mut list = |key: &str| collaboration.get_mut(key).map(serde_json::Value::take);
    let (guests, hosts) = (list("guests"), list("hosts"));
    match guests {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(guests)) => {
            for (key, guest) in guests {
                let entry = CollabKey::try_from(key.clone())
                    .ok()
                    .zip(serde_json::from_value::<CollabGuest>(guest).ok())
                    .filter(|(_, guest)| guest_problem(guest).is_none());
                match entry {
                    Some((key, guest)) if settings.guests.len() < MAX_COLLAB_GUESTS => {
                        settings.guests.insert(key, guest);
                    }
                    Some(_) => warnings.push(format!(
                        "more than {MAX_COLLAB_GUESTS} computers may join; {key} was forgotten"
                    )),
                    None => warnings.push(format!(
                        "the computer {key} that may join is damaged; it was forgotten"
                    )),
                }
            }
        }
        Some(_) => warnings
            .push("the computers that may join are not a list by key; all were forgotten".into()),
    }
    match hosts {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Array(hosts)) => {
            for host in hosts {
                let entry = serde_json::from_value::<CollabHost>(host)
                    .ok()
                    .filter(|host| host_entry_problem(host).is_none())
                    .filter(|host| settings.hosts.iter().all(|h| h.key != host.key));
                match entry {
                    Some(host) if settings.hosts.len() < MAX_COLLAB_HOSTS => {
                        settings.hosts.push(host);
                    }
                    Some(_) => {
                        warnings.push(format!(
                            "more than {MAX_COLLAB_HOSTS} joined computers; the rest were dropped"
                        ));
                        break;
                    }
                    None => warnings
                        .push("a computer joined before is damaged or named twice; dropped".into()),
                }
            }
        }
        Some(_) => warnings.push("the computers joined before are not a list; dropped".into()),
    }
    settings
}

/// Whether `value` reads as a [`ShowSharing`] with a path hash as `path_hash` makes them.
fn is_sharing(value: &serde_json::Value) -> bool {
    // An object by hand: an array would read as the struct too.
    value.is_object()
        && serde_json::from_value::<ShowSharing>(value.clone()).is_ok_and(|s| {
            s.path_hash.is_none_or(|h| {
                h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        })
}

impl MachineSettings {
    /// Whether `workspace`, open from the file with `path_hash` (none: never saved), is shared
    /// from this machine.
    pub fn is_shared(&self, workspace: WorkspaceId, path_hash: Option<&str>) -> bool {
        self.workspaces
            .get(&workspace.to_string())
            .and_then(|w| w.sharing.as_ref())
            .is_some_and(|s| s.path_hash.as_deref() == path_hash)
    }

    /// Shares `workspace` at the file with `path_hash`, or stops. A shared workspace saved to
    /// another file is shared again there by its owner, or by the engine that saved it.
    pub fn set_shared(&mut self, workspace: WorkspaceId, path_hash: Option<&str>, on: bool) {
        let key = workspace.to_string();
        if on {
            self.workspaces.entry(key).or_default().sharing = Some(ShowSharing {
                path_hash: path_hash.map(str::to_owned),
            });
        } else if let Some(workspace) = self.workspaces.get_mut(&key) {
            workspace.sharing = None;
        }
    }

    /// What the computer `key` may do here; `None`: it is not known and needs a code.
    pub fn guest_rights(&self, key: &CollabKey) -> Option<CollabRights> {
        Some(self.collaboration.guests.get(key)?.rights.consistent())
    }

    /// Keeps a computer that joined, under the name it gave: a new one with
    /// [`NEW_GUEST_RIGHTS`], a known one with the rights it has. Gives those rights; refuses a
    /// bad name or one computer too many and changes nothing.
    pub fn admit_guest(&mut self, key: CollabKey, name: &str) -> Result<CollabRights, String> {
        if let Some(reason) = computer_name_problem(name) {
            return Err(reason.into());
        }
        let guests = &mut self.collaboration.guests;
        if guests.len() >= MAX_COLLAB_GUESTS && !guests.contains_key(&key) {
            return Err(format!(
                "at most {MAX_COLLAB_GUESTS} computers are kept; forget one first"
            ));
        }
        let guest = guests.entry(key).or_insert_with(|| CollabGuest {
            name: String::new(),
            rights: NEW_GUEST_RIGHTS,
        });
        name.clone_into(&mut guest.name);
        Ok(guest.rights.consistent())
    }

    /// Changes what the computer `key` may do: the rights `change` names. `Ok(false)`: it is not
    /// known. Refuses a change that names none or leaves Edit or Control without View, and changes
    /// nothing.
    pub fn set_guest_rights(
        &mut self,
        key: &CollabKey,
        change: impl Into<RightsChange>,
    ) -> Result<bool, &'static str> {
        const NEED_VIEW: &str = "Edit and Control need View";
        let change = change.into();
        if change == RightsChange::default() {
            return Err("no right is named");
        }
        if !change.is_possible() {
            return Err(NEED_VIEW);
        }
        let Some(guest) = self.collaboration.guests.get_mut(key) else {
            return Ok(false);
        };
        // What a hand-edited file gives without View it does not give, nor does View bring it back.
        let rights = change.of(guest.rights.consistent());
        if !rights.is_consistent() {
            return Err(NEED_VIEW);
        }
        guest.rights = rights;
        Ok(true)
    }

    /// Forgets the computer `key`; whether it was known.
    pub fn forget_guest(&mut self, key: &CollabKey) -> bool {
        self.collaboration.guests.remove(key).is_some()
    }

    /// Keeps `host`, whose show this computer just joined, as the latest.
    pub fn remember_host(&mut self, host: CollabHost) -> Result<(), &'static str> {
        if let Some(reason) = host_entry_problem(&host) {
            return Err(reason);
        }
        let hosts = &mut self.collaboration.hosts;
        hosts.retain(|h| h.key != host.key);
        hosts.insert(0, host);
        hosts.truncate(MAX_COLLAB_HOSTS);
        Ok(())
    }

    /// Forgets the computer `key` this one joined; whether it was known.
    pub fn forget_host(&mut self, key: &CollabKey) -> bool {
        let before = self.collaboration.hosts.len();
        self.collaboration.hosts.retain(|h| h.key != *key);
        self.collaboration.hosts.len() != before
    }
}

/// An output device this machine currently has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub output_channels: u32,
}

/// Where a patch can play right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchResolution {
    /// The patch's first outputs each have a device channel (the rest have none).
    Mapped { device: String, channels: Vec<u32> },
    /// The operator has not mapped this patch on this machine (WS-07): ask once.
    Unmapped,
    /// Mapped to a device that is not present: the patch is silent and its cues show as broken.
    DeviceMissing { device: String },
    /// The device is present but has fewer channels than the mapping needs.
    ChannelsMissing {
        device: String,
        needed: u32,
        available: u32,
    },
    /// The mapping lists more channels than the patch has outputs.
    OutputCountMismatch { mapped: usize, outputs: usize },
}

/// Resolves one patch against the devices present. `system`: the name of the system's default
/// output device now, which a patch on the system output plays on.
pub fn resolve_patch(
    settings: &MachineSettings,
    workspace: WorkspaceId,
    patch: &OutputPatch,
    devices: &[DeviceInfo],
    system: Option<&str>,
) -> PatchResolution {
    let Some(mapping) = settings.patch_mapping(workspace, patch.id) else {
        return PatchResolution::Unmapped;
    };
    if mapping.channels.len() > patch.outputs.len() {
        return PatchResolution::OutputCountMismatch {
            mapped: mapping.channels.len(),
            outputs: patch.outputs.len(),
        };
    }
    let Some(name) = mapping.device_for(system) else {
        return PatchResolution::DeviceMissing {
            device: SYSTEM_OUTPUT.to_owned(),
        };
    };
    let Some(device) = devices.iter().find(|d| d.name == name) else {
        return PatchResolution::DeviceMissing {
            device: name.to_owned(),
        };
    };
    let needed = mapping
        .channels
        .iter()
        .max()
        .map_or(0, |&max| max.saturating_add(1));
    if needed > device.output_channels {
        return PatchResolution::ChannelsMissing {
            device: name.to_owned(),
            needed,
            available: device.output_channels,
        };
    }
    PatchResolution::Mapped {
        device: name.to_owned(),
        channels: mapping.channels.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CueListId, PatchOutput, Workspace};

    /// AUD-21: a device's buffer size is 16 to 1024 frames, 512 when none is set; anything else
    /// is refused and changes nothing.
    #[test]
    fn a_buffer_size_outside_16_to_1024_is_refused_and_512_is_the_default() {
        let mut s = MachineSettings::default();
        assert_eq!(s.buffer_frames_for("Scarlett"), DEFAULT_BUFFER_FRAMES);
        assert_eq!(DEFAULT_BUFFER_FRAMES, 512);
        for bad in [0, 15, 1025, u32::MAX] {
            assert!(s.set_buffer_frames("Scarlett", bad).is_err(), "{bad}");
        }
        assert!(s.set_buffer_frames("", 256).is_err());
        assert!(s.buffer_frames.is_empty());
        for good in [16, 128, 1024] {
            assert_eq!(s.set_buffer_frames("Scarlett", good), Ok(()));
            assert_eq!(s.buffer_frames_for("Scarlett"), good);
        }
        assert_eq!(s.buffer_frames_for("Other"), 512);
        // Kept for a bounded number of devices; an existing one can still change.
        for k in 1..MAX_BUFFER_ENTRIES {
            s.set_buffer_frames(&format!("d{k}"), 64).unwrap();
        }
        assert!(s.set_buffer_frames("one more", 64).is_err());
        assert_eq!(s.set_buffer_frames("Scarlett", 256), Ok(()));
    }

    /// A settings file's buffer sizes are checked as `set_buffer_frames` checks them: a bad one
    /// drops only itself, with a warning, and round-trips otherwise.
    #[test]
    fn a_bad_buffer_size_in_the_file_is_dropped_with_a_warning() {
        let loaded = load_settings(
            r#"{"settings_version":1,"buffer_frames":{"A":128,"B":4096,"C":-1,"D":"x","":64}}"#,
        );
        assert_eq!(
            loaded.settings.buffer_frames,
            BTreeMap::from([("A".to_owned(), 128)])
        );
        assert_eq!(loaded.warnings.len(), 4, "{:?}", loaded.warnings);
        let text = save_settings(&loaded.settings).unwrap();
        assert_eq!(load_settings(&text).settings, loaded.settings);
        let wrong = load_settings(r#"{"settings_version":1,"buffer_frames":[1,2]}"#);
        assert!(wrong.settings.buffer_frames.is_empty());
        assert_eq!(wrong.warnings.len(), 1);
        // Nothing set: nothing written.
        let empty = save_settings(&MachineSettings::default()).unwrap();
        assert!(!empty.contains("buffer_frames"));
    }

    fn ws(n: u128) -> WorkspaceId {
        WorkspaceId(Uuid::from_u128(n))
    }

    fn pid(n: u128) -> PatchId {
        PatchId(Uuid::from_u128(n))
    }

    fn patch(n: u128, outputs: usize) -> OutputPatch {
        OutputPatch {
            crosspoints: Vec::new(),
            device_outputs: Vec::new(),
            id: pid(n),
            name: "Main".into(),
            master_db: 0.0,
            outputs: vec![
                PatchOutput {
                    name: String::new(),
                    level_db: 0.0,
                    mute: false,
                    polarity_inverted: false,
                    chain: Default::default(),
                };
                outputs
            ],
        }
    }

    fn mapping(device: &str, channels: &[u32]) -> PatchMapping {
        PatchMapping {
            device: device.into(),
            channels: channels.to_vec(),
            system: false,
        }
    }

    fn device(name: &str, channels: u32) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            output_channels: channels,
        }
    }

    #[test]
    fn unknown_keys_round_trip_but_recent_files_is_dropped() {
        let text = r#"{"settings_version":1,"future":{"x":1},"recent_files":["a"]}"#;
        let loaded = load_settings(text);
        assert!(loaded.warnings.is_empty());
        let out = save_settings(&loaded.settings).unwrap();
        assert!(out.contains("\"future\""), "{out}");
        assert!(!out.contains("recent_files"), "{out}");
    }

    #[test]
    fn a_preference_that_is_not_in_its_range_is_dropped_with_a_warning() {
        for (key, bad) in [
            ("autosave_interval", "4"),
            ("autosave_interval", "601"),
            ("autosave_interval", "\"x\""),
            ("autosave_interval", "1.5"),
            ("log_level", "4"),
            ("log_level", "-1"),
            ("duplicate_osc_ms", "1001"),
        ] {
            let loaded = load_settings(&format!(r#"{{"settings_version": 1, "{key}": {bad}}}"#));
            assert_eq!(loaded.warnings.len(), 1, "{key} {bad}");
            let fresh = MachineSettings::default();
            assert_eq!(
                loaded.settings.autosave_interval, fresh.autosave_interval,
                "{key} {bad}"
            );
            assert_eq!(
                loaded.settings.duplicate_osc_ms, fresh.duplicate_osc_ms,
                "{key} {bad}"
            );
        }
        let loaded = load_settings(
            r#"{"settings_version": 1, "autosave_interval": 5, "log_level": 3, "duplicate_osc_ms": 0}"#,
        );
        assert!(loaded.warnings.is_empty());
        assert_eq!(
            (
                loaded.settings.autosave_interval,
                loaded.settings.log_level,
                loaded.settings.duplicate_osc_ms
            ),
            (5, 3, 0)
        );
    }

    #[test]
    fn the_setters_refuse_a_value_out_of_range_and_name_the_range() {
        let mut s = MachineSettings::default();
        assert!(s.set_autosave_interval(4).unwrap_err().contains("5 to 600"));
        assert!(s.set_autosave_interval(601).is_err());
        assert!(s.set_log_level(4).unwrap_err().contains("0 to 3"));
        assert!(
            s.set_duplicate_osc_ms(1001)
                .unwrap_err()
                .contains("0 to 1000")
        );
        assert_eq!(s, MachineSettings::default(), "a refusal changes nothing");
        s.set_autosave_interval(5).unwrap();
        s.set_log_level(3).unwrap();
        s.set_duplicate_osc_ms(0).unwrap();
        assert_eq!(
            (s.autosave_interval, s.log_level, s.duplicate_osc_ms),
            (5, 3, 0)
        );
    }

    #[test]
    fn the_retired_backup_count_and_osc_port_keys_are_ignored_and_dropped_on_rewrite() {
        let loaded = load_settings(
            r#"{"settings_version": 1, "backup_keep": 4, "osc_port": 53100, "osc_text_port": 53600}"#,
        );
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.settings, MachineSettings::default());
        let out = save_settings(&loaded.settings).unwrap();
        assert!(
            !out.contains("backup_keep") && !out.contains("osc_port") && !out.contains("osc_text"),
            "{out}"
        );
    }

    #[test]
    fn an_invalid_output_device_name_is_dropped_with_a_warning() {
        let loaded = load_settings(r#"{"settings_version": 1, "output_device": ""}"#);
        assert_eq!(loaded.settings.output_device, None);
        assert_eq!(loaded.warnings.len(), 1);
        let loaded = load_settings(r#"{"settings_version": 1, "output_device": "Scarlett"}"#);
        assert_eq!(loaded.settings.output_device.as_deref(), Some("Scarlett"));
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn a_default_template_that_is_no_template_name_is_dropped_with_a_warning() {
        for bad in [r#""../x""#, r#""""#, "7"] {
            let loaded = load_settings(&format!(
                r#"{{"settings_version":1,"default_template":{bad}}}"#
            ));
            assert_eq!(loaded.settings.default_template, None, "{bad}");
            assert_eq!(loaded.warnings.len(), 1, "{bad}");
        }
        let mut settings = MachineSettings::default();
        settings.set_default_template(Some("Tour")).unwrap();
        assert!(settings.set_default_template(Some("a/b")).is_err());
        let again = load_settings(&save_settings(&settings).unwrap());
        assert_eq!(again.settings.default_template.as_deref(), Some("Tour"));
    }

    #[test]
    fn a_wrong_typed_output_device_keeps_the_mappings() {
        let ws = "00000000-0000-0000-0000-000000000001";
        let p = "00000000-0000-0000-0000-000000000002";
        let text = format!(
            r#"{{"settings_version": 1, "output_device": 5, "workspaces": {{"{ws}": {{"patches": {{"{p}": {{"device": "Scarlett", "channels": [0, 1]}}}}}}}}}}"#
        );
        let loaded = load_settings(&text);
        assert_eq!(loaded.settings.output_device, None);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert_eq!(loaded.settings.workspaces.len(), 1, "mappings survive");
    }

    #[test]
    fn round_trip() {
        let mut settings = MachineSettings {
            autosave_interval: 7,
            ..MachineSettings::default()
        };
        settings
            .set_patch_mapping(ws(1), pid(2), mapping("Scarlett 18i20", &[2, 3]))
            .unwrap();
        settings
            .set_patch_mapping(ws(1), pid(3), mapping("Built-in Output", &[0]))
            .unwrap();
        let text = save_settings(&settings).unwrap();
        assert!(text.ends_with('\n'));
        let loaded = load_settings(&text);
        assert_eq!(loaded.warnings, Vec::<String>::new());
        assert_eq!(loaded.settings, settings);
        assert_eq!(
            save_settings(&loaded.settings).unwrap(),
            text,
            "stable bytes"
        );
    }

    #[test]
    fn a_cleared_mapping_is_stored_and_survives_a_reload() {
        let mut settings = MachineSettings::default();
        settings
            .set_patch_mapping(ws(1), pid(2), mapping("Scarlett 18i20", &[2, 3]))
            .unwrap();
        settings.clear_patch_mapping(ws(1), pid(2));
        assert_eq!(settings.patch_mapping(ws(1), pid(2)), None);
        assert_eq!(
            settings.patch_entry(ws(1), pid(2)),
            Some(&PatchMapping::none())
        );
        let loaded = load_settings(&save_settings(&settings).unwrap());
        assert_eq!(loaded.warnings, Vec::<String>::new());
        assert_eq!(loaded.settings, settings);
        assert_eq!(
            resolve_patch(&loaded.settings, ws(1), &patch(2, 2), &[], None),
            PatchResolution::Unmapped
        );
    }

    #[test]
    fn minimal_file_gets_defaults_without_warning() {
        let loaded = load_settings(r#"{"settings_version": 1}"#);
        assert_eq!(loaded.settings, MachineSettings::default());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn corrupt_text_gives_defaults_and_a_warning() {
        for text in [
            "",
            "not json",
            "{",
            "[]",
            "null",
            r#"{"settings_version": "x"}"#,
            "\0\0\0",
            r#"{}"#,
        ] {
            let loaded = load_settings(text);
            assert_eq!(loaded.settings, MachineSettings::default(), "{text:?}");
            assert_eq!(loaded.warnings.len(), 1, "{text:?}");
        }
    }

    #[test]
    fn newer_version_and_oversize_give_defaults() {
        let loaded = load_settings(r#"{"settings_version": 99, "autosave_interval": 9}"#);
        assert_eq!(loaded.settings, MachineSettings::default());
        assert_eq!(loaded.warnings.len(), 1);
        let huge = " ".repeat(MAX_SETTINGS_BYTES + 1);
        assert_eq!(load_settings(&huge).warnings.len(), 1);
    }

    #[test]
    fn bom_and_unknown_keys_are_accepted() {
        let loaded = load_settings("\u{feff}{\"settings_version\": 1, \"window\": {\"x\": 1}}");
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn invalid_entries_are_dropped_not_fatal() {
        let good_ws = ws(1).to_string();
        let good_patch = pid(2).to_string();
        let text = format!(
            r#"{{"settings_version": 1, "workspaces": {{
                "{good_ws}": {{"patches": {{
                    "{good_patch}": {{"device": "A", "channels": [0, 1]}},
                    "nope": {{"device": "A", "channels": [0]}},
                    "{p3}": {{"device": "", "channels": [0]}},
                    "{p4}": {{"device": "A", "channels": []}},
                    "{p5}": {{"device": "A", "channels": [5000]}}
                }}}},
                "not-a-uuid": {{"patches": {{}}}}
            }}}}"#,
            p3 = pid(3),
            p4 = pid(4),
            p5 = pid(5)
        );
        let loaded = load_settings(&text);
        assert_eq!(loaded.warnings.len(), 5, "{:?}", loaded.warnings);
        assert_eq!(loaded.settings.workspaces.len(), 1);
        assert_eq!(
            loaded.settings.workspaces[&good_ws]
                .patches
                .keys()
                .collect::<Vec<_>>(),
            vec![&good_patch]
        );
    }

    #[test]
    fn upper_case_ids_are_normalised_so_lookups_match() {
        let (w, p) = (ws(0xabc), pid(0xdef));
        let text = format!(
            r#"{{"settings_version": 1, "workspaces": {{"{}": {{"patches": {{"{}":
                {{"device": "A", "channels": [1]}}}}}}}}}}"#,
            w.to_string().to_uppercase(),
            p.to_string().to_uppercase()
        );
        let loaded = load_settings(&text);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(
            loaded.settings.patch_mapping(w, p),
            Some(&mapping("A", &[1]))
        );
    }

    #[test]
    fn too_many_workspaces_are_truncated_quickly() {
        let mut settings = MachineSettings::default();
        for n in 0..(MAX_WORKSPACES as u128 + 50) {
            settings
                .workspaces
                .insert(ws(n).to_string(), WorkspaceMachineSettings::default());
        }
        let loaded = load_settings(&save_settings(&settings).unwrap());
        assert_eq!(loaded.settings.workspaces.len(), MAX_WORKSPACES);
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn set_refuses_invalid_mapping() {
        let mut settings = MachineSettings::default();
        assert!(
            settings
                .set_patch_mapping(ws(1), pid(1), mapping("", &[0]))
                .is_err()
        );
        assert!(
            settings
                .set_patch_mapping(ws(1), pid(1), mapping("A", &[]))
                .is_err()
        );
        assert!(
            settings
                .set_patch_mapping(ws(1), pid(1), mapping("A", &[0; 129]))
                .is_err()
        );
        assert_eq!(settings, MachineSettings::default());
        // One device channel per cue output: a 128-output patch can be mapped.
        assert!(
            settings
                .set_patch_mapping(ws(1), pid(1), mapping("A", &[0; 128]))
                .is_ok()
        );
    }

    #[test]
    fn clear_removes_mapping() {
        let mut settings = MachineSettings::default();
        settings
            .set_patch_mapping(ws(1), pid(1), mapping("A", &[0]))
            .unwrap();
        settings.clear_patch_mapping(ws(1), pid(1));
        assert_eq!(settings.patch_mapping(ws(1), pid(1)), None);
        settings.clear_patch_mapping(ws(9), pid(9));
    }

    /// A patch on the system output plays on whatever device is the default output now, and is
    /// missing while there is none; it is stored as such (no device name) and reloads so. A
    /// named mapping writes no `system` key; an entry naming a device on the system output is
    /// refused by the setter and dropped, with a warning, on load.
    #[test]
    fn a_system_output_mapping_follows_the_default_device_and_round_trips() {
        let mut settings = MachineSettings::default();
        settings
            .set_patch_mapping(ws(1), pid(1), PatchMapping::system_output(vec![0, 1]))
            .unwrap();
        settings
            .set_patch_mapping(ws(1), pid(2), mapping("A", &[0, 1]))
            .unwrap();
        let devices = [device("A", 2), device("B", 4)];
        let p = patch(1, 2);
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &devices, Some("B")),
            PatchResolution::Mapped {
                device: "B".into(),
                channels: vec![0, 1]
            }
        );
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &devices, Some("A")),
            PatchResolution::Mapped {
                device: "A".into(),
                channels: vec![0, 1]
            }
        );
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &devices, None),
            PatchResolution::DeviceMissing {
                device: SYSTEM_OUTPUT.into()
            }
        );
        // A named patch never follows the default.
        assert_eq!(
            resolve_patch(&settings, ws(1), &patch(2, 2), &devices, Some("B")),
            PatchResolution::Mapped {
                device: "A".into(),
                channels: vec![0, 1]
            }
        );
        let text = save_settings(&settings).unwrap();
        assert_eq!(text.matches("\"system\": true").count(), 1, "{text}");
        assert!(!text.contains("\"system\": false"), "{text}");
        let loaded = load_settings(&text);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.settings, settings);
        let mut named = PatchMapping::system_output(vec![0]);
        named.device = "A".into();
        let mut refused = MachineSettings::default();
        assert!(
            refused
                .set_patch_mapping(ws(1), pid(1), named.clone())
                .is_err()
        );
        assert_eq!(refused, MachineSettings::default());
        let bad = text.replacen("\"device\": \"\",", "\"device\": \"A\",", 1);
        assert_ne!(bad, text);
        let loaded = load_settings(&bad);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert_eq!(loaded.settings.patch_entry(ws(1), pid(1)), None);
        assert!(loaded.settings.patch_entry(ws(1), pid(2)).is_some());
    }

    #[test]
    fn resolution() {
        let mut settings = MachineSettings::default();
        settings
            .set_patch_mapping(ws(1), pid(1), mapping("A", &[2, 3]))
            .unwrap();
        let devices = [device("A", 4), device("B", 2)];
        let p = patch(1, 2);
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &devices, None),
            PatchResolution::Mapped {
                device: "A".into(),
                channels: vec![2, 3]
            }
        );
        // Other workspace and other patch: unmapped, not an error.
        assert_eq!(
            resolve_patch(&settings, ws(2), &p, &devices, None),
            PatchResolution::Unmapped
        );
        assert_eq!(
            resolve_patch(&settings, ws(1), &patch(2, 2), &devices, None),
            PatchResolution::Unmapped
        );
        // Unknown device.
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &[device("B", 8)], None),
            PatchResolution::DeviceMissing { device: "A".into() }
        );
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &[], None),
            PatchResolution::DeviceMissing { device: "A".into() }
        );
        // Device too small.
        assert_eq!(
            resolve_patch(&settings, ws(1), &p, &[device("A", 3)], None),
            PatchResolution::ChannelsMissing {
                device: "A".into(),
                needed: 4,
                available: 3
            }
        );
        // The patch grew since it was mapped: its third output has no device output of its own.
        assert_eq!(
            resolve_patch(&settings, ws(1), &patch(1, 3), &devices, None),
            PatchResolution::Mapped {
                device: "A".into(),
                channels: vec![2, 3]
            }
        );
        // It shrank: the mapping names an output it no longer has.
        assert_eq!(
            resolve_patch(&settings, ws(1), &patch(1, 1), &devices, None),
            PatchResolution::OutputCountMismatch {
                mapped: 2,
                outputs: 1
            }
        );
    }

    #[test]
    fn a_settings_file_with_the_retired_recent_files_key_still_loads() {
        // Recent files were kept here for a while and are now the app's (WS-08).
        let loaded = load_settings(
            r#"{"settings_version": 1, "autosave_interval": 7, "recent_files": ["/a.openlab", 1]}"#,
        );
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.settings.autosave_interval, 7);
    }

    #[test]
    fn new_empty_workspace_is_valid_and_round_trips() {
        let ws = Workspace::new_empty(
            ws(1),
            CueListId(Uuid::from_u128(2)),
            pid(3),
            crate::NetworkPatchId(Uuid::from_u128(4)),
        );
        let text = crate::save_show(&ws).unwrap();
        let loaded = crate::load_show(&text).unwrap();
        assert_eq!(loaded.workspace, ws);
        assert!(loaded.warnings.is_empty());
    }

    /// QLab 5 (manual p. 111): a new workspace starts with a network patch that sends to this
    /// computer. Only `new_empty` adds it; a saved show with none keeps none when it loads.
    #[test]
    fn a_new_workspace_has_a_loopback_network_patch_but_a_loaded_show_keeps_its_own() {
        let mut ws = Workspace::new_empty(
            ws(1),
            CueListId(Uuid::from_u128(2)),
            pid(3),
            crate::NetworkPatchId(Uuid::from_u128(4)),
        );
        assert_eq!(ws.network_patches.len(), 1);
        let patch = &ws.network_patches[0];
        assert_eq!(patch.id, crate::NetworkPatchId(Uuid::from_u128(4)));
        assert_eq!(
            (patch.host.as_str(), patch.port, patch.protocol),
            ("127.0.0.1", 53000, crate::NetworkProtocol::Udp)
        );
        ws.network_patches.clear();
        let loaded = crate::load_show(&crate::save_show(&ws).unwrap()).unwrap();
        assert!(loaded.workspace.network_patches.is_empty());
        assert!(loaded.warnings.is_empty());
    }

    fn display(id: &str) -> DisplayChoice {
        DisplayChoice {
            display: id.into(),
            name: "Projector".into(),
            width: 1920,
            height: 1080,
            partial: None,
        }
    }

    fn part(columns: u8, rows: u8, index: u8) -> DisplayChoice {
        DisplayChoice {
            partial: Some(crate::video::Partial {
                columns,
                rows,
                index,
            }),
            ..display("D3")
        }
    }

    /// #842 V3: the part of a display a route is shown on is kept with its display choice, and a
    /// choice without one is the whole display (a settings file that never had the key).
    #[test]
    fn the_part_of_a_display_is_kept_per_machine() {
        let mut s = MachineSettings::default();
        let route = RouteId(Uuid::from_u128(9));
        s.set_route_display(ws(1), route, Some(part(3, 1, 2)))
            .unwrap();
        let text = serde_json::to_string(&s).unwrap();
        let back: MachineSettings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.route_display(ws(1), route), Some(&part(3, 1, 2)));
        let whole = serde_json::to_string(&display("D1")).unwrap();
        assert!(!whole.contains("partial"), "{whole}");
        let read: DisplayChoice = serde_json::from_str(&whole).unwrap();
        assert_eq!(read.partial, None);
    }

    /// VID-01: which display a route uses is per machine: set, read back, cleared, and an
    /// invalid choice refused with nothing changed.
    #[test]
    fn a_route_display_is_chosen_per_machine_and_checked() {
        let mut s = MachineSettings::default();
        let route = RouteId(Uuid::from_u128(9));
        assert_eq!(s.route_display(ws(1), route), None);
        s.set_route_display(ws(1), route, Some(display("D1")))
            .unwrap();
        assert_eq!(s.route_display(ws(1), route), Some(&display("D1")));
        assert_eq!(s.route_display(ws(2), route), None);
        for bad in [
            display(""),
            display("D\u{7}"),
            DisplayChoice {
                width: 0,
                ..display("D2")
            },
            DisplayChoice {
                name: String::new(),
                ..display("D2")
            },
            // A part of a display needs a split into two or more, sides of 1 to 4, a part in it.
            part(1, 1, 0),
            part(5, 1, 0),
            part(2, 0, 0),
            part(2, 2, 4),
            part(3, 1, 3),
        ] {
            assert!(s.set_route_display(ws(1), route, Some(bad)).is_err());
        }
        assert_eq!(s.route_display(ws(1), route), Some(&display("D1")));
        s.set_route_display(ws(1), route, None).unwrap();
        assert_eq!(s.route_display(ws(1), route), None);
    }

    /// A damaged display choice in the file drops only itself, with a warning.
    #[test]
    fn a_bad_route_display_in_the_file_drops_only_itself() {
        let w = Uuid::from_u128(1);
        let text = format!(
            r#"{{"settings_version":1,"workspaces":{{"{w}":{{"patches":{{}},"routes":{{
                "{good}":{{"display":"D1","name":"Projector","width":1920,"height":1080}},
                "{bad}":{{"display":"D2","name":"Projector","width":0,"height":1080}},
                "not-an-id":{{"display":"D3","name":"P","width":1,"height":1}}}}}}}}}}"#,
            good = Uuid::from_u128(2),
            bad = Uuid::from_u128(3)
        );
        let loaded = load_settings(&text);
        assert_eq!(loaded.warnings.len(), 2, "{:?}", loaded.warnings);
        let s = loaded.settings;
        assert_eq!(
            s.route_display(ws(1), RouteId(Uuid::from_u128(2))),
            Some(&display("D1"))
        );
        assert_eq!(s.route_display(ws(1), RouteId(Uuid::from_u128(3))), None);
        // Written back with the entries kept, and a workspace with none writes no key.
        let again = load_settings(&save_settings(&s).unwrap());
        assert!(again.warnings.is_empty());
        assert_eq!(again.settings, s);
        assert!(
            !save_settings(&MachineSettings::default())
                .unwrap()
                .contains("routes")
        );
    }

    /// A monitor window's place is kept per workspace and stage on this machine: set, written,
    /// read back, another stage's own; a layout out of range is refused, and a damaged entry in
    /// the file drops only itself, with a warning.
    #[test]
    fn a_monitor_layout_is_kept_per_stage_and_checked() {
        let layout = |x: i32, width: u32| MonitorLayout {
            float: true,
            x,
            y: 20,
            width,
            height: 360,
        };
        let (a, b) = (StageId(Uuid::from_u128(10)), StageId(Uuid::from_u128(11)));
        let mut s = MachineSettings::default();
        s.set_monitor_layout(ws(1), a, layout(-1500, 640)).unwrap();
        s.set_monitor_layout(ws(1), b, layout(40, 320)).unwrap();
        assert_eq!(s.monitor_layout(ws(1), a), Some(layout(-1500, 640)));
        assert_eq!(s.monitor_layout(ws(1), b), Some(layout(40, 320)));
        assert_eq!(s.monitor_layout(ws(2), a), None);
        assert!(s.set_monitor_layout(ws(1), a, layout(0, 0)).is_err());
        assert_eq!(s.monitor_layout(ws(1), a), Some(layout(-1500, 640)));
        let loaded = load_settings(&save_settings(&s).unwrap());
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.settings, s);
        let text = format!(
            r#"{{"settings_version":1,"workspaces":{{"{w}":{{"patches":{{}},"monitors":{{
                "{good}":{{"float":false,"x":5,"y":5,"width":100,"height":100}},
                "{bad}":{{"float":false,"x":5,"y":5,"width":0,"height":100}},
                "{far}":{{"float":false,"x":99999999,"y":5,"width":9,"height":9}},
                "not-an-id":{{"float":true,"x":1,"y":1,"width":9,"height":9}}}}}}}}}}"#,
            w = Uuid::from_u128(1),
            good = Uuid::from_u128(10),
            bad = Uuid::from_u128(11),
            far = Uuid::from_u128(12),
        );
        let loaded = load_settings(&text);
        assert_eq!(loaded.warnings.len(), 3, "{:?}", loaded.warnings);
        assert_eq!(
            loaded.settings.monitor_layout(ws(1), a).map(|l| l.x),
            Some(5)
        );
        assert_eq!(loaded.settings.monitor_layout(ws(1), b), None);
        assert_eq!(
            loaded
                .settings
                .monitor_layout(ws(1), StageId(Uuid::from_u128(12))),
            None
        );
    }

    /// Display choices are kept per route; the per-stage choices an earlier build wrote are not
    /// read (nothing before 1.0 needs them) and leave no warning.
    #[test]
    fn an_old_per_stage_display_choice_is_ignored() {
        let w = Uuid::from_u128(1);
        let text = format!(
            r#"{{"settings_version":1,"workspaces":{{"{w}":{{"patches":{{}},"stages":{{
                "{s}":{{"display":"D1","name":"Projector","width":1920,"height":1080}}}}}}}}}}"#,
            s = Uuid::from_u128(2)
        );
        let loaded = load_settings(&text);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(
            loaded
                .settings
                .route_display(ws(1), RouteId(Uuid::from_u128(2))),
            None
        );
    }

    fn key(n: u8) -> CollabKey {
        CollabKey::from_hash([n; 32])
    }

    fn host(n: u8, name: &str) -> CollabHost {
        CollabHost {
            key: key(n),
            name: name.into(),
            address: "192.0.2.10".into(),
        }
    }

    /// NET-06: nothing is shared and nobody may join until this machine's operator says so, for
    /// one show at one file: a copy with the same workspace id is not shared by being opened.
    #[test]
    fn a_show_is_shared_only_on_this_machine_and_only_at_its_own_file() {
        let mut s = MachineSettings::default();
        let (here, copy) = (crate::path_hash("/Show/a"), crate::path_hash("/Usb/a"));
        assert!(!s.is_shared(ws(1), Some(&here)) && !s.is_shared(ws(1), None));
        let untouched = save_settings(&s).unwrap();
        assert!(!untouched.contains("collaboration") && !untouched.contains("sharing"));

        s.set_shared(ws(1), Some(&here), true);
        let s2 = load_settings(&save_settings(&s).unwrap());
        assert!(s2.warnings.is_empty(), "{:?}", s2.warnings);
        assert_eq!(s2.settings, s);
        assert!(s.is_shared(ws(1), Some(&here)));
        assert!(!s.is_shared(ws(1), Some(&copy)) && !s.is_shared(ws(1), None));
        assert!(!s.is_shared(ws(2), Some(&here)));
        s.set_shared(ws(1), Some(&here), false);
        assert!(!s.is_shared(ws(1), Some(&here)));

        // Shared before its first save: no file opened is that show.
        s.set_shared(ws(3), None, true);
        assert!(s.is_shared(ws(3), None) && !s.is_shared(ws(3), Some(&here)));
    }

    #[test]
    fn a_computer_that_joined_keeps_its_rights_until_it_is_forgotten() {
        let mut s = MachineSettings::default();
        assert_eq!(s.guest_rights(&key(1)), None);
        assert_eq!(s.admit_guest(key(1), "Desk"), Ok(NEW_GUEST_RIGHTS));
        assert_eq!(s.set_guest_rights(&key(1), CollabRights::ALL), Ok(true));
        // It joins again under another name.
        assert_eq!(s.admit_guest(key(1), "Desk 2"), Ok(CollabRights::ALL));
        assert_eq!(s.collaboration.guests[&key(1)].name, "Desk 2");
        assert_eq!(
            s.set_guest_rights(&key(9), CollabRights::ALL),
            Ok(false),
            "not known"
        );

        let before = s.clone();
        let edit_only = CollabRights {
            view: false,
            edit: true,
            control: false,
        };
        assert!(s.set_guest_rights(&key(1), edit_only).is_err());
        assert!(
            s.set_guest_rights(&key(1), RightsChange::default())
                .is_err()
        );
        let no_view = RightsChange {
            view: Some(false),
            ..RightsChange::default()
        };
        assert!(
            s.set_guest_rights(&key(1), no_view).is_err(),
            "Edit is left"
        );
        let hidden = [
            "a\u{61c}b",
            "a\u{ad}b",
            "\u{3164}",
            "a\u{e0041}b",
            "a\u{202e}b",
        ];
        for bad in ["", "  ", "a\nb", &"x".repeat(129)]
            .into_iter()
            .chain(hidden)
        {
            assert!(s.admit_guest(key(2), bad).is_err(), "{bad:?}");
        }
        assert_eq!(s, before, "a refusal changes nothing");
        let loaded = load_settings(&save_settings(&s).unwrap());
        assert_eq!((loaded.settings, loaded.warnings.len()), (s.clone(), 0));

        assert!(s.forget_guest(&key(1)) && !s.forget_guest(&key(1)));
        assert_eq!(s.guest_rights(&key(1)), None);
        for n in 0..MAX_COLLAB_GUESTS {
            s.admit_guest(key(n as u8), "Desk").unwrap();
        }
        assert!(s.admit_guest(key(200), "One more").is_err());
        assert!(s.admit_guest(key(3), "Known").is_ok());
    }

    /// What a machine keeps for a workspace goes to a template of it and on to a new workspace, but
    /// for its being shared: nobody chose to share those.
    #[test]
    fn a_copy_of_a_workspaces_settings_is_not_shared() {
        let id = |n| WorkspaceId(uuid::Uuid::from_u128(n));
        let mut s = MachineSettings::default();
        for hash in [None, Some("0123456789abcdef")] {
            s.set_shared(id(1), hash, true);
            assert!(s.copy_workspace(id(1), id(2)));
            assert!(s.is_shared(id(1), hash));
            assert!(!s.is_shared(id(2), hash));
        }
    }

    #[test]
    fn computers_joined_from_here_are_listed_latest_first() {
        let mut s = MachineSettings::default();
        for (n, name) in [(1, "Booth"), (2, "Studio"), (1, "Booth 2")] {
            s.remember_host(host(n, name)).unwrap();
        }
        assert_eq!(
            s.collaboration.hosts,
            [host(1, "Booth 2"), host(2, "Studio")]
        );
        let bad = CollabHost {
            address: "http://x".into(),
            ..host(3, "Bad")
        };
        assert!(s.remember_host(bad).is_err());
        let loaded = load_settings(&save_settings(&s).unwrap());
        assert_eq!((loaded.settings, loaded.warnings.len()), (s.clone(), 0));
        assert!(s.forget_host(&key(1)) && !s.forget_host(&key(1)));
        for n in 0..=MAX_COLLAB_HOSTS {
            s.remember_host(host(n as u8 + 10, "Many")).unwrap();
        }
        assert_eq!(s.collaboration.hosts.len(), MAX_COLLAB_HOSTS);
        assert_eq!(
            s.collaboration.hosts[0].key,
            key(MAX_COLLAB_HOSTS as u8 + 10)
        );
    }

    /// Damaged collaboration settings admit nobody and share nothing, each entry dropping only
    /// itself, and the device mappings in the same file stay.
    #[test]
    fn damaged_collaboration_settings_admit_nobody_and_keep_the_mappings() {
        let (w, p) = (ws(1), pid(2));
        let file = |sharing: &str, collaboration: &str| {
            load_settings(&format!(
                r#"{{"settings_version":1,"collaboration":{collaboration},"workspaces":{{"{w}":{{
                    "sharing":{sharing},"patches":{{"{p}":{{"device":"A","channels":[0]}}}}}}}}}}"#
            ))
        };
        for sharing in [
            "true",
            "[null]",
            r#"{"path_hash":5}"#,
            r#"{"path_hash":"xyz"}"#,
        ] {
            let loaded = file(sharing, "{}");
            assert_eq!(loaded.warnings.len(), 1, "{sharing}: {:?}", loaded.warnings);
            assert_eq!(loaded.settings.workspaces[&w.to_string()].sharing, None);
            assert!(loaded.settings.patch_mapping(w, p).is_some(), "{sharing}");
        }
        assert_eq!(file("null", "null").warnings, Vec::<String>::new());
        for (collaboration, warnings) in [
            ("5", 1),
            (r#"{"guests":[1],"hosts":{}}"#, 2),
            (r#"{"guests":{"k":{}},"hosts":[7]}"#, 2),
        ] {
            let loaded = file("null", collaboration);
            assert_eq!(loaded.warnings.len(), warnings, "{:?}", loaded.warnings);
            assert!(loaded.settings.collaboration.is_empty(), "{collaboration}");
            assert!(loaded.settings.patch_mapping(w, p).is_some());
        }
        let rights = |view| format!(r#"{{"view":{view},"edit":true,"control":true}}"#);
        let loaded = file(
            "null",
            &format!(
                r#"{{"guests":{{
                    "{good}":{{"name":"Desk","rights":{all}}},
                    "{upper}":{{"name":"Upper case","rights":{all}}},
                    "{no_view}":{{"name":"No view","rights":{broken}}},
                    "{no_rights}":{{"name":"No rights"}},
                    "{no_name}":{{"name":"","rights":{all}}}}},
                  "hosts":[{booth},{booth}]}}"#,
                good = key(1).as_str(),
                upper = "AB".repeat(32),
                no_view = key(2).as_str(),
                no_rights = key(3).as_str(),
                no_name = key(4).as_str(),
                all = rights(true),
                broken = rights(false),
                booth = serde_json::to_string(&host(7, "Booth")).unwrap(),
            ),
        );
        assert_eq!(loaded.warnings.len(), 5, "{:?}", loaded.warnings);
        let c = &loaded.settings.collaboration;
        assert_eq!(c.guests.keys().collect::<Vec<_>>(), [&key(1)]);
        assert_eq!(c.hosts, [host(7, "Booth")]);
    }
}
