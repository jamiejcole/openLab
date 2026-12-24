// SPDX-License-Identifier: GPL-3.0-or-later

//! Commands for the parts of the workspace that are not the cue tree (ED-07: undo covers
//! "routing and settings"): workspace settings, output patches, network patches and cue lists.
//! The variants are on [`Command`]; this module holds their value types and their application.
//!
//! Same rules as the cue commands (see `command.rs`), plus:
//! - A new or changed value must pass the checks load applies (`settings_problems`,
//!   `patch_problems`), so the result saves and loads back unchanged. Not when `restoring`
//!   (undo, redo, a transaction's rollback) for a value load accepts as it is (a bad hotkey
//!   name, a legacy passcode, port 0): the state existed, and putting it back must not be
//!   refused. Values load repairs (patches, rights) cannot be in a workspace, so stay checked.
//! - Removing a patch that a cue uses is refused (`PatchInUse`), unless `even_if_used` is set,
//!   which only the inverse of an add does: the patch may have been added to fix a cue that
//!   already pointed at it, and undo must restore exactly. Removing a cue list takes its cues
//!   with it (the inverse puts the list and its cues back); removing the last list is refused.
//! - A change that equals the current value is not an edit: the inverse is an empty
//!   [`Command::Transaction`], which [`History`](crate::History) does not record.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::audition::{AuditionRow, silence_missing};
use crate::cart::CartGrid;
use crate::command::{Command, CommandError, EffectEdit, Inverse, Position, edited_effects};
use crate::cue::{CueKind, Hotkey, LevelLimits, MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS};
use crate::effects::{EffectIssue, Effects, OutputChain};
use crate::mic::{InputDevice, InputPatch, MAX_INPUT_PATCHES, input_device_problem};
use crate::midi::{MAX_MIDI_PATCHES, MidiPatch, midi_device_problem};
use crate::model::{
    CueId, CueListId, DeviceOutputLevel, NetworkPatch, NetworkPatchId, NetworkProtocol,
    OutputPatch, PatchCrosspoint, PatchId, PatchOutput, RowSize, StageId, TransportHotkeys,
    Workspace, WorkspaceSettings, hotkey_field, is_reserved_key,
};
use crate::model::{InputPatchId, MidiPatchId, RegionId, RouteId};
use crate::osc_access::{MAX_OSC_PASSCODES, OscPasscode, OscRights, is_valid_new_passcode};
use crate::validate::{
    IssueKind, ValidationIssue, host_problem, interface_problem, name_problem, patch_problems,
    settings_problems, visit,
};
use crate::video::{
    MAX_REGIONS, MAX_ROUTES, MAX_STAGE_LAYER, MAX_STAGES, OutputRoute, Region, RegionProperty,
    RouteProperty, Stage, StageProperty, next_guide_colour, next_guide_colour_except,
    region_routes_problem, regions_problem, route_problem, route_shape_problem, stage_problem,
};
use crate::video_warp::{
    MAX_WARP_POINTS, MAX_WARPED_REGIONS, Warp, WarpKind, splits_ok, warp_points, warped_regions,
};

/// The inverse of a change that changed nothing. `History` ignores it.
pub(crate) fn no_change() -> Inverse {
    Command::Transaction {
        commands: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// Settings

/// A key of [`TransportHotkeys`]: a transport key, a selected-cue key (TRG-01) or a cue-editing
/// key (TRG-07).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKey {
    Go,
    PauseAll,
    ResumeAll,
    LoadSelected,
    PauseResumeSelected,
    PreviewSelected,
    PanicSelected,
    EditNumber,
    EditName,
    EditNotes,
    EditTarget,
    EditPreWait,
    EditDuration,
    EditPostWait,
    CycleContinue,
    ToggleFlag,
    CycleTargetType,
    AuditionGo,
    AuditionPreview,
}

/// One workspace setting. Each variant is the whole new value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkspaceSetting {
    /// Double-GO protection (PB-02), 0 to 10 s; 0 = off.
    MinGoInterval {
        value: f64,
    },
    /// Panic fade-out time (PB-03), 0 to 60 s.
    PanicDuration {
        value: f64,
    },
    /// Highest level any fader may hold (PB-11), -30 to +12 dB. Applied to a client by
    /// [`Command::prepare`], which puts the levels above the new maximum at it first.
    OutputMaxDb {
        value: f64,
    },
    /// Levels at or below this are silent (PB-11), -180 to -40 dB.
    OutputMinDb {
        value: f64,
    },
    /// One workspace key (TRG-01).
    Hotkey {
        key: TransportKey,
        value: Option<Hotkey>,
    },
    /// The whole key map at once (TRG-01): a swap of two keys, or a reset to the defaults, which
    /// one key at a time would refuse halfway as a duplicate.
    Hotkeys {
        #[serde(deserialize_with = "strict_hotkeys")]
        value: Box<TransportHotkeys>,
    },
    /// One workspace action's custom OSC address (`null`: none). A new address must pass
    /// [`crate::check_osc_control`].
    OscControl {
        action: crate::OscControlAction,
        address: Option<String>,
    },
    AutoNumberIncrement {
        value: f64,
    },
    /// Whether cues made from now on are set to auto-load; existing cues keep theirs.
    NewCuesAutoLoad {
        value: bool,
    },
    /// Whether `AddCue { auto_number }` numbers the new cue.
    AutoNumberNewCues {
        value: bool,
    },
    /// Whether the app keeps selection and playhead together.
    LockPlayhead {
        value: bool,
    },
    /// Whether the app wants the GO key released before it sends another GO.
    GoNeedsKeyUp {
        value: bool,
    },
    /// Whether OSC may reach this workspace.
    OscEnabled {
        value: bool,
    },
    /// Whether this workspace is autosaved.
    Autosave {
        value: bool,
    },
    /// Whether an autosave of a saved workspace also leaves a backup.
    BackupAutomatically {
        value: bool,
    },
    /// Whether a save first backs up the file it replaces.
    BackupBeforeSaving {
        value: bool,
    },
    /// Whether making a backup thins the backups folder.
    RotateBackups {
        value: bool,
    },
    /// The port this workspace listens on for OSC, 1 to 65535.
    OscPort {
        value: u16,
    },
    /// The UDP port this workspace takes plain text on, 1 to 65535, not its OSC port.
    OscTextPort {
        value: u16,
    },
    /// Whether the Active Cues tab lists the newest cue at the top.
    ActiveCuesNewestTop {
        value: bool,
    },
    /// Whether files set as cue targets are copied into the show folder.
    CopyMediaOnAdd {
        value: bool,
    },
    /// Whether the show log records the OSC messages received.
    LogOscIn {
        value: bool,
    },
    /// Whether the show log records the OSC messages this workspace's Network cues send.
    LogOscOut {
        value: bool,
    },
    /// The workspace's MIDI controls, all of them (channel, voice-message rows, MSC).
    MidiControls {
        value: Box<crate::midi::MidiControls>,
    },
    /// Whether the show log records the MIDI messages received.
    LogMidiIn {
        value: bool,
    },
    /// Whether the show log records the MIDI messages this workspace's MIDI cues send.
    LogMidiOut {
        value: bool,
    },
    /// How large a cue list's rows are drawn (QLab 5, Display).
    CueListRowSize {
        value: RowSize,
    },
    /// How large a cart's tiles are drawn at the least (QLab 5, Display).
    CartTileSize {
        value: RowSize,
    },
    /// The order of the app's Toolbox rows: cue type names, none twice; empty is the default order.
    ToolboxOrder {
        value: Vec<String>,
    },
    /// The open-cue row: whether it is ticked and the cue it names (kept while unticked). A
    /// ticked row needs a cue; a cue set or ticked here must exist.
    OpenCue {
        on: bool,
        cue: Option<CueId>,
    },
    /// The close-cue row; as `OpenCue`.
    CloseCue {
        on: bool,
        cue: Option<CueId>,
    },
    /// One row of the audition outputs (PB-09). A patch or stage it names must exist.
    Audition {
        row: AuditionRow,
    },
}

/// The wire form of [`WorkspaceSetting::Hotkeys`]: every key present (`null` = no key) and no
/// other field. [`TransportHotkeys`] itself fills a missing key with "no key" and ignores
/// unknown fields, which the show-file loader wants but a command must not: a client that
/// leaves out `load_selected` (or misspells it) would silently clear it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictHotkeys {
    #[serde(deserialize_with = "required")]
    go: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    pause_all: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    resume_all: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    load_selected: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    pause_resume_selected: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    preview_selected: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    panic_selected: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_number: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_name: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_notes: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_target: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_pre_wait: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_duration: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    edit_post_wait: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    cycle_continue: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    toggle_flag: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    cycle_target_type: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    audition_go: Option<Hotkey>,
    #[serde(deserialize_with = "required")]
    audition_preview: Option<Hotkey>,
}

/// A key that must be in the map, as a value or `null`. (Serde treats a missing `Option` field
/// as `None` unless the field has its own deserializer.)
fn required<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Hotkey>, D::Error> {
    Option::<Hotkey>::deserialize(d)
}

fn strict_hotkeys<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Box<TransportHotkeys>, D::Error> {
    let w = StrictHotkeys::deserialize(d)?;
    Ok(Box::new(TransportHotkeys {
        go: w.go,
        pause_all: w.pause_all,
        resume_all: w.resume_all,
        load_selected: w.load_selected,
        pause_resume_selected: w.pause_resume_selected,
        preview_selected: w.preview_selected,
        panic_selected: w.panic_selected,
        edit_number: w.edit_number,
        edit_name: w.edit_name,
        edit_notes: w.edit_notes,
        edit_target: w.edit_target,
        edit_pre_wait: w.edit_pre_wait,
        edit_duration: w.edit_duration,
        edit_post_wait: w.edit_post_wait,
        cycle_continue: w.cycle_continue,
        toggle_flag: w.toggle_flag,
        cycle_target_type: w.cycle_target_type,
        audition_go: w.audition_go,
        audition_preview: w.audition_preview,
    }))
}

impl WorkspaceSetting {
    /// The same setting with the value `s` has now.
    fn current(&self, s: &WorkspaceSettings) -> Self {
        match self {
            Self::MinGoInterval { .. } => Self::MinGoInterval {
                value: s.min_go_interval,
            },
            Self::PanicDuration { .. } => Self::PanicDuration {
                value: s.panic_duration,
            },
            Self::OutputMaxDb { .. } => Self::OutputMaxDb {
                value: s.output_max_db,
            },
            Self::OutputMinDb { .. } => Self::OutputMinDb {
                value: s.output_min_db,
            },
            Self::Hotkey { key, .. } => Self::Hotkey {
                key: *key,
                value: hotkey_slot(s, *key).clone(),
            },
            Self::Hotkeys { .. } => Self::Hotkeys {
                value: Box::new(s.hotkeys.clone()),
            },
            Self::OscControl { action, .. } => Self::OscControl {
                action: *action,
                address: s.osc_controls.get(*action).map(str::to_owned),
            },
            Self::AutoNumberIncrement { .. } => Self::AutoNumberIncrement {
                value: s.auto_number_increment,
            },
            Self::NewCuesAutoLoad { .. } => Self::NewCuesAutoLoad {
                value: s.new_cues_auto_load,
            },
            Self::AutoNumberNewCues { .. } => Self::AutoNumberNewCues {
                value: s.auto_number_new_cues,
            },
            Self::LockPlayhead { .. } => Self::LockPlayhead {
                value: s.lock_playhead,
            },
            Self::GoNeedsKeyUp { .. } => Self::GoNeedsKeyUp {
                value: s.go_needs_key_up,
            },
            Self::OscEnabled { .. } => Self::OscEnabled {
                value: s.osc_enabled,
            },
            Self::Autosave { .. } => Self::Autosave { value: s.autosave },
            Self::BackupAutomatically { .. } => Self::BackupAutomatically {
                value: s.backup_automatically,
            },
            Self::BackupBeforeSaving { .. } => Self::BackupBeforeSaving {
                value: s.backup_before_saving,
            },
            Self::RotateBackups { .. } => Self::RotateBackups {
                value: s.rotate_backups,
            },
            Self::OscPort { .. } => Self::OscPort { value: s.osc_port },
            Self::OscTextPort { .. } => Self::OscTextPort {
                value: s.osc_text_port,
            },
            Self::ActiveCuesNewestTop { .. } => Self::ActiveCuesNewestTop {
                value: s.active_cues_newest_top,
            },
            Self::CopyMediaOnAdd { .. } => Self::CopyMediaOnAdd {
                value: s.copy_media_on_add,
            },
            Self::LogOscIn { .. } => Self::LogOscIn {
                value: s.log_osc_in,
            },
            Self::LogOscOut { .. } => Self::LogOscOut {
                value: s.log_osc_out,
            },
            Self::MidiControls { .. } => Self::MidiControls {
                value: Box::new(s.midi_controls.clone()),
            },
            Self::LogMidiIn { .. } => Self::LogMidiIn {
                value: s.log_midi_in,
            },
            Self::LogMidiOut { .. } => Self::LogMidiOut {
                value: s.log_midi_out,
            },
            Self::CueListRowSize { .. } => Self::CueListRowSize {
                value: s.cue_list_row_size,
            },
            Self::CartTileSize { .. } => Self::CartTileSize {
                value: s.cart_tile_size,
            },
            Self::ToolboxOrder { .. } => Self::ToolboxOrder {
                value: s.toolbox_order.clone(),
            },
            Self::OpenCue { .. } => Self::OpenCue {
                on: s.open_cue_on,
                cue: s.open_cue,
            },
            Self::CloseCue { .. } => Self::CloseCue {
                on: s.close_cue_on,
                cue: s.close_cue,
            },
            Self::Audition { row } => Self::Audition {
                row: row.current(&s.audition),
            },
        }
    }

    fn write(&self, s: &mut WorkspaceSettings) {
        match self {
            Self::MinGoInterval { value } => s.min_go_interval = *value,
            Self::PanicDuration { value } => s.panic_duration = *value,
            Self::OutputMaxDb { value } => s.output_max_db = *value,
            Self::OutputMinDb { value } => s.output_min_db = *value,
            Self::Hotkey { key, value } => hotkey_slot_mut(s, *key).clone_from(value),
            Self::Hotkeys { value } => s.hotkeys.clone_from(&**value),
            Self::OscControl { action, address } => {
                s.osc_controls.slot_mut(*action).clone_from(address);
            }
            Self::AutoNumberIncrement { value } => s.auto_number_increment = *value,
            Self::NewCuesAutoLoad { value } => s.new_cues_auto_load = *value,
            Self::AutoNumberNewCues { value } => s.auto_number_new_cues = *value,
            Self::LockPlayhead { value } => s.lock_playhead = *value,
            Self::GoNeedsKeyUp { value } => s.go_needs_key_up = *value,
            Self::OscEnabled { value } => s.osc_enabled = *value,
            Self::Autosave { value } => s.autosave = *value,
            Self::BackupAutomatically { value } => s.backup_automatically = *value,
            Self::BackupBeforeSaving { value } => s.backup_before_saving = *value,
            Self::RotateBackups { value } => s.rotate_backups = *value,
            Self::OscPort { value } => s.osc_port = *value,
            Self::OscTextPort { value } => s.osc_text_port = *value,
            Self::ActiveCuesNewestTop { value } => s.active_cues_newest_top = *value,
            Self::CopyMediaOnAdd { value } => s.copy_media_on_add = *value,
            Self::LogOscIn { value } => s.log_osc_in = *value,
            Self::LogOscOut { value } => s.log_osc_out = *value,
            Self::MidiControls { value } => s.midi_controls.clone_from(&**value),
            Self::LogMidiIn { value } => s.log_midi_in = *value,
            Self::LogMidiOut { value } => s.log_midi_out = *value,
            Self::CueListRowSize { value } => s.cue_list_row_size = *value,
            Self::CartTileSize { value } => s.cart_tile_size = *value,
            Self::ToolboxOrder { value } => s.toolbox_order.clone_from(value),
            Self::OpenCue { on, cue } => (s.open_cue_on, s.open_cue) = (*on, *cue),
            Self::CloseCue { on, cue } => (s.close_cue_on, s.close_cue) = (*on, *cue),
            Self::Audition { row } => row.write(&mut s.audition),
        }
    }

    /// Whether two settings are the same field (coalescing).
    fn same_slot(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Hotkey { key: a, .. }, Self::Hotkey { key: b, .. }) => a == b,
            (Self::OscControl { action: a, .. }, Self::OscControl { action: b, .. }) => a == b,
            (Self::Audition { row: a }, Self::Audition { row: b }) => a.name() == b.name(),
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

/// After a patch or stage was removed: the audition rows that named it go nowhere in the same
/// step, and the inverse is `add`, which puts it back, followed by those rows.
fn with_auditions(ws: &mut Workspace, add: Command) -> Inverse {
    let rows = silence_missing(ws);
    if rows.is_empty() {
        return add;
    }
    let mut commands = vec![add];
    commands.extend(rows.into_iter().map(|row| Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Audition { row },
    }));
    Command::Transaction { commands }
}

/// The [`TransportHotkeys::slots`] name of `key`.
fn key_name(key: TransportKey) -> &'static str {
    match key {
        TransportKey::Go => "go",
        TransportKey::PauseAll => "pause_all",
        TransportKey::ResumeAll => "resume_all",
        TransportKey::LoadSelected => "load_selected",
        TransportKey::PauseResumeSelected => "pause_resume_selected",
        TransportKey::PreviewSelected => "preview_selected",
        TransportKey::PanicSelected => "panic_selected",
        TransportKey::EditNumber => "edit_number",
        TransportKey::EditName => "edit_name",
        TransportKey::EditNotes => "edit_notes",
        TransportKey::EditTarget => "edit_target",
        TransportKey::EditPreWait => "edit_pre_wait",
        TransportKey::EditDuration => "edit_duration",
        TransportKey::EditPostWait => "edit_post_wait",
        TransportKey::CycleContinue => "cycle_continue",
        TransportKey::ToggleFlag => "toggle_flag",
        TransportKey::CycleTargetType => "cycle_target_type",
        TransportKey::AuditionGo => "audition_go",
        TransportKey::AuditionPreview => "audition_preview",
    }
}

fn hotkey_slot(s: &WorkspaceSettings, key: TransportKey) -> &Option<Hotkey> {
    let keys = &s.hotkeys;
    match key {
        TransportKey::Go => &keys.go,
        TransportKey::PauseAll => &keys.pause_all,
        TransportKey::ResumeAll => &keys.resume_all,
        TransportKey::LoadSelected => &keys.load_selected,
        TransportKey::PauseResumeSelected => &keys.pause_resume_selected,
        TransportKey::PreviewSelected => &keys.preview_selected,
        TransportKey::PanicSelected => &keys.panic_selected,
        TransportKey::EditNumber => &keys.edit_number,
        TransportKey::EditName => &keys.edit_name,
        TransportKey::EditNotes => &keys.edit_notes,
        TransportKey::EditTarget => &keys.edit_target,
        TransportKey::EditPreWait => &keys.edit_pre_wait,
        TransportKey::EditDuration => &keys.edit_duration,
        TransportKey::EditPostWait => &keys.edit_post_wait,
        TransportKey::CycleContinue => &keys.cycle_continue,
        TransportKey::ToggleFlag => &keys.toggle_flag,
        TransportKey::CycleTargetType => &keys.cycle_target_type,
        TransportKey::AuditionGo => &keys.audition_go,
        TransportKey::AuditionPreview => &keys.audition_preview,
    }
}

fn hotkey_slot_mut(s: &mut WorkspaceSettings, key: TransportKey) -> &mut Option<Hotkey> {
    let keys = &mut s.hotkeys;
    match key {
        TransportKey::Go => &mut keys.go,
        TransportKey::PauseAll => &mut keys.pause_all,
        TransportKey::ResumeAll => &mut keys.resume_all,
        TransportKey::LoadSelected => &mut keys.load_selected,
        TransportKey::PauseResumeSelected => &mut keys.pause_resume_selected,
        TransportKey::PreviewSelected => &mut keys.preview_selected,
        TransportKey::PanicSelected => &mut keys.panic_selected,
        TransportKey::EditNumber => &mut keys.edit_number,
        TransportKey::EditName => &mut keys.edit_name,
        TransportKey::EditNotes => &mut keys.edit_notes,
        TransportKey::EditTarget => &mut keys.edit_target,
        TransportKey::EditPreWait => &mut keys.edit_pre_wait,
        TransportKey::EditDuration => &mut keys.edit_duration,
        TransportKey::EditPostWait => &mut keys.edit_post_wait,
        TransportKey::CycleContinue => &mut keys.cycle_continue,
        TransportKey::ToggleFlag => &mut keys.toggle_flag,
        TransportKey::CycleTargetType => &mut keys.cycle_target_type,
        TransportKey::AuditionGo => &mut keys.audition_go,
        TransportKey::AuditionPreview => &mut keys.audition_preview,
    }
}

/// Why a workspace key was refused ([`CommandError::HotkeyRefused`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyClash {
    /// Esc, or an Up / Down arrow, with any modifiers ([`is_reserved_key`]).
    Reserved,
    /// Another key of the new map is the same; its show-file path.
    Workspace { other: &'static str },
    /// A cue of the workspace has this hotkey (the first in workspace order).
    Cue { cue: CueId, number: Option<String> },
    /// A cue list or cart of the workspace has this hotkey.
    CueList { list: CueListId, name: String },
}

impl fmt::Display for HotkeyClash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved => f.write_str(
                "the key is reserved: Esc is panic and the Up and Down arrows move the selection",
            ),
            Self::Workspace { other } => write!(f, "the same key is already {other}"),
            Self::Cue {
                number: Some(number),
                ..
            } => write!(f, "the same key is the hotkey of cue {number}"),
            Self::Cue { cue, number: None } => {
                write!(f, "the same key is the hotkey of cue {cue}")
            }
            Self::CueList { name, .. } => {
                write!(f, "the same key is the hotkey of the cue list “{name}”")
            }
        }
    }
}

/// The edit rules of the key map (TRG-01; the app's key recorder has the same): a key the edit
/// changes must not be reserved, the same as another key of the new map, or a cue's hotkey.
/// Keys the edit leaves as they are are not judged, so a clash a show was loaded with does not
/// block other edits. A cue hotkey may still be edited to a workspace key (QLab check K1b: the
/// workspace key wins and the cue warns), but the key map never takes a key from a cue.
fn check_key_map(
    ws: &Workspace,
    old: &TransportHotkeys,
    new: &TransportHotkeys,
) -> Result<(), CommandError> {
    let new_slots = new.slots();
    for ((name, key), (_, before)) in new_slots.iter().zip(old.slots()) {
        let Some(key) = key else { continue };
        if Some(key) == before.as_ref() {
            continue;
        }
        let field = hotkey_field(name);
        let refuse = |reason| Err(CommandError::HotkeyRefused { field, reason });
        if is_reserved_key(key) {
            return refuse(HotkeyClash::Reserved);
        }
        if let Some((other, _)) = new_slots
            .iter()
            .find(|(other, k)| other != name && k.as_ref() == Some(key))
        {
            return refuse(HotkeyClash::Workspace {
                other: hotkey_field(other),
            });
        }
        let mut found = None;
        for list in &ws.cue_lists {
            if found.is_none() && list.settings.triggers.hotkey.as_ref() == Some(key) {
                found = Some(HotkeyClash::CueList {
                    list: list.id,
                    name: list.name.clone(),
                });
            }
            visit(&list.cues, &mut |cue| {
                if found.is_none() && cue.triggers.hotkey.as_ref() == Some(key) {
                    found = Some(HotkeyClash::Cue {
                        cue: cue.id,
                        number: cue.number.clone(),
                    });
                }
            });
        }
        if let Some(clash) = found {
            return refuse(clash);
        }
    }
    Ok(())
}

fn set_setting(
    ws: &mut Workspace,
    setting: &WorkspaceSetting,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    // Judged before the load rules below, which would only say the address is removed.
    if let (
        false,
        WorkspaceSetting::OscControl {
            action,
            address: Some(address),
        },
    ) = (restoring, setting)
    {
        crate::check_osc_control(&ws.settings.osc_controls, *action, address)
            .map_err(|reason| CommandError::OscAddressRefused { reason })?;
    }
    let old = setting.current(&ws.settings);
    let mut candidate = ws.settings.clone();
    setting.write(&mut candidate);
    // Only what this edit introduces is refused: a warning the show was loaded with (a bad
    // hotkey name is kept and warned about) must not block every other setting. An undo or
    // redo puts back a state that existed, so it is not judged at all.
    let existing = settings_problems(&ws.settings);
    // A hotkey being set is judged on its own: any invalid new name is refused.
    let own: Vec<&'static str> = match setting {
        WorkspaceSetting::Hotkey { key, .. } => vec![hotkey_field(key_name(*key))],
        WorkspaceSetting::Hotkeys { value } => (value.slots().into_iter())
            .zip(ws.settings.hotkeys.slots())
            .filter(|((_, new), (_, old))| new != old)
            .map(|((name, _), _)| hotkey_field(name))
            .collect(),
        _ => Vec::new(),
    };
    let issues: Vec<_> = settings_problems(&candidate)
        .into_iter()
        .filter(|i| {
            matches!(i.kind, crate::validate::IssueKind::InvalidHotkey { field } if own.contains(&field))
                || !existing.contains(i)
        })
        .collect();
    if !restoring && !issues.is_empty() {
        return Err(CommandError::InvalidModel(issues));
    }
    if !restoring {
        check_key_map(ws, &ws.settings.hotkeys, &candidate.hotkeys)?;
        if let WorkspaceSetting::Audition { row } = setting {
            row.check(ws)?;
        }
        // A ticked row needs a cue, and a cue named anew or ticked must exist now. One deleted
        // later stays named (an undo of the delete brings it back), so unticking it is allowed;
        // an undo or redo of this setting is not judged.
        if let (
            WorkspaceSetting::OpenCue { on, cue } | WorkspaceSetting::CloseCue { on, cue },
            WorkspaceSetting::OpenCue { cue: was, .. }
            | WorkspaceSetting::CloseCue { cue: was, .. },
        ) = (setting, &old)
        {
            match cue {
                None if *on => {
                    return Err(CommandError::InvalidValue(
                        "a ticked open or close cue needs a cue",
                    ));
                }
                Some(id) if (*on || cue != was) && ws.find_cue(*id).is_none() => {
                    return Err(CommandError::CueNotFound(*id));
                }
                _ => {}
            }
        }
    }
    if old == *setting {
        return Ok(no_change());
    }
    // A limit does not pass over levels outside it: `Command::prepare` puts them within it
    // first, in the same step, and an edit that skipped that is refused.
    if !restoring
        && matches!(
            setting,
            WorkspaceSetting::OutputMaxDb { .. } | WorkspaceSetting::OutputMinDb { .. }
        )
        && !ws.limit_clamps(candidate.limits()).is_empty()
    {
        return Err(CommandError::InvalidValue(
            "levels outside the new limit must be put within it in the same step",
        ));
    }
    ws.settings = candidate;
    Ok(Command::SetWorkspaceSetting { setting: old })
}

// ---------------------------------------------------------------------------------------------
// OSC passcode table (NET-02)

/// Which row of the OSC passcode table [`Command::SetOscRights`] sets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OscRightsTarget {
    /// The rights of a peer that has not connected, or connected without a passcode.
    NoPasscode,
    Passcode {
        passcode: String,
    },
}

/// Row index of `passcode`. The error does not repeat it: it is a secret and errors are logged.
fn osc_row(ws: &Workspace, passcode: &str) -> Result<usize, CommandError> {
    ws.settings
        .osc_access
        .passcodes
        .iter()
        .position(|e| e.passcode == passcode)
        .ok_or(CommandError::InvalidValue(
            "that OSC passcode is not in the table",
        ))
}

fn check_rights(rights: OscRights) -> Result<(), CommandError> {
    if rights.is_consistent() {
        Ok(())
    } else {
        Err(CommandError::InvalidValue(
            "Edit and Control rights need View",
        ))
    }
}

fn add_osc_passcode(
    ws: &mut Workspace,
    index: usize,
    passcode: &str,
    rights: OscRights,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let table = &mut ws.settings.osc_access.passcodes;
    // An undo puts back a row that existed, whatever load let through (a legacy passcode that
    // is not digits); a new row is held to the rule.
    if !restoring && !is_valid_new_passcode(passcode) {
        return Err(CommandError::InvalidValue(
            "an OSC passcode is 1 to 32 digits",
        ));
    }
    check_rights(rights)?;
    if table.iter().any(|e| e.passcode == passcode) {
        return Err(CommandError::InvalidValue(
            "that OSC passcode is already in the table",
        ));
    }
    if table.len() >= MAX_OSC_PASSCODES && !restoring {
        return Err(CommandError::InvalidValue("the OSC passcode table is full"));
    }
    check_index(index, table.len(), true)?;
    table.insert(
        index,
        OscPasscode {
            passcode: passcode.to_owned(),
            rights,
        },
    );
    Ok(Command::RemoveOscPasscode {
        passcode: passcode.to_owned(),
    })
}

fn remove_osc_passcode(ws: &mut Workspace, passcode: &str) -> Result<Inverse, CommandError> {
    let at = osc_row(ws, passcode)?;
    let row = ws.settings.osc_access.passcodes.remove(at);
    Ok(Command::AddOscPasscode {
        index: at,
        passcode: row.passcode,
        rights: row.rights,
    })
}

fn set_osc_rights(
    ws: &mut Workspace,
    target: &OscRightsTarget,
    rights: OscRights,
) -> Result<Inverse, CommandError> {
    check_rights(rights)?;
    let slot = match target {
        OscRightsTarget::NoPasscode => &mut ws.settings.osc_access.no_passcode,
        OscRightsTarget::Passcode { passcode } => {
            let at = osc_row(ws, passcode)?;
            let row = ws
                .settings
                .osc_access
                .passcodes
                .get_mut(at)
                .ok_or(CommandError::Internal)?;
            &mut row.rights
        }
    };
    let old = *slot;
    if old == rights {
        return Ok(no_change());
    }
    *slot = rights;
    Ok(Command::SetOscRights {
        target: target.clone(),
        rights: old,
    })
}

// ---------------------------------------------------------------------------------------------
// Output patches

/// One editable property of an output patch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PatchProperty {
    Name {
        value: String,
    },
    /// Patch master level (PB-11).
    MasterDb {
        value: f64,
    },
    OutputLevel {
        output: usize,
        value: f64,
    },
    OutputMute {
        output: usize,
        value: bool,
    },
    OutputPolarity {
        output: usize,
        value: bool,
    },
    /// The name a cue's Levels tab shows under the output's fader; empty shows its number.
    OutputName {
        output: usize,
        value: String,
    },
    /// 1 to [`MAX_CUE_OUTPUTS`]. New outputs start at 0 dB, unmuted, polarity normal. Shrinking drops the
    /// last outputs' settings (undo brings them back); cues keep their routing to them.
    ChannelCount {
        value: usize,
    },
    /// Replaces every output. What undoes a channel-count change.
    Outputs {
        value: Vec<PatchOutput>,
    },
    /// One crosspoint of the routing matrix, cue output `output` to device output
    /// `device_output` (0-based, below 128 and 64): `Some` sets its level (silence: not routed,
    /// even where this machine's mapping would send it), `None` takes it out of the list, so the
    /// mapping decides again.
    Crosspoint {
        output: u32,
        device_output: u32,
        value: Option<f64>,
    },
    /// Replaces every crosspoint: sorted by cue output then device output, each pair once.
    Crosspoints {
        value: Vec<PatchCrosspoint>,
    },
    /// A device output's level (0-based, below 64).
    DeviceOutputLevel {
        device_output: u32,
        value: f64,
    },
    DeviceOutputMute {
        device_output: u32,
        value: bool,
    },
    /// A device output's solo: while any is on, the patch's other device outputs are silent.
    DeviceOutputSolo {
        device_output: u32,
        value: bool,
    },
    /// Replaces every device output's level, mute and solo: sorted, each device output once.
    DeviceOutputs {
        value: Vec<DeviceOutputLevel>,
    },
    /// Every effect of one output, in order (AUD-16).
    Effects {
        at: PatchPlace,
        value: Effects,
    },
    /// One change to an output's effects as the engine has them now.
    EditEffects {
        at: PatchPlace,
        edit: EffectEdit,
    },
    /// 1, or 2 to put this output and the next through its effects together. Refused for the
    /// last output there can be, and where it would overlap another pair.
    Channels {
        at: PatchPlace,
        value: u8,
    },
}

/// Which output of a patch effects are on (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PatchPlace {
    /// A cue output: what every cue sends to it.
    Output { output: usize },
    /// A device output, below 64: what the whole patch sends to it.
    DeviceOutput { device_output: u32 },
}

impl PatchPlace {
    /// The effects and channel count there; a device output not listed has none. `Err` for an
    /// output the patch lacks.
    fn chain(self, patch: &OutputPatch) -> Result<OutputChain, CommandError> {
        match self {
            Self::Output { output } => match patch.outputs.get(output) {
                Some(o) => Ok(o.chain.clone()),
                None => Err(CommandError::PatchOutputOutOfRange {
                    patch: patch.id,
                    output,
                }),
            },
            Self::DeviceOutput { device_output } => {
                check_routing_indices(0, device_output)?;
                Ok(patch.device_output(device_output).chain)
            }
        }
    }

    /// Tells every place from every other.
    fn slot(self) -> (usize, u32) {
        match self {
            Self::Output { output } => (output, 0),
            Self::DeviceOutput { device_output } => (usize::MAX, device_output),
        }
    }

    fn change(
        self,
        patch: &mut OutputPatch,
        change: impl FnOnce(&mut OutputChain),
    ) -> Result<(), CommandError> {
        let id = patch.id;
        match self {
            Self::Output { output } => match patch.outputs.get_mut(output) {
                Some(o) => change(&mut o.chain),
                None => return Err(CommandError::PatchOutputOutOfRange { patch: id, output }),
            },
            Self::DeviceOutput { device_output } => {
                device_output_mut(patch, device_output, |d| change(&mut d.chain))?;
            }
        }
        Ok(())
    }
}

impl PatchProperty {
    /// The same property with the value `patch` has now. `Err` for an output it lacks.
    fn current(&self, patch: &OutputPatch) -> Result<Self, CommandError> {
        let out = |output: usize| {
            patch
                .outputs
                .get(output)
                .ok_or(CommandError::PatchOutputOutOfRange {
                    patch: patch.id,
                    output,
                })
        };
        Ok(match self {
            Self::Name { .. } => Self::Name {
                value: patch.name.clone(),
            },
            Self::MasterDb { .. } => Self::MasterDb {
                value: patch.master_db,
            },
            Self::OutputLevel { output, .. } => Self::OutputLevel {
                output: *output,
                value: out(*output)?.level_db,
            },
            Self::OutputMute { output, .. } => Self::OutputMute {
                output: *output,
                value: out(*output)?.mute,
            },
            Self::OutputPolarity { output, .. } => Self::OutputPolarity {
                output: *output,
                value: out(*output)?.polarity_inverted,
            },
            Self::OutputName { output, .. } => Self::OutputName {
                output: *output,
                value: out(*output)?.name.clone(),
            },
            // Shrinking loses data, so both are undone by putting every output back.
            Self::ChannelCount { .. } | Self::Outputs { .. } => Self::Outputs {
                value: patch.outputs.clone(),
            },
            Self::Crosspoint {
                output,
                device_output,
                ..
            } => Self::Crosspoint {
                output: *output,
                device_output: *device_output,
                value: patch.crosspoint(*output, *device_output),
            },
            Self::Crosspoints { .. } => Self::Crosspoints {
                value: patch.crosspoints.clone(),
            },
            Self::Effects {
                at: at @ PatchPlace::Output { .. },
                ..
            }
            | Self::EditEffects {
                at: at @ PatchPlace::Output { .. },
                ..
            } => Self::Effects {
                at: *at,
                value: at.chain(patch)?.effects,
            },
            Self::Channels {
                at: at @ PatchPlace::Output { .. },
                ..
            } => Self::Channels {
                at: *at,
                value: at.chain(patch)?.channels,
            },
            // All are undone by the whole list: setting the default takes the entry out.
            Self::DeviceOutputLevel { .. }
            | Self::DeviceOutputMute { .. }
            | Self::DeviceOutputSolo { .. }
            | Self::Effects { .. }
            | Self::EditEffects { .. }
            | Self::Channels { .. }
            | Self::DeviceOutputs { .. } => Self::DeviceOutputs {
                value: patch.device_outputs.clone(),
            },
        })
    }

    /// Sets it on `patch`, with none of the command's checks but that it can be set at all.
    pub fn write(&self, patch: &mut OutputPatch) -> Result<(), CommandError> {
        fn out(patch: &mut OutputPatch, output: usize) -> Result<&mut PatchOutput, CommandError> {
            let id = patch.id;
            patch
                .outputs
                .get_mut(output)
                .ok_or(CommandError::PatchOutputOutOfRange { patch: id, output })
        }
        match self {
            Self::Name { value } => patch.name.clone_from(value),
            Self::MasterDb { value } => patch.master_db = *value,
            Self::OutputLevel { output, value } => out(patch, *output)?.level_db = *value,
            Self::OutputMute { output, value } => out(patch, *output)?.mute = *value,
            Self::OutputPolarity { output, value } => {
                out(patch, *output)?.polarity_inverted = *value;
            }
            Self::OutputName { output, value } => out(patch, *output)?.name.clone_from(value),
            Self::ChannelCount { value } => {
                // Bound before allocating: the count comes from the wire.
                if !(1..=MAX_CUE_OUTPUTS as usize).contains(value) {
                    const _: () =
                        assert!(MAX_CUE_OUTPUTS == 128, "the message below names the limit");
                    return Err(CommandError::InvalidValue("a patch has 1 to 128 outputs"));
                }
                patch.outputs.resize(*value, default_output());
                // The new last output has none after it to pair with.
                if let Some(last) = patch.outputs.last_mut() {
                    last.chain.channels = 1;
                }
            }
            Self::Outputs { value } => patch.outputs.clone_from(value),
            Self::Crosspoint {
                output,
                device_output,
                value,
            } => {
                check_routing_indices(*output, *device_output)?;
                let list = &mut patch.crosspoints;
                let key = (*output, *device_output);
                match (list.binary_search_by_key(&key, PatchCrosspoint::key), value) {
                    (Ok(i), Some(db)) => {
                        if let Some(c) = list.get_mut(i) {
                            c.db = *db;
                        }
                    }
                    (Ok(i), None) => {
                        list.remove(i);
                    }
                    (Err(i), Some(db)) => list.insert(
                        i,
                        PatchCrosspoint {
                            output: *output,
                            device_output: *device_output,
                            db: *db,
                        },
                    ),
                    (Err(_), None) => {}
                }
            }
            Self::Crosspoints { value } => {
                // Bound before copying: the list comes from the wire.
                if value.len() > (MAX_CUE_OUTPUTS * MAX_DEVICE_OUTPUTS) as usize {
                    return Err(CommandError::InvalidValue("too many crosspoints"));
                }
                patch.crosspoints.clone_from(value);
            }
            Self::DeviceOutputLevel {
                device_output,
                value,
            } => device_output_mut(patch, *device_output, |d| d.level_db = *value)?,
            Self::DeviceOutputMute {
                device_output,
                value,
            } => device_output_mut(patch, *device_output, |d| d.mute = *value)?,
            Self::DeviceOutputSolo {
                device_output,
                value,
            } => device_output_mut(patch, *device_output, |d| d.solo = *value)?,
            Self::DeviceOutputs { value } => {
                if value.len() > MAX_DEVICE_OUTPUTS as usize {
                    return Err(CommandError::InvalidValue("too many device outputs"));
                }
                patch.device_outputs.clone_from(value);
            }
            Self::Effects { at, value } => at.change(patch, |c| c.effects.clone_from(value))?,
            Self::EditEffects { at, edit } => {
                let effects = edited_effects(&at.chain(patch)?.effects, edit)?;
                at.change(patch, |c| c.effects = effects)?;
            }
            Self::Channels { at, value } => at.change(patch, |c| c.channels = *value)?,
        }
        Ok(())
    }

    fn same_slot(&self, other: &Self) -> bool {
        let output = |p: &Self| match p {
            Self::OutputLevel { output, .. }
            | Self::OutputMute { output, .. }
            | Self::OutputPolarity { output, .. }
            | Self::OutputName { output, .. } => Some((*output, 0)),
            Self::Crosspoint {
                output,
                device_output,
                ..
            } => Some((*output as usize, *device_output)),
            Self::DeviceOutputLevel { device_output, .. }
            | Self::DeviceOutputMute { device_output, .. }
            | Self::DeviceOutputSolo { device_output, .. } => Some((0, *device_output)),
            Self::Effects { at, .. } | Self::EditEffects { at, .. } | Self::Channels { at, .. } => {
                Some(at.slot())
            }
            _ => None,
        };
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && output(self) == output(other)
    }
}

/// Refuses a cue output or device output no patch can have.
fn check_routing_indices(output: u32, device_output: u32) -> Result<(), CommandError> {
    const _: () = assert!(
        MAX_CUE_OUTPUTS == 128 && MAX_DEVICE_OUTPUTS == 64,
        "the message below names the limits"
    );
    if output >= MAX_CUE_OUTPUTS || device_output >= MAX_DEVICE_OUTPUTS {
        return Err(CommandError::InvalidValue(
            "a crosspoint joins cue output 1 to 128 and device output 1 to 64",
        ));
    }
    Ok(())
}

/// Changes device output `device_output`'s level, mute or solo with `change`; one back at 0 dB,
/// unmuted and not soloed leaves the list, so a patch nobody touched lists none.
fn device_output_mut(
    patch: &mut OutputPatch,
    device_output: u32,
    change: impl FnOnce(&mut DeviceOutputLevel),
) -> Result<(), CommandError> {
    check_routing_indices(0, device_output)?;
    let list = &mut patch.device_outputs;
    let i = match list.binary_search_by_key(&device_output, |d| d.device_output) {
        Ok(i) => i,
        Err(i) => {
            list.insert(
                i,
                DeviceOutputLevel {
                    device_output,
                    level_db: 0.0,
                    mute: false,
                    solo: false,
                    chain: OutputChain::default(),
                },
            );
            i
        }
    };
    let Some(entry) = list.get_mut(i) else {
        return Err(CommandError::Internal);
    };
    change(entry);
    if entry.is_default() {
        list.remove(i);
    }
    Ok(())
}

fn default_output() -> PatchOutput {
    PatchOutput {
        name: String::new(),
        level_db: 0.0,
        mute: false,
        polarity_inverted: false,
        chain: OutputChain::default(),
    }
}

/// The issues that refuse `new` in place of `old` (`None`: an added patch): not what is only
/// reported, nor effects a loaded file has that are too long, unless the edit makes them longer.
fn patch_refusals(
    new: &OutputPatch,
    old: Option<&OutputPatch>,
    limits: LevelLimits,
    restoring: bool,
) -> Vec<ValidationIssue> {
    let oversize = |patch: &OutputPatch| {
        let outputs = patch.outputs.iter().map(|o| &o.chain);
        let devices = patch.device_outputs.iter().map(|d| &d.chain);
        outputs
            .chain(devices)
            .fold(0usize, |sum, c| sum.saturating_add(c.effects.oversize()))
    };
    let mut issues = patch_problems(new, limits);
    issues.retain(|issue| match &issue.kind {
        IssueKind::Effect {
            issue: EffectIssue::TooLarge { .. },
            ..
        } => !restoring && oversize(new) > old.map_or(0, oversize),
        kind => !kind.is_kept_state(),
    });
    issues
}

fn add_patch(
    ws: &mut Workspace,
    index: usize,
    patch: &OutputPatch,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.patches.iter().any(|p| p.id == patch.id) {
        return Err(CommandError::DuplicatePatchId(patch.id));
    }
    check_index(index, ws.patches.len(), true)?;
    // Load keeps an odd name, so an undo may put one back.
    if !restoring {
        check_name(&patch.name)?;
        check_output_names(&patch.outputs)?;
    }
    let limits = ws.settings.limits();
    let mut patch = patch.clone();
    if !restoring {
        patch.limit_levels(limits);
    }
    let issues = patch_refusals(&patch, None, limits, restoring);
    if !issues.is_empty() {
        return Err(CommandError::InvalidModel(issues));
    }
    ws.patches.insert(index, patch.clone());
    Ok(Command::RemovePatch {
        id: patch.id,
        even_if_used: true,
    })
}

fn remove_patch(
    ws: &mut Workspace,
    id: PatchId,
    even_if_used: bool,
) -> Result<Inverse, CommandError> {
    let at = patch_index(ws, id)?;
    if !even_if_used && let Some(cue) = patch_user(ws, id) {
        return Err(CommandError::PatchInUse { patch: id, cue });
    }
    let patch = ws.patches.remove(at);
    Ok(with_auditions(ws, Command::AddPatch { index: at, patch }))
}

fn set_patch_property(
    ws: &mut Workspace,
    id: PatchId,
    property: &PatchProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let limits = ws.settings.limits();
    let patch = ws
        .patches
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or(CommandError::PatchNotFound(id))?;
    let old = property.current(patch)?;
    if let PatchProperty::Name { value } = property
        && !restoring
        && *value != patch.name
    {
        check_name(value)?;
    }
    // Same rule as a patch name on every path that sets an output's name: an over-long or
    // control-character name is refused; an undo may put back what a loaded file had.
    if !restoring {
        match property {
            PatchProperty::OutputName { output, value }
                if patch.outputs.get(*output).is_some_and(|o| o.name != *value) =>
            {
                check_name(value)?;
            }
            PatchProperty::Outputs { value } => check_output_names(value)?,
            _ => {}
        }
    }
    let mut candidate = patch.clone();
    property.write(&mut candidate)?;
    // A level beyond the workspace limits is put at them (QLab limits every way a level is
    // set); an undo or redo puts back a level that was within them.
    if !restoring {
        candidate.limit_levels(limits);
    }
    let issues = patch_refusals(&candidate, Some(patch), limits, restoring);
    if !issues.is_empty() {
        return Err(CommandError::InvalidModel(issues));
    }
    if candidate == *patch {
        return Ok(no_change());
    }
    *patch = candidate;
    Ok(Command::SetPatchProperty { id, property: old })
}

fn patch_index(ws: &Workspace, id: PatchId) -> Result<usize, CommandError> {
    ws.patches
        .iter()
        .position(|p| p.id == id)
        .ok_or(CommandError::PatchNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// Network patches

/// One editable property of a network patch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NetworkPatchProperty {
    Name {
        value: String,
    },
    Host {
        value: String,
    },
    Port {
        value: u16,
    },
    Protocol {
        value: NetworkProtocol,
    },
    /// The network interface to send from; none: the system routes it.
    Interface {
        value: Option<String>,
    },
}

impl NetworkPatchProperty {
    fn current(&self, patch: &NetworkPatch) -> Self {
        match self {
            Self::Name { .. } => Self::Name {
                value: patch.name.clone(),
            },
            Self::Host { .. } => Self::Host {
                value: patch.host.clone(),
            },
            Self::Port { .. } => Self::Port { value: patch.port },
            Self::Protocol { .. } => Self::Protocol {
                value: patch.protocol,
            },
            Self::Interface { .. } => Self::Interface {
                value: patch.interface.clone(),
            },
        }
    }

    fn write(&self, patch: &mut NetworkPatch) {
        match self {
            Self::Name { value } => patch.name.clone_from(value),
            Self::Host { value } => patch.host.clone_from(value),
            Self::Port { value } => patch.port = *value,
            Self::Protocol { value } => patch.protocol = *value,
            Self::Interface { value } => patch.interface.clone_from(value),
        }
    }
}

fn add_network_patch(
    ws: &mut Workspace,
    index: usize,
    patch: &NetworkPatch,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.network_patches.iter().any(|p| p.id == patch.id) {
        return Err(CommandError::DuplicateNetworkPatchId(patch.id));
    }
    check_index(index, ws.network_patches.len(), true)?;
    // Load accepts any port, so an undo or rollback may put back a patch on port 0.
    if !restoring {
        check_port(patch.port)?;
        check_name(&patch.name)?;
        host_problem(&patch.host).map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))?;
        patch
            .interface
            .as_deref()
            .and_then(interface_problem)
            .map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))?;
    }
    ws.network_patches.insert(index, patch.clone());
    Ok(Command::RemoveNetworkPatch {
        id: patch.id,
        even_if_used: true,
    })
}

fn remove_network_patch(
    ws: &mut Workspace,
    id: NetworkPatchId,
    even_if_used: bool,
) -> Result<Inverse, CommandError> {
    let at = network_index(ws, id)?;
    if !even_if_used && let Some(cue) = network_patch_user(ws, id) {
        return Err(CommandError::NetworkPatchInUse { patch: id, cue });
    }
    let patch = ws.network_patches.remove(at);
    Ok(with_auditions(
        ws,
        Command::AddNetworkPatch { index: at, patch },
    ))
}

fn set_network_patch_property(
    ws: &mut Workspace,
    id: NetworkPatchId,
    property: &NetworkPatchProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let patch = ws
        .network_patches
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or(CommandError::NetworkPatchNotFound(id))?;
    let old = property.current(patch);
    // Unchanged is not an edit: nothing to refuse (a loaded port 0 or odd name committed again).
    if old == *property {
        return Ok(no_change());
    }
    if !restoring {
        match property {
            NetworkPatchProperty::Port { value } => check_port(*value)?,
            NetworkPatchProperty::Name { value } => check_name(value)?,
            NetworkPatchProperty::Host { value } => {
                host_problem(value).map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))?;
            }
            NetworkPatchProperty::Protocol { .. } => {}
            NetworkPatchProperty::Interface { value } => {
                value
                    .as_deref()
                    .and_then(interface_problem)
                    .map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))?;
            }
        }
    }
    property.write(patch);
    Ok(Command::SetNetworkPatchProperty { id, property: old })
}

/// Refuses a new name that load would warn about (length, control characters).
/// Every output's name checked as a patch name is.
fn check_output_names(outputs: &[PatchOutput]) -> Result<(), CommandError> {
    outputs.iter().try_for_each(|o| check_name(&o.name))
}

fn check_name(name: &str) -> Result<(), CommandError> {
    name_problem(name).map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))
}

fn check_port(port: u16) -> Result<(), CommandError> {
    if port == 0 {
        return Err(CommandError::InvalidValue("a port is 1 to 65535"));
    }
    Ok(())
}

fn network_index(ws: &Workspace, id: NetworkPatchId) -> Result<usize, CommandError> {
    ws.network_patches
        .iter()
        .position(|p| p.id == id)
        .ok_or(CommandError::NetworkPatchNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// MIDI patches

/// One editable property of a MIDI output patch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiPatchProperty {
    Name {
        value: String,
    },
    /// The MIDI device it sends to, by the name the system lists; none: unset.
    Device {
        value: Option<String>,
    },
}

impl MidiPatchProperty {
    fn current(&self, patch: &MidiPatch) -> Self {
        match self {
            Self::Name { .. } => Self::Name {
                value: patch.name.clone(),
            },
            Self::Device { .. } => Self::Device {
                value: patch.device.clone(),
            },
        }
    }

    fn write(&self, patch: &mut MidiPatch) {
        match self {
            Self::Name { value } => patch.name.clone_from(value),
            Self::Device { value } => patch.device.clone_from(value),
        }
    }

    fn check(&self) -> Result<(), CommandError> {
        match self {
            Self::Name { value } => check_name(value),
            Self::Device { value } => check_midi_device(value.as_deref()),
        }
    }
}

fn check_midi_device(device: Option<&str>) -> Result<(), CommandError> {
    device
        .and_then(midi_device_problem)
        .map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))
}

fn add_midi_patch(
    ws: &mut Workspace,
    index: usize,
    patch: &MidiPatch,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.midi_patches.iter().any(|p| p.id == patch.id) {
        return Err(CommandError::DuplicateMidiPatchId(patch.id));
    }
    check_index(index, ws.midi_patches.len(), true)?;
    if !restoring {
        if ws.midi_patches.len() >= MAX_MIDI_PATCHES {
            return Err(CommandError::InvalidValue(
                "a workspace has at most 256 MIDI patches",
            ));
        }
        check_name(&patch.name)?;
        check_midi_device(patch.device.as_deref())?;
    }
    ws.midi_patches.insert(index, patch.clone());
    Ok(Command::RemoveMidiPatch {
        id: patch.id,
        even_if_used: true,
    })
}

fn remove_midi_patch(
    ws: &mut Workspace,
    id: MidiPatchId,
    even_if_used: bool,
) -> Result<Inverse, CommandError> {
    let at = midi_index(ws, id)?;
    if !even_if_used && let Some(cue) = midi_patch_user(ws, id) {
        return Err(CommandError::MidiPatchInUse { patch: id, cue });
    }
    let patch = ws.midi_patches.remove(at);
    Ok(with_auditions(
        ws,
        Command::AddMidiPatch { index: at, patch },
    ))
}

fn set_midi_patch_property(
    ws: &mut Workspace,
    id: MidiPatchId,
    property: &MidiPatchProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let patch = ws
        .midi_patches
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or(CommandError::MidiPatchNotFound(id))?;
    let old = property.current(patch);
    if old == *property {
        return Ok(no_change());
    }
    if !restoring {
        property.check()?;
    }
    property.write(patch);
    Ok(Command::SetMidiPatchProperty { id, property: old })
}

fn midi_index(ws: &Workspace, id: MidiPatchId) -> Result<usize, CommandError> {
    ws.midi_patches
        .iter()
        .position(|p| p.id == id)
        .ok_or(CommandError::MidiPatchNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// Audio input patches

/// One editable property of an audio input patch (CT-02).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputPatchProperty {
    Name {
        value: String,
    },
    /// The input device it reads.
    Device {
        value: InputDevice,
    },
}

impl InputPatchProperty {
    fn current(&self, patch: &InputPatch) -> Self {
        match self {
            Self::Name { .. } => Self::Name {
                value: patch.name.clone(),
            },
            Self::Device { .. } => Self::Device {
                value: patch.device.clone(),
            },
        }
    }

    fn write(&self, patch: &mut InputPatch) {
        match self {
            Self::Name { value } => patch.name.clone_from(value),
            Self::Device { value } => patch.device.clone_from(value),
        }
    }

    fn check(&self) -> Result<(), CommandError> {
        match self {
            Self::Name { value } => check_name(value),
            Self::Device { value } => check_input_device(value),
        }
    }
}

fn check_input_device(device: &InputDevice) -> Result<(), CommandError> {
    input_device_problem(device).map_or(Ok(()), |why| Err(CommandError::InvalidValue(why)))
}

fn add_input_patch(
    ws: &mut Workspace,
    index: usize,
    patch: &InputPatch,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.input_patches.iter().any(|p| p.id == patch.id) {
        return Err(CommandError::DuplicateInputPatchId(patch.id));
    }
    check_index(index, ws.input_patches.len(), true)?;
    if !restoring {
        if ws.input_patches.len() >= MAX_INPUT_PATCHES {
            return Err(CommandError::InvalidValue(
                "a workspace has at most 256 input patches",
            ));
        }
        check_name(&patch.name)?;
        check_input_device(&patch.device)?;
    }
    ws.input_patches.insert(index, patch.clone());
    Ok(Command::RemoveInputPatch {
        id: patch.id,
        even_if_used: true,
    })
}

fn remove_input_patch(
    ws: &mut Workspace,
    id: InputPatchId,
    even_if_used: bool,
) -> Result<Inverse, CommandError> {
    let at = input_index(ws, id)?;
    if !even_if_used && let Some(cue) = input_patch_user(ws, id) {
        return Err(CommandError::InputPatchInUse { patch: id, cue });
    }
    let patch = ws.input_patches.remove(at);
    Ok(Command::AddInputPatch { index: at, patch })
}

fn set_input_patch_property(
    ws: &mut Workspace,
    id: InputPatchId,
    property: &InputPatchProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let patch = ws
        .input_patches
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or(CommandError::InputPatchNotFound(id))?;
    let old = property.current(patch);
    if old == *property {
        return Ok(no_change());
    }
    if !restoring {
        property.check()?;
    }
    property.write(patch);
    Ok(Command::SetInputPatchProperty { id, property: old })
}

fn input_index(ws: &Workspace, id: InputPatchId) -> Result<usize, CommandError> {
    ws.input_patches
        .iter()
        .position(|p| p.id == id)
        .ok_or(CommandError::InputPatchNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// Stages

fn add_stage(
    ws: &mut Workspace,
    index: usize,
    stage: &Stage,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.stages.iter().any(|s| s.id == stage.id) {
        return Err(CommandError::DuplicateStageId(stage.id));
    }
    check_index(index, ws.stages.len(), true)?;
    if ws.stages.len() >= MAX_STAGES {
        return Err(CommandError::InvalidValue(
            "a workspace has at most 64 stages",
        ));
    }
    // Load clamps size and layer and repairs regions, so a stage in a workspace always passes;
    // only its name may be one load keeps with a warning, which an undo must be able to put back.
    if let Some(why) = stage_problem(stage)
        && !(restoring
            && stage.size_ok()
            && stage.layer <= MAX_STAGE_LAYER
            && regions_problem(stage).is_none())
    {
        return Err(CommandError::InvalidValue(why));
    }
    if let Some(why) = region_routes_problem(&stage.regions, &ws.routes) {
        return Err(CommandError::InvalidValue(why));
    }
    if let Some(region) = stage
        .regions
        .iter()
        .find(|r| find_region(ws, r.id).is_some())
    {
        return Err(CommandError::DuplicateRegionId(region.id));
    }
    warp_budget(ws, &[], &stage.regions)?;
    ws.stages.insert(index, stage.clone());
    Ok(Command::RemoveStage { id: stage.id })
}

fn remove_stage(ws: &mut Workspace, id: StageId) -> Result<Inverse, CommandError> {
    let at = stage_index(ws, id)?;
    let stage = ws.stages.remove(at);
    Ok(with_auditions(ws, Command::AddStage { index: at, stage }))
}

fn set_stage_property(
    ws: &mut Workspace,
    id: StageId,
    property: &StageProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let at = stage_index(ws, id)?;
    let stage = ws.stages.get(at).ok_or(CommandError::StageNotFound(id))?;
    let old = property.current(stage);
    let mut changed = stage.clone();
    property.write(&mut changed);
    let name_only = matches!(property, StageProperty::Name { .. });
    if let Some(why) = stage_problem(&changed)
        && !(restoring && name_only)
    {
        return Err(CommandError::InvalidValue(why));
    }
    if let StageProperty::Size {
        regions: Some(regions),
        ..
    } = property
    {
        // Regions given whole (an undo of a resize) must be the stage's own, on routes there.
        if let Some(why) = region_routes_problem(regions, &ws.routes) {
            return Err(CommandError::InvalidValue(why));
        }
        let mut theirs: Vec<RegionId> = stage.regions.iter().map(|r| r.id).collect();
        let mut given: Vec<RegionId> = regions.iter().map(|r| r.id).collect();
        theirs.sort();
        given.sort();
        if theirs != given {
            return Err(CommandError::InvalidValue(
                "a resize names the stage's own regions",
            ));
        }
        warp_budget(ws, &stage.regions, regions)?;
    }
    let Some(stage) = ws.stages.get_mut(at) else {
        return Err(CommandError::StageNotFound(id));
    };
    if changed == *stage {
        return Ok(no_change());
    }
    *stage = changed;
    Ok(Command::SetStageProperty { id, property: old })
}

// ---------------------------------------------------------------------------------------------
// Output routes and regions

fn route_index(ws: &Workspace, id: RouteId) -> Result<usize, CommandError> {
    ws.routes
        .iter()
        .position(|r| r.id == id)
        .ok_or(CommandError::RouteNotFound(id))
}

/// The stage index and region index of region `id`, wherever it is.
fn find_region(ws: &Workspace, id: RegionId) -> Option<(usize, usize)> {
    ws.stages.iter().enumerate().find_map(|(s, stage)| {
        stage
            .regions
            .iter()
            .position(|r| r.id == id)
            .map(|r| (s, r))
    })
}

fn add_route(
    ws: &mut Workspace,
    index: usize,
    route: &OutputRoute,
    regions: &[RegionId],
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.routes.iter().any(|r| r.id == route.id) {
        return Err(CommandError::DuplicateRouteId(route.id));
    }
    check_index(index, ws.routes.len(), true)?;
    if ws.routes.len() >= MAX_ROUTES {
        return Err(CommandError::InvalidValue(
            "a workspace has at most 64 output routes",
        ));
    }
    // Load repairs size and rotation; only a name load keeps may come back on an undo.
    let mut checked = route.clone();
    if restoring {
        checked.name = "Output".to_owned();
    }
    if let Some(why) = route_problem(&checked) {
        return Err(CommandError::InvalidValue(why));
    }
    let mut places = Vec::with_capacity(regions.len());
    for id in regions {
        let place = find_region(ws, *id).ok_or(CommandError::RegionNotFound(*id))?;
        let routed = ws
            .stages
            .get(place.0)
            .and_then(|s| s.regions.get(place.1))
            .is_some_and(|r| r.route.is_some());
        if routed {
            return Err(CommandError::InvalidValue(
                "a region given to a new route is already on a route",
            ));
        }
        places.push(place);
    }
    let mut route = route.clone();
    if route.guide_colour.is_none() {
        route.guide_colour = Some(next_guide_colour(&ws.routes));
    }
    ws.routes.insert(index, route.clone());
    for (s, r) in places {
        if let Some(region) = ws.stages.get_mut(s).and_then(|s| s.regions.get_mut(r)) {
            region.route = Some(route.id);
        }
    }
    Ok(Command::RemoveRoute { id: route.id })
}

fn remove_route(ws: &mut Workspace, id: RouteId) -> Result<Inverse, CommandError> {
    let at = route_index(ws, id)?;
    let route = ws.routes.remove(at);
    let mut regions = Vec::new();
    for region in ws.stages.iter_mut().flat_map(|s| s.regions.iter_mut()) {
        if region.route == Some(id) {
            region.route = None;
            regions.push(region.id);
        }
    }
    Ok(Command::AddRoute {
        index: at,
        route,
        regions,
    })
}

fn set_route_property(
    ws: &mut Workspace,
    id: RouteId,
    property: &RouteProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let at = route_index(ws, id)?;
    let fallback = next_guide_colour_except(&ws.routes, at);
    let route = ws
        .routes
        .get_mut(at)
        .ok_or(CommandError::RouteNotFound(id))?;
    let old = property.current(route);
    let mut changed = route.clone();
    property.write(&mut changed);
    if changed.guide_colour.is_none() {
        // Back to a default: one no other route has (this route's own colour does not count).
        changed.guide_colour = Some(fallback);
    }
    // Only a name typed now is checked as a name: undo may put back any name it held, and a
    // route a show file loaded with a blank name can still have its size, turn or scaling edited.
    let typed_name = matches!(property, RouteProperty::Name { .. }) && !restoring;
    let problem = if typed_name {
        route_problem(&changed)
    } else {
        route_shape_problem(&changed)
    };
    if let Some(why) = problem {
        return Err(CommandError::InvalidValue(why));
    }
    if changed.warp == WarpKind::Unknown {
        return Err(CommandError::InvalidValue(
            "a warp is perspective, linear or bezier",
        ));
    }
    if changed == *route {
        return Ok(no_change());
    }
    *route = changed;
    Ok(Command::SetRouteProperty { id, property: old })
}

fn add_region(
    ws: &mut Workspace,
    stage: StageId,
    index: usize,
    region: &Region,
) -> Result<Inverse, CommandError> {
    let at = stage_index(ws, stage)?;
    if find_region(ws, region.id).is_some() {
        return Err(CommandError::DuplicateRegionId(region.id));
    }
    if let Some(why) = region_routes_problem([region], &ws.routes) {
        return Err(CommandError::InvalidValue(why));
    }
    let s = ws
        .stages
        .get_mut(at)
        .ok_or(CommandError::StageNotFound(stage))?;
    check_index(index, s.regions.len(), true)?;
    if s.regions.len() >= MAX_REGIONS {
        return Err(CommandError::InvalidValue("a stage has at most 16 regions"));
    }
    if !region.inside((s.width, s.height)) {
        return Err(CommandError::InvalidValue(
            "a region lies wholly inside its stage",
        ));
    }
    if let Some(why) = region.warp.as_ref().and_then(Warp::problem) {
        return Err(CommandError::InvalidValue(why));
    }
    if let Some(why) = region.blend.problem(region.width, region.height) {
        return Err(CommandError::InvalidValue(why));
    }
    warp_budget(ws, &[], std::slice::from_ref(region))?;
    let Some(s) = ws.stages.get_mut(at) else {
        return Err(CommandError::StageNotFound(stage));
    };
    s.regions.insert(index, region.clone());
    Ok(Command::RemoveRegion {
        stage,
        id: region.id,
    })
}

/// The stage `stage`'s region `id`, as (stage index, region index).
fn region_on(ws: &Workspace, stage: StageId, id: RegionId) -> Result<(usize, usize), CommandError> {
    let s = stage_index(ws, stage)?;
    let r = ws
        .stages
        .get(s)
        .and_then(|st| st.regions.iter().position(|r| r.id == id))
        .ok_or(CommandError::RegionNotFound(id))?;
    Ok((s, r))
}

fn remove_region(
    ws: &mut Workspace,
    stage: StageId,
    id: RegionId,
) -> Result<Inverse, CommandError> {
    let (s, r) = region_on(ws, stage, id)?;
    let st = ws
        .stages
        .get_mut(s)
        .ok_or(CommandError::StageNotFound(stage))?;
    if r >= st.regions.len() {
        return Err(CommandError::RegionNotFound(id));
    }
    let region = st.regions.remove(r);
    Ok(Command::AddRegion {
        stage,
        index: r,
        region,
    })
}

fn set_region_property(
    ws: &mut Workspace,
    stage: StageId,
    id: RegionId,
    property: &RegionProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let (s, r) = region_on(ws, stage, id)?;
    if let RegionProperty::Route { value } = property
        && let Some(why) = region_routes_problem(
            [&Region {
                id,
                route: *value,
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                blend: crate::EdgeBlend::default(),
                warp: None,
            }],
            &ws.routes,
        )
    {
        return Err(CommandError::InvalidValue(why));
    }
    let region = ws
        .stages
        .get(s)
        .and_then(|st| st.regions.get(r))
        .ok_or(CommandError::RegionNotFound(id))?;
    let kind = region
        .route
        .and_then(|route| ws.routes.iter().find(|x| x.id == route))
        .map_or(WarpKind::Perspective, |route| route.warp);
    // Mesh splits are the warp re-meshed as the route draws it.
    let resolved;
    let property = match property {
        RegionProperty::MeshSplits { columns, rows } => {
            if !splits_ok(*columns) || !splits_ok(*rows) {
                return Err(CommandError::InvalidValue(
                    "mesh splits are 1, 2, 4, 8, 16 or 32",
                ));
            }
            let from = region.warp.clone().unwrap_or_else(|| Warp::identity(1, 1));
            resolved = RegionProperty::Warp {
                value: from.split(kind, *columns, *rows),
            };
            &resolved
        }
        other => other,
    };
    let mut changed = region.clone();
    property.write(&mut changed);
    if let Some(warp) = &mut changed.warp {
        if let Some(why) = warp.problem() {
            return Err(CommandError::InvalidValue(why));
        }
        // A route that draws only the nodes keeps the handles on straight lines between them, so a
        // later Bézier starts from the shape the operator saw. An undo or redo puts back exactly
        // what was there (a Bézier curve kept while the route drew Perspective).
        if matches!(property, RegionProperty::Warp { .. }) && kind != WarpKind::Bezier && !restoring
        {
            warp.straighten();
        }
    }
    if changed.warp.as_ref().is_some_and(Warp::is_identity) {
        changed.warp = None;
    }
    warp_budget(
        ws,
        std::slice::from_ref(region),
        std::slice::from_ref(&changed),
    )?;
    let st = ws
        .stages
        .get_mut(s)
        .ok_or(CommandError::StageNotFound(stage))?;
    let size = (st.width, st.height);
    let region = st
        .regions
        .get_mut(r)
        .ok_or(CommandError::RegionNotFound(id))?;
    let old = property.current(region);
    if !changed.inside(size) {
        return Err(CommandError::InvalidValue(
            "a region lies wholly inside its stage",
        ));
    }
    // Typed widths past the region are refused; a resize cuts them (`RegionProperty::write`).
    if let RegionProperty::Blend { value } = property
        && let Some(why) = value.problem(changed.width, changed.height)
    {
        return Err(CommandError::InvalidValue(why));
    }
    if changed == *region {
        return Ok(no_change());
    }
    *region = changed;
    Ok(Command::SetRegionProperty {
        stage,
        id,
        property: old,
    })
}

/// Refuses an edit that takes the workspace past [`MAX_WARP_POINTS`] or [`MAX_WARPED_REGIONS`]:
/// `before` the regions it replaces, `after` those it puts in. An edit that adds no warp points
/// and no warped region is never refused on that count (a workspace a file loaded with more keeps
/// working).
fn warp_budget(ws: &Workspace, before: &[Region], after: &[Region]) -> Result<(), CommandError> {
    let all = || ws.stages.iter().flat_map(|s| &s.regions);
    let (was, will) = (warp_points(before), warp_points(after));
    if will > was && warp_points(all()).saturating_sub(was).saturating_add(will) > MAX_WARP_POINTS {
        return Err(CommandError::InvalidValue(
            "a workspace holds at most 40000 warp points: use fewer mesh splits",
        ));
    }
    let (was, will) = (warped_regions(before), warped_regions(after));
    if will > was
        && warped_regions(all())
            .saturating_sub(was)
            .saturating_add(will)
            > MAX_WARPED_REGIONS
    {
        return Err(CommandError::InvalidValue(
            "a workspace warps at most 32 regions",
        ));
    }
    Ok(())
}

fn stage_index(ws: &Workspace, id: StageId) -> Result<usize, CommandError> {
    ws.stages
        .iter()
        .position(|s| s.id == id)
        .ok_or(CommandError::StageNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// Workspace name

/// Renames the workspace (the `name` of `Upsert::Settings`). Not the file: Save As names that.
fn rename_workspace(
    ws: &mut Workspace,
    name: &str,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    // An unchanged name is not an edit, so a loaded odd one is not refused when committed again.
    if ws.name == name {
        return Ok(no_change());
    }
    if !restoring {
        check_name(name)?;
    }
    let old = std::mem::replace(&mut ws.name, name.to_owned());
    Ok(Command::RenameWorkspace { name: old })
}

// ---------------------------------------------------------------------------------------------
// Cue lists

/// Adds an empty cue list, or a cart with `cart`'s grid.
fn add_cue_list(
    ws: &mut Workspace,
    index: usize,
    id: CueListId,
    name: &str,
    cart: Option<CartGrid>,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if ws.cue_lists.iter().any(|l| l.id == id) {
        return Err(CommandError::DuplicateCueListId(id));
    }
    check_index(index, ws.cue_lists.len(), true)?;
    if !restoring {
        check_name(name)?;
    }
    if cart.is_some_and(|grid| !grid.in_range()) {
        return Err(CART_SIZE);
    }
    ws.cue_lists.insert(
        index,
        crate::model::CueList {
            number: None,
            id,
            name: name.to_owned(),
            cues: Vec::new(),
            timecode: Default::default(),
            cart,
            settings: Default::default(),
        },
    );
    Ok(Command::RemoveCueList { id })
}

const CART_SIZE: CommandError =
    CommandError::InvalidValue("a cart has 1 to 15 rows and 1 to 15 columns");

/// Removes a list or cart with its cues. A workspace keeps at least one cue list that is not a
/// cart: GO and the playhead need one.
fn remove_cue_list(ws: &mut Workspace, id: CueListId) -> Result<Inverse, CommandError> {
    let at = list_index(ws, id)?;
    let lists = ws.cue_lists.iter().filter(|l| !l.is_cart()).count();
    if ws.cue_lists.get(at).is_some_and(|l| !l.is_cart()) && lists == 1 {
        return Err(CommandError::LastCueList(id));
    }
    let list = ws.cue_lists.remove(at);
    let add = match list.cart {
        Some(grid) => Command::AddCart {
            index: at,
            id,
            name: list.name,
            grid,
        },
        None => Command::AddCueList {
            index: at,
            id,
            name: list.name,
        },
    };
    // The list's number goes back with it (restoring skips the repeat check, as another list
    // may hold it by then); the cues follow. One step either way.
    let mut commands = vec![add];
    if list.number.is_some() {
        commands.push(Command::SetCueListNumber {
            id,
            number: list.number,
        });
    }
    if !list.timecode.is_default() {
        commands.push(Command::SetCueListTimecode {
            id,
            timecode: list.timecode,
        });
    }
    commands.extend(crate::command::list_settings_commands(id, *list.settings));
    if !list.cues.is_empty() {
        commands.push(Command::Paste {
            at: Position {
                list: id,
                parent: None,
                index: 0,
            },
            cues: list.cues,
        });
    }
    if commands.len() == 1 {
        return Ok(commands.remove(0));
    }
    Ok(Command::Transaction { commands })
}

fn rename_cue_list(
    ws: &mut Workspace,
    id: CueListId,
    name: &str,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let list = ws
        .cue_lists
        .iter_mut()
        .find(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))?;
    if list.name == name {
        return Ok(no_change());
    }
    if !restoring {
        check_name(name)?;
    }
    let old = std::mem::replace(&mut list.name, name.to_owned());
    Ok(Command::RenameCueList { id, name: old })
}

fn set_cue_list_timecode(
    ws: &mut Workspace,
    id: CueListId,
    timecode: &crate::TimecodeSync,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if !restoring {
        let mut checked = timecode.clone();
        if !checked.repair().is_empty() || checked != *timecode {
            return Err(CommandError::InvalidValue(
                "a cue list's timecode channel is 1 to 64, its freewheel time 0 to 2 seconds, \
                 its lookback time 0 to a day, and its MIDI input a name that can be stored",
            ));
        }
    }
    let list = ws
        .cue_lists
        .iter_mut()
        .find(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))?;
    if list.timecode == *timecode {
        return Ok(no_change());
    }
    let old = std::mem::replace(&mut list.timecode, timecode.clone());
    Ok(Command::SetCueListTimecode { id, timecode: old })
}

/// Sets a cart's grid; refused when it would leave a cue's tile off it.
fn set_cart_grid(
    ws: &mut Workspace,
    id: CueListId,
    grid: CartGrid,
) -> Result<Inverse, CommandError> {
    if !grid.in_range() {
        return Err(CART_SIZE);
    }
    let list = ws
        .cue_lists
        .iter_mut()
        .find(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))?;
    let old = list.cart.ok_or(CommandError::NotACart(id))?;
    if old == grid {
        return Ok(no_change());
    }
    if let Some(cue) = list
        .cues
        .iter()
        .find(|c| !c.cart_position.is_some_and(|t| grid.holds(t)))
    {
        return Err(CommandError::CartTooSmall {
            cue: cue.id,
            label: cue_label(cue),
        });
    }
    list.cart = Some(grid);
    Ok(Command::SetCartGrid { id, grid: old })
}

/// A cue as a refusal names it to the operator: `cue 3 “Name”`, the number or the name alone, or its
/// type when it has neither.
fn cue_label(cue: &crate::cue::Cue) -> String {
    let name = cue.display_name();
    match (
        cue.number.as_deref().filter(|n| !n.is_empty()),
        name.is_empty(),
    ) {
        (Some(number), false) => format!("cue {number} “{name}”"),
        (Some(number), true) => format!("cue {number}"),
        (None, false) => format!("cue “{name}”"),
        (None, true) => format!(
            "{} cue with no number or name",
            cue.kind.type_name().replace('_', " ")
        ),
    }
}

fn set_cue_list_number(
    ws: &mut Workspace,
    id: CueListId,
    number: &Option<String>,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    if let Some(n) = number
        && !restoring
    {
        if n.is_empty() {
            return Err(CommandError::InvalidValue(
                "a cue list's number is not empty",
            ));
        }
        check_name(n)?;
        if ws
            .cue_lists
            .iter()
            .any(|l| l.id != id && l.number.as_deref() == Some(n.as_str()))
        {
            return Err(CommandError::InvalidValue(
                "another cue list has that number",
            ));
        }
    }
    let list = ws
        .cue_lists
        .iter_mut()
        .find(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))?;
    if list.number == *number {
        return Ok(no_change());
    }
    let old = std::mem::replace(&mut list.number, number.clone());
    Ok(Command::SetCueListNumber { id, number: old })
}

fn list_index(ws: &Workspace, id: CueListId) -> Result<usize, CommandError> {
    ws.cue_lists
        .iter()
        .position(|l| l.id == id)
        .ok_or(CommandError::CueListNotFound(id))
}

// ---------------------------------------------------------------------------------------------
// Shared

/// `index` may be `len` when adding (the end), else the last place.
fn check_index(index: usize, len: usize, adding: bool) -> Result<(), CommandError> {
    let last = if adding { len } else { len.saturating_sub(1) };
    if index > last {
        return Err(CommandError::IndexOutOfRange { index, len: last });
    }
    Ok(())
}

/// Moves the item at `from` to `index` (counted after taking it out). Returns whether it moved.
fn reposition<T>(items: &mut Vec<T>, from: usize, index: usize) -> Result<bool, CommandError> {
    check_index(index, items.len(), false)?;
    if from == index {
        return Ok(false);
    }
    let item = items.remove(from);
    items.insert(index, item);
    Ok(true)
}

/// The first cue that plays through output patch `id`.
pub(crate) fn patch_user(ws: &Workspace, id: PatchId) -> Option<CueId> {
    first_cue(ws, |k| {
        matches!(
            k,
            CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Mic { .. }
        ) && k.sound_patch() == Some(id)
    })
}

pub(crate) fn network_patch_user(ws: &Workspace, id: NetworkPatchId) -> Option<CueId> {
    first_cue(
        ws,
        |k| matches!(k, CueKind::Network { destination, .. } if *destination == id),
    )
}

pub(crate) fn midi_patch_user(ws: &Workspace, id: MidiPatchId) -> Option<CueId> {
    first_cue(
        ws,
        |k| matches!(k, CueKind::Midi { patch: Some(p), .. } if *p == id),
    )
}

pub(crate) fn input_patch_user(ws: &Workspace, id: InputPatchId) -> Option<CueId> {
    first_cue(
        ws,
        |k| matches!(k, CueKind::Mic { input_patch: Some(p), .. } if *p == id),
    )
}

/// The first cue whose picture goes to stage `id`.
pub(crate) fn stage_cue(ws: &Workspace, id: StageId) -> Option<CueId> {
    first_cue(
        ws,
        |k| matches!(k, CueKind::Video { stage: Some(s), .. } | CueKind::Text { stage: Some(s), .. } if *s == id),
    )
}

fn first_cue(ws: &Workspace, uses: impl Fn(&CueKind) -> bool) -> Option<CueId> {
    let mut found = None;
    for list in &ws.cue_lists {
        visit(&list.cues, &mut |cue| {
            if found.is_none() && uses(&cue.kind) {
                found = Some(cue.id);
            }
        });
        if found.is_some() {
            break;
        }
    }
    found
}

/// Applies the commands of this module. `None` if `command` is not one of them.
pub(crate) fn apply_model(
    ws: &mut Workspace,
    command: &Command,
    restoring: bool,
) -> Option<Result<Inverse, CommandError>> {
    Some(match command {
        Command::SetWorkspaceSetting { setting } => set_setting(ws, setting, restoring),
        Command::AddOscPasscode {
            index,
            passcode,
            rights,
        } => add_osc_passcode(ws, *index, passcode, *rights, restoring),
        Command::RemoveOscPasscode { passcode } => remove_osc_passcode(ws, passcode),
        Command::SetOscRights { target, rights } => set_osc_rights(ws, target, *rights),
        Command::AddPatch { index, patch } => add_patch(ws, *index, patch, restoring),
        Command::RemovePatch { id, even_if_used } => remove_patch(ws, *id, *even_if_used),
        Command::MovePatch { id, index } => patch_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.patches, from, *index)?;
            Ok(if moved {
                Command::MovePatch {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetPatchProperty { id, property } => {
            set_patch_property(ws, *id, property, restoring)
        }
        Command::AddNetworkPatch { index, patch } => {
            add_network_patch(ws, *index, patch, restoring)
        }
        Command::RemoveNetworkPatch { id, even_if_used } => {
            remove_network_patch(ws, *id, *even_if_used)
        }
        Command::MoveNetworkPatch { id, index } => network_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.network_patches, from, *index)?;
            Ok(if moved {
                Command::MoveNetworkPatch {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetNetworkPatchProperty { id, property } => {
            set_network_patch_property(ws, *id, property, restoring)
        }
        Command::AddMidiPatch { index, patch } => add_midi_patch(ws, *index, patch, restoring),
        Command::RemoveMidiPatch { id, even_if_used } => remove_midi_patch(ws, *id, *even_if_used),
        Command::MoveMidiPatch { id, index } => midi_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.midi_patches, from, *index)?;
            Ok(if moved {
                Command::MoveMidiPatch {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetMidiPatchProperty { id, property } => {
            set_midi_patch_property(ws, *id, property, restoring)
        }
        Command::AddInputPatch { index, patch } => add_input_patch(ws, *index, patch, restoring),
        Command::RemoveInputPatch { id, even_if_used } => {
            remove_input_patch(ws, *id, *even_if_used)
        }
        Command::MoveInputPatch { id, index } => input_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.input_patches, from, *index)?;
            Ok(if moved {
                Command::MoveInputPatch {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetInputPatchProperty { id, property } => {
            set_input_patch_property(ws, *id, property, restoring)
        }
        Command::AddStage { index, stage } => add_stage(ws, *index, stage, restoring),
        Command::RemoveStage { id } => remove_stage(ws, *id),
        Command::MoveStage { id, index } => stage_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.stages, from, *index)?;
            Ok(if moved {
                Command::MoveStage {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetStageProperty { id, property } => {
            set_stage_property(ws, *id, property, restoring)
        }
        Command::AddRoute {
            index,
            route,
            regions,
        } => add_route(ws, *index, route, regions, restoring),
        Command::RemoveRoute { id } => remove_route(ws, *id),
        Command::MoveRoute { id, index } => route_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.routes, from, *index)?;
            Ok(if moved {
                Command::MoveRoute {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::SetRouteProperty { id, property } => {
            set_route_property(ws, *id, property, restoring)
        }
        Command::AddRegion {
            stage,
            index,
            region,
        } => add_region(ws, *stage, *index, region),
        Command::RemoveRegion { stage, id } => remove_region(ws, *stage, *id),
        Command::SetRegionProperty {
            stage,
            id,
            property,
        } => set_region_property(ws, *stage, *id, property, restoring),
        Command::AddCueList { index, id, name } => {
            add_cue_list(ws, *index, *id, name, None, restoring)
        }
        Command::AddCart {
            index,
            id,
            name,
            grid,
        } => add_cue_list(ws, *index, *id, name, Some(*grid), restoring),
        Command::SetCartGrid { id, grid } => set_cart_grid(ws, *id, *grid),
        Command::RemoveCueList { id } => remove_cue_list(ws, *id),
        Command::MoveCueList { id, index } => list_index(ws, *id).and_then(|from| {
            let moved = reposition(&mut ws.cue_lists, from, *index)?;
            Ok(if moved {
                Command::MoveCueList {
                    id: *id,
                    index: from,
                }
            } else {
                no_change()
            })
        }),
        Command::RenameCueList { id, name } => rename_cue_list(ws, *id, name, restoring),
        Command::SetCueListNumber { id, number } => set_cue_list_number(ws, *id, number, restoring),
        Command::SetCueListTimecode { id, timecode } => {
            set_cue_list_timecode(ws, *id, timecode, restoring)
        }
        Command::SetCueListProperty { id, property } => {
            crate::command::set_list_property(ws, *id, property, restoring)
        }
        Command::RenameWorkspace { name } => rename_workspace(ws, name, restoring),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Coalescing

impl Command {
    /// Whether the command changes only a view aid: saved with the show, but no undo step
    /// (`History` applies it and records nothing). An output route's guide colour.
    pub fn is_view_aid(&self) -> bool {
        matches!(
            self,
            Self::SetRouteProperty {
                property: crate::video::RouteProperty::GuideColour { .. },
                ..
            }
        )
    }

    /// What value a pure value-setting command sets, as a hashable key (its kind, the item,
    /// and which field of it); `None` for any other command, and for the patch edits that change
    /// the layout. Two commands with equal keys set the same value.
    pub(crate) fn value_key(&self) -> Option<(u8, uuid::Uuid, u64)> {
        use std::hash::{Hash, Hasher};
        let hash = |parts: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            parts(&mut h);
            h.finish()
        };
        Some(match self {
            Self::SetCueProperty { id, property } => (
                0,
                id.0,
                hash(&|h| {
                    std::mem::discriminant(property).hash(h);
                    property.effect_list().hash(h);
                }),
            ),
            Self::SetWorkspaceSetting { setting } => (
                1,
                uuid::Uuid::nil(),
                hash(&|h| {
                    std::mem::discriminant(setting).hash(h);
                    if let WorkspaceSetting::Hotkey { key, .. } = setting {
                        (*key as u8).hash(h);
                    }
                    if let WorkspaceSetting::Audition { row } = setting {
                        row.name().hash(h);
                    }
                }),
            ),
            Self::SetPatchProperty { id, property } => {
                let output = match property {
                    PatchProperty::ChannelCount { .. } | PatchProperty::Outputs { .. } => {
                        return None;
                    }
                    PatchProperty::OutputLevel { output, .. }
                    | PatchProperty::OutputMute { output, .. }
                    | PatchProperty::OutputPolarity { output, .. }
                    | PatchProperty::OutputName { output, .. } => (*output, 0),
                    PatchProperty::Effects { at, .. } | PatchProperty::Channels { at, .. } => {
                        at.slot()
                    }
                    _ => (usize::MAX, 0),
                };
                (
                    2,
                    id.0,
                    hash(&|h| {
                        std::mem::discriminant(property).hash(h);
                        output.hash(h);
                    }),
                )
            }
            Self::SetNetworkPatchProperty { id, property } => {
                (3, id.0, hash(&|h| std::mem::discriminant(property).hash(h)))
            }
            Self::SetMidiPatchProperty { id, property } => {
                (9, id.0, hash(&|h| std::mem::discriminant(property).hash(h)))
            }
            Self::SetInputPatchProperty { id, property } => (
                10,
                id.0,
                hash(&|h| std::mem::discriminant(property).hash(h)),
            ),
            Self::RenameCueList { id, .. } => (4, id.0, 0),
            Self::SetCueListNumber { id, .. } => (4, id.0, 1),
            Self::SetCueListTimecode { id, .. } => (4, id.0, 2),
            Self::SetCartGrid { id, .. } => (4, id.0, 3),
            Self::SetCueListProperty { id, property } => (
                11,
                id.0,
                hash(&|h| std::mem::discriminant(property).hash(h)),
            ),
            Self::SetStageProperty { id, property } => {
                (6, id.0, hash(&|h| std::mem::discriminant(property).hash(h)))
            }
            Self::SetRouteProperty { id, property } => {
                (7, id.0, hash(&|h| std::mem::discriminant(property).hash(h)))
            }
            Self::SetRegionProperty { id, property, .. } => {
                (8, id.0, hash(&|h| std::mem::discriminant(property).hash(h)))
            }
            Self::RenameWorkspace { .. } => (5, uuid::Uuid::nil(), 0),
            _ => return None,
        })
    }

    /// Whether `self` and `other` each set the same single value, so that applying the older of
    /// the two undoes both. Only such pairs merge into one undo step (`History` coalescing).
    pub(crate) fn same_slot(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::SetCueProperty { id: a, property: p },
                Self::SetCueProperty { id: b, property: q },
            ) => a == b && p.same_slot(q),
            (
                Self::SetWorkspaceSetting { setting: a },
                Self::SetWorkspaceSetting { setting: b },
            ) => a.same_slot(b),
            (
                Self::SetPatchProperty { id: a, property: p },
                Self::SetPatchProperty { id: b, property: q },
            ) => a == b && p.same_slot(q),
            (
                Self::SetNetworkPatchProperty { id: a, property: p },
                Self::SetNetworkPatchProperty { id: b, property: q },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (
                Self::SetMidiPatchProperty { id: a, property: p },
                Self::SetMidiPatchProperty { id: b, property: q },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (Self::MoveMidiPatch { id: a, .. }, Self::MoveMidiPatch { id: b, .. }) => a == b,
            (
                Self::SetInputPatchProperty { id: a, property: p },
                Self::SetInputPatchProperty { id: b, property: q },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (Self::MoveInputPatch { id: a, .. }, Self::MoveInputPatch { id: b, .. }) => a == b,
            (
                Self::SetStageProperty { id: a, property: p },
                Self::SetStageProperty { id: b, property: q },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (Self::MoveStage { id: a, .. }, Self::MoveStage { id: b, .. }) => a == b,
            (
                Self::SetRouteProperty { id: a, property: p },
                Self::SetRouteProperty { id: b, property: q },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (
                Self::SetRegionProperty {
                    id: a, property: p, ..
                },
                Self::SetRegionProperty {
                    id: b, property: q, ..
                },
            ) => a == b && std::mem::discriminant(p) == std::mem::discriminant(q),
            (Self::MoveRoute { id: a, .. }, Self::MoveRoute { id: b, .. }) => a == b,
            (
                Self::SetCueListProperty { id: a, property: p },
                Self::SetCueListProperty { id: b, property: q },
            ) => a == b && p.same_slot(q),
            (Self::RenameCueList { id: a, .. }, Self::RenameCueList { id: b, .. })
            | (Self::SetCueListNumber { id: a, .. }, Self::SetCueListNumber { id: b, .. })
            | (Self::SetCueListTimecode { id: a, .. }, Self::SetCueListTimecode { id: b, .. })
            | (Self::SetCartGrid { id: a, .. }, Self::SetCartGrid { id: b, .. }) => a == b,
            (Self::RenameWorkspace { .. }, Self::RenameWorkspace { .. }) => true,
            // Each sets a whole template, so the older one alone undoes both.
            (Self::SetCueTemplate { kind: a, .. }, Self::SetCueTemplate { kind: b, .. }) => a == b,
            (Self::MoveCue { id: a, .. }, Self::MoveCue { id: b, .. }) => a == b,
            (Self::MovePatch { id: a, .. }, Self::MovePatch { id: b, .. }) => a == b,
            (Self::MoveNetworkPatch { id: a, .. }, Self::MoveNetworkPatch { id: b, .. }) => a == b,
            (Self::MoveCueList { id: a, .. }, Self::MoveCueList { id: b, .. }) => a == b,
            _ => false,
        }
    }
}
