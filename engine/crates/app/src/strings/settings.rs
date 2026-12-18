// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of Workspace Settings, Preferences and the little windows beside them.

use openlab_core::protocol::WireResolution;
use openlab_core::{NetworkProtocol, OscAddressProblem, QlabCueAction, RouteScaling, WarpKind};

use crate::ui::settings::transfer::Group;

pub const MENU_TOOLS: &str = "Tools";
pub const LAUNCH_QLAB: &str = "New from QLab Workspace";
pub const FILES_SETTINGS: &str = "openLab workspace settings";
pub const FILES_QLAB: &str = "QLab 5 workspace";

// The pages and their headings
pub const GROUP_GENERAL: &str = "General";
pub const GROUP_CONTROLS: &str = "Controls";
pub const GROUP_TEMPLATES: &str = "Templates";
pub const GROUP_AUDIO: &str = "Audio";
pub const GROUP_VIDEO: &str = "Video";
pub const GROUP_NETWORK: &str = "Network";
pub const PAGE_KEYS: &str = "Keyboard";
pub const PAGE_OSC_CONTROLS: &str = "OSC";
pub const PAGE_TEMPLATES: &str = "Cue Templates";
pub const PAGE_AUDIO: &str = "Audio Outputs";
pub const PAGE_VIDEO: &str = "Video Outputs";
pub const PAGE_VIDEO_OUTPUTS: &str = "Output Routing";
pub const PAGE_NETWORK: &str = "Network Outputs";
pub const PAGE_OSC: &str = "OSC Access";
pub const GROUP_MIDI: &str = "MIDI";
pub const PAGE_MIDI_CONTROLS: &str = "MIDI Controls";
pub const PAGE_MIDI_OUTPUTS: &str = "MIDI Outputs";

// Shared
pub const ASKING: &str = "Asking the engine\u{2026}";
pub const EDIT: &str = "Edit\u{2026}";
pub const REMOVE: &str = "Remove";
pub const CLEAR: &str = "Clear";
pub const CAPTURE: &str = "Capture";
pub const CANCEL: &str = "Cancel";
pub const COL_NAME: &str = "Name";
pub const COL_WIDTH: &str = "Width";
pub const COL_HEIGHT: &str = "Height";
pub const COL_DEVICE: &str = "Device";
pub const COL_OUTPUTS: &str = "Outputs";
pub const COL_LEVEL: &str = "Level (dB)";
pub const MUTE: &str = "Mute";
pub const SOLO: &str = "Solo";
pub const INVERT: &str = "Invert";

pub fn out_of_range(low: f64, high: f64) -> String {
    format!("Type a number from {low} to {high}.")
}

/// A field of a table's row, named for a screen reader: "Name 2".
pub fn row_field(column: &str, at: usize) -> String {
    format!("{column} {}", at + 1)
}

/// `base` with the first number from 1 that no name in `taken` has.
pub fn free_name(base: &str, taken: &[&str]) -> String {
    (1..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| base.to_owned())
}

// General
pub const ACTIVE_TOP: &str = "Active Cues lists the newest cue at the top";
pub const NEW_CUES: &str = "New cues";
pub const AUTO_NUMBER: &str = "Number new cues, counting up by";
pub const AUTO_LOAD: &str = "New cues load when the cue before them starts";
pub const COPY_MEDIA: &str = "Copy files into the show folder when they are added";
pub const OPEN_CLOSE: &str = "Cues run when the workspace opens and closes";
pub const OPEN_CUE: &str = "On open, start cue";
pub const CLOSE_CUE: &str = "On close, start cue";
pub const OPEN_CLOSE_NOTE: &str =
    "Type a cue's number or name. Empty: none. Not run while the workspace opens in Show Mode.";
pub const SAVING: &str = "Saving";
pub const AUTOSAVE: &str = "Autosave this workspace";
pub const BACKUP_AUTO: &str = "Keep a backup with each autosave";
pub const BACKUP_BEFORE: &str = "Back up the file before each save";
pub const ROTATE: &str = "Thin out old backups";

// Keyboard
pub const KEYS_WORKSPACE: &str = "Workspace actions";
pub const KEYS_EDITING: &str = "Editing the selected cue";
pub const KEYS_FIXED: &str = "Keys that cannot change";
pub const PANIC_ALL: &str = "Panic everything";
pub const STOP_ALL: &str = "Stop everything at once";
pub const ESC_TWICE: &str = "Esc twice";
pub const KEYS_NOTE: &str =
    "Press Capture, then the key. A key another action or a cue already has is refused.";
pub const PRESS_A_KEY: &str = "Press a key\u{2026}";
pub const NO_KEY: &str = "none";
pub const KEY_UNUSABLE: &str = "openLab has no name for that key, so it cannot be used.";
pub const KEY_RESERVED: &str = "Esc and the up and down arrows cannot be used.";

/// What the key map's slot does, by its show-file name.
pub fn transport_key(name: &str) -> &'static str {
    match name {
        "go" => "GO",
        "pause_all" => "Pause everything",
        "resume_all" => "Resume everything",
        "load_selected" => "Load the selected cue",
        "pause_resume_selected" => "Pause or resume the selected cue",
        "preview_selected" => "Preview the selected cue",
        "panic_selected" => "Panic the selected cue",
        "edit_number" => "Edit the number",
        "edit_name" => "Edit the name",
        "edit_notes" => "Edit the notes",
        "edit_target" => "Edit the target",
        "edit_pre_wait" => "Edit the pre-wait",
        "edit_duration" => "Edit the duration",
        "edit_post_wait" => "Edit the post-wait",
        "cycle_continue" => "Step through continue modes",
        "toggle_flag" => "Flag or unflag",
        "cycle_target_type" => "Step through what is targeted",
        _ => "",
    }
}

pub fn capture_for(name: &str) -> String {
    format!("Take the next key pressed for {}", transport_key(name))
}

pub fn clear_for(name: &str) -> String {
    format!("Take the key away from {}", transport_key(name))
}

// OSC addresses of actions
pub const OSC_CONTROLS_INTRO: &str = "An address of your own for each action, beside the built-in ones. Capture takes the address of the next OSC message that arrives.";
pub const WAITING_OSC: &str = "Waiting for a message\u{2026}";
pub const OSC_OFF: &str = "OSC is switched off for this workspace (OSC Access).";

pub fn osc_address(problem: OscAddressProblem) -> String {
    let text = problem.to_string();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

// OSC Access
pub const OSC_ENABLED: &str = "Take OSC messages for this workspace";
pub const OSC_PORT: &str = "OSC port";
pub const OSC_TEXT_PORT: &str = "Plain-text port";
pub const OSC_ACCESS: &str = "Who may do what";
pub const PASSCODE: &str = "Passcode";
pub const NO_PASSCODE: &str = "Without a passcode";
pub const RIGHT_VIEW: &str = "View";
pub const RIGHT_EDIT: &str = "Edit";
pub const RIGHT_CONTROL: &str = "Control";
pub const NEW_PASSCODE: &str = "New passcode";
pub const ADD_PASSCODE: &str = "Add";
pub const PASSCODE_NOTE: &str =
    "A passcode is 1 to 32 digits. Edit and Control include View; at most 16 passcodes.";
pub const OSC_NOT_RUNNING: &str = "OSC is not running in the engine";
pub const OSC_LOG: &str = "Show log";
pub const LOG_OSC_IN: &str = "Record OSC messages received";
pub const LOG_OSC_OUT: &str = "Record OSC messages Network cues send";

pub fn osc_state(port: u16, open: bool, error: Option<&str>) -> String {
    match (open, error) {
        (true, _) => format!("Listening on port {port}."),
        (false, Some(why)) => format!("Port {port} could not be opened: {why}"),
        (false, None) => format!("Not listening on port {port}."),
    }
}

// Network Outputs
pub const NETWORK_NOTE: &str =
    "Where Network cues send to: an address and port, and the network to send them on.";
pub const NETWORK_NAME: &str = "Network";
pub const NEW_DESTINATION: &str = "New Destination";
pub const COL_HOST: &str = "Address";
pub const COL_PORT: &str = "Port";
pub const COL_PROTOCOL: &str = "Protocol";
pub const COL_INTERFACE: &str = "Interface";

pub fn protocol(protocol: NetworkProtocol) -> &'static str {
    match protocol {
        NetworkProtocol::Udp => "UDP",
        NetworkProtocol::Tcp => "TCP",
    }
}

// Audio Outputs
pub const LIMITS: &str = "Volume limits";
pub const LIMIT_MAX: &str = "Loudest a fader goes (dB)";
pub const LIMIT_MIN: &str = "Silent at or below (dB)";
pub const LIMITS_NOTE: &str = "Levels above the loudest are brought down to it.";
pub const PATCHES: &str = "Output patches";
pub const PATCHES_NOTE: &str = "Each patch sends cues to an audio device on this computer.";
pub const PATCH_NAME: &str = "Patch";
pub const NEW_PATCH: &str = "New Patch";
pub const NO_DEVICE: &str = "No device";
pub const SYSTEM_OUTPUT: &str = "The system's output";
pub const SYSTEM_DEFAULT: &str = "The system's default";

pub fn resolution(resolution: &WireResolution) -> String {
    match resolution {
        WireResolution::Mapped { device, .. } => format!("Plays on {device}."),
        WireResolution::Unmapped => "No audio device: its cues are silent.".to_owned(),
        WireResolution::DeviceMissing { device, reason } => match reason {
            Some(why) => format!("{device} cannot be used: {why}. Its cues are silent."),
            None => format!("{device} is not connected: its cues are silent."),
        },
        WireResolution::ChannelsMissing {
            device,
            needed,
            available,
        } => format!("{device} has {available} outputs here; the patch needs {needed}."),
        WireResolution::OutputCountMismatch { .. } => {
            "The device's outputs no longer match the patch. Choose the device again.".to_owned()
        }
    }
}

// The patch editor
/// The patch editor's window, as the macOS app titles it.
pub fn patch_editor_title(patch: &str) -> String {
    format!("Editing {patch}")
}
pub const TAB_ROUTING: &str = "Routing";
pub const TAB_CUE_OUTPUTS: &str = "Cue Outputs";
pub const TAB_DEVICE_OUTPUTS: &str = "Device Outputs";
pub const MAIN_LEVEL: &str = "Main level (dB)";
pub const COL_CUE_OUTPUT: &str = "Cue output";
pub const COL_DEVICE_OUTPUT: &str = "Device output";
pub const OUTPUT_COUNT: &str = "Cue outputs";
pub const MATRIX_NOTE: &str = "The boxes under the device outputs hold the level each cue output reaches it at. Type a level, or - for none.";
pub const CUE_OUTPUTS_NOTE: &str = "A cue's Levels tab shows these names under its faders.";

pub fn output_level(output: usize) -> String {
    format!("Level of cue output {}", output + 1)
}

pub fn output_name(output: usize) -> String {
    format!("Name of cue output {}", output + 1)
}

pub fn cue_output(output: usize) -> String {
    format!("Cue output {}", output + 1)
}

pub fn device_output(output: u32) -> String {
    format!("Device output {}", output + 1)
}

pub fn device_output_level(output: u32) -> String {
    format!("Level of device output {}", output + 1)
}

pub fn crosspoint(output: u32, device_output: u32) -> String {
    format!(
        "Cue output {} to device output {}",
        output + 1,
        device_output + 1
    )
}

// Cue Templates
pub const TEMPLATES_NOTE: &str =
    "What a new cue of each type starts with. Cues already made do not change.";
pub const TEMPLATE_BUILT_IN: &str = "New cues of this type start as openLab makes them.";
pub const CUSTOMISE: &str = "Make a Template";
pub const TEMPLATE_RESET: &str = "Back to openLab's Own";
pub const T_NAME: &str = "Name";
pub const T_PRE_WAIT: &str = "Pre-wait (s)";
pub const T_DURATION: &str = "Duration (s)";
pub const T_POST_WAIT: &str = "Post-wait (s)";
pub const T_COLOUR: &str = "Colour";
pub const T_ARMED: &str = "Armed";
pub const T_FLAGGED: &str = "Flagged";
pub const T_AUTO_LOAD: &str = "Loads when the cue before it starts";
pub const T_NOTES: &str = "Notes";

// Video
pub const STAGES_NOTE: &str = "The stages cues are drawn on. Edit lays out a stage's regions; Monitor shows it in a window of its own.";
pub const ROUTES_NOTE: &str =
    "The outputs a stage's regions are shown through, and the display each is on here.";
pub const STAGE_NAME: &str = "Stage";
pub const ROUTE_NAME: &str = "Output";
pub const NEW_STAGE: &str = "New Stage";
pub const NEW_ROUTE: &str = "New Output";
pub const COL_LAYER: &str = "Layer";
pub const KEEP_BLACK: &str = "Black between cues";
pub const MONITOR: &str = "Monitor";
pub const GUIDES: &str = "Guides";
pub const COL_ROTATION: &str = "Turn";
pub const COL_SCALING: &str = "Fit";
pub const COL_WARP: &str = "Warp";
pub const REAR: &str = "Rear";
pub const COL_DISPLAY: &str = "Display";
pub const NO_DISPLAY: &str = "No display";
pub const NO_DISPLAYS: &str = "No display is listed yet: video output may not be running here.";

pub fn scaling(scaling: RouteScaling) -> &'static str {
    match scaling {
        RouteScaling::Fill => "Fill",
        RouteScaling::Fit => "Fit inside",
        RouteScaling::Stretch => "Stretch",
        RouteScaling::Centre => "Centre",
    }
}

pub fn warp_kind(kind: WarpKind) -> &'static str {
    match kind {
        WarpKind::Perspective => "Perspective",
        WarpKind::Linear => "Linear",
        WarpKind::Bezier => "Curved",
        WarpKind::Unknown => "Unknown",
    }
}

pub fn display(name: &str, width: u32, height: u32) -> String {
    format!("{name} ({width} \u{d7} {height})")
}

// The stage editor
/// The stage editor's window, as the macOS app titles it.
pub fn stage_editor_title(stage: &str) -> String {
    format!("Stage: {stage}")
}
pub const REGIONS: &str = "Regions";
pub const NEW_REGION: &str = "New Region";
pub const REMOVE_REGION: &str = "Remove Region";
pub const SHOW_GRIDS: &str = "Show Grids";
pub const HIDE_GRIDS: &str = "Hide Grids";
pub const REGION_PLACE: &str = "Region";
pub const COL_ROUTE: &str = "Output";
pub const NO_ROUTE: &str = "No output";
pub const REGION_X: &str = "Left";
pub const REGION_Y: &str = "Top";
pub const BLEND: &str = "Edge blend";
pub const BLEND_AUTO: &str = "Blend where regions overlap";
pub const LEFT: &str = "Left";
pub const RIGHT: &str = "Right";
pub const TOP: &str = "Top";
pub const BOTTOM: &str = "Bottom";
pub const WARP: &str = "Warp";
pub const MESH_ACROSS: &str = "Mesh across";
pub const MESH_DOWN: &str = "down";
pub const WARP_RESET: &str = "Flatten";
pub const WARP_TOO_FINE: &str = "This mesh has too many points to list here.";
pub const STAGE_LOOK: &str = "Stage";
pub const BLEND_GAMMA: &str = "Blend gamma";
pub const MASK: &str = "Mask file";
pub const MASK_NOTE: &str =
    "The full path of a picture whose dark parts hide the stage. Empty: none.";

pub fn region(at: usize) -> String {
    format!("Region {}", at + 1)
}

pub fn region_field(name: &str) -> String {
    format!("Region {name}")
}

pub fn blend_field(side: &str) -> String {
    format!("Blend {side}")
}

pub fn node(x: usize, y: usize) -> String {
    format!("Point {}, {}", x + 1, y + 1)
}

pub fn node_axis(x: usize, y: usize, axis: usize) -> String {
    let which = if axis == 0 { "across" } else { "down" };
    format!("Point {}, {} {which} (%)", x + 1, y + 1)
}

// Import and export
pub const EXPORT: &str = "Export\u{2026}";
pub const IMPORT: &str = "Import\u{2026}";
pub const EXPORTED: &str = "The settings were written to the file.";
pub const IMPORT_TITLE: &str = "Import Settings";
pub const IMPORT_NOTE: &str =
    "The ticked parts replace this workspace's. One Undo takes them back.";
pub const IMPORT_GO: &str = "Import";
pub const LEFT_OUT: &str = "Left out of the file";
pub const FILE_UNREADABLE: &str = "The file could not be read.";
pub const FILE_TOO_LARGE: &str = "The file is too large to be a settings file.";
pub const FILE_DAMAGED: &str = "The file is not an openLab settings file, or it is damaged.";
pub const FILE_NEWER: &str = "The file is from a newer openLab.";
pub const FILE_EMPTY: &str = "The file holds no settings openLab can use.";

pub fn not_written(why: &str) -> String {
    format!("The settings could not be written: {why}")
}

pub fn left_out(what: &str) -> String {
    format!("{what}: not usable, left out.")
}

pub fn group(group: Group) -> &'static str {
    match group {
        Group::General => "General",
        Group::Keys => "Keys",
        Group::OscControls => "OSC addresses of actions",
        Group::Templates => "Cue templates",
        Group::Audio => "Audio",
        Group::Network => "Network destinations",
        Group::Video => "Video outputs",
        Group::Osc => "OSC access",
    }
}

// Preferences
pub const PREFERENCES: &str = "Preferences";
pub const PREFS_GENERAL: &str = "This computer";
pub const PREFS_AUDIO: &str = "Audio devices";
pub const AUTOSAVE_AFTER: &str = "Autosave after (s)";
pub const AUTOSAVE_NOTE: &str =
    "A workspace with autosave on is saved aside once it has been left alone this long.";
pub const LOG_LEVEL: &str = "Show log records";
pub const DUPLICATE_OSC: &str = "Drop a repeated OSC message within (ms)";
pub const CLOCK_DEVICE: &str = "Clock device";
pub const CLOCK_NOTE: &str =
    "The show runs on this device's clock. A change applies when openLab next starts.";
pub const RESTART_FOR_CLOCK: &str = "The clock device changes when openLab next starts.";
pub const BUFFER: &str = "Buffer (frames)";
pub const BUFFER_NOTE: &str =
    "Smaller answers sooner; larger is safer on a slow computer. A change applies at once.";
pub const NO_OUTPUT_DEVICES: &str = "No output device was found on this computer.";

pub fn log_level(level: u8) -> &'static str {
    match level {
        0 => "The usual",
        1 => "Also each cue's start and stop",
        2 => "Also pauses, resumes and jumps",
        _ => "Also loading",
    }
}

pub fn buffer_of(device: &str) -> String {
    format!("Buffer of {device}")
}

// Find Missing Files
pub const MISSING_TITLE: &str = "Find Missing Files";
/// The Find Missing Files window of a workspace, as the macOS app titles it.
pub fn missing_title(workspace: &str) -> String {
    format!("{MISSING_TITLE} \u{2014} {workspace}")
}
pub const NOTHING_MISSING: &str = "No cue is missing its file.";
pub const SEARCHING: &str = "Searching\u{2026}";
pub const CHOOSE_ONE: &str = "Found more than once: choose";
pub const LEAVE_IT: &str = "Leave it";
pub const RELINK: &str = "Relink";
pub const SEARCH_CUT_SHORT: &str =
    "The search stopped early: the folder holds too much. Choose a smaller one.";

pub fn missing_count(count: usize) -> String {
    if count == 1 {
        "1 cue is missing its file.".to_owned()
    } else {
        format!("{count} cues are missing their files.")
    }
}

pub fn not_found(count: usize) -> String {
    format!("Not found: {count}.")
}

// Overrides and copying media
pub const OVERRIDES_TITLE: &str = "Output Overrides";
pub const OVERRIDE_NETWORK: &str = "Network cues send nothing";
pub const OVERRIDE_TIMECODE: &str = "Timecode cues send nothing";
pub const OVERRIDES_NOTE: &str =
    "For every open workspace, until switched back or openLab starts again. Cues still run.";

pub fn copying(cues: usize) -> String {
    format!("Copying the files of {cues} cues\u{2026}")
}

pub fn copy_report(copied: u64, reused: u64, in_folder: u64) -> String {
    format!(
        "Copied {copied}; {reused} were there already; {in_folder} were already in the show folder."
    )
}

// A QLab workspace
pub const QLAB_TITLE: &str = "New from a QLab Workspace";
pub const QLAB_NOT_READ: &str = "The QLab workspace was not opened";
pub const QLAB_UNSUPPORTED_TEXT: &str = "openLab has no equivalent for these cues. Delete removes a cue. Placeholder keeps its number, name, notes and waits as a red Memo cue, so the cue list keeps its shape.";
pub const QLAB_OUTPUTS_HEADING: &str = "Where should the outputs play?";
pub const QLAB_OUTPUTS_TEXT: &str = "Each audio patch and video output of the QLab workspace gets a device or display here. Change a choice or leave an output as it is; you can set it later in Workspace Settings.";
pub const QLAB_CUE_COLUMNS: [&str; 5] = ["Number", "Name", "QLab cue type", "Reason", "Action"];
pub const QLAB_OUTPUT_COLUMNS: [&str; 5] =
    ["QLab output", "Type", "Size", "openLab Output", "Match"];
pub const QLAB_AUDIO: &str = "Audio";
pub const QLAB_VIDEO: &str = "Video";
pub const QLAB_MATCHED: &str = "Matched";
pub const QLAB_NOT_FOUND: &str = "Device not found";
pub const QLAB_BACK: &str = "Back";
pub const QLAB_CREATE: &str = "Create Workspace";

pub fn qlab_unsupported_heading(count: usize) -> String {
    if count == 1 {
        "1 cue can\u{2019}t be converted".to_owned()
    } else {
        format!("{count} cues can\u{2019}t be converted")
    }
}

pub fn qlab_outputs(count: u32) -> String {
    if count == 1 {
        "1 output".to_owned()
    } else {
        format!("{count} outputs")
    }
}

pub fn qlab_reason(reason: openlab_core::QlabUnsupportedReason) -> &'static str {
    use openlab_core::QlabUnsupportedReason as R;
    match reason {
        R::CueType => "No matching cue type",
        R::Cart => "Carts are not supported",
        R::NetworkMessage => "Message can\u{2019}t be converted",
        R::PatchTarget => "Patch can\u{2019}t be converted",
        R::Damaged => "Data is damaged",
    }
}

/// The first page's bulk button: all one way, or Continue when the rows differ.
pub fn qlab_all(action: Option<QlabCueAction>) -> &'static str {
    match action {
        Some(QlabCueAction::Delete) => "Delete All",
        Some(QlabCueAction::Placeholder) => "Leave All as Placeholders",
        None => "Continue",
    }
}

pub const AS_NEW: &str = "As a new workspace's";

pub fn qlab_action(action: QlabCueAction) -> &'static str {
    match action {
        QlabCueAction::Placeholder => "Placeholder",
        QlabCueAction::Delete => "Delete",
    }
}

pub fn notes_omitted(count: u32) -> String {
    format!("And {count} more.")
}

// MIDI Outputs and the MIDI controls
pub const MIDI_NOTE: &str =
    "Each patch is a name MIDI cues send to, and the output device it reaches on this computer.";
pub const MOVE_UP: &str = "Up";
pub const MOVE_DOWN: &str = "Down";
pub const MIDI_PATCH_NAME: &str = "MIDI Patch";
pub const MIDI_UNTITLED: &str = "Untitled patch";
pub const NEW_MIDI_PATCH: &str = "Add Patch";
pub const COL_OUTPUT_DEVICE: &str = "Output device";
pub const MIDI_NO_DEVICE: &str = "No device";
pub const MIDI_NO_OUTPUTS: &str = "No MIDI output devices are connected.";
pub const MIDI_BROKEN: &str = "Device not connected";
pub const MIDI_CHANNEL: &str = "Listen on";
pub const MIDI_ANY_CHANNEL: &str = "Any channel";
pub const MIDI_CHANNEL_NOTE: &str =
    "Also the channel of cue triggers set to the workspace's channel.";
pub const MIDI_CONTROLS_INTRO: &str = "MIDI from any input device can run the workspace: GO and the other actions by a note, controller or program change, and cues by MIDI Show Control.";
pub const MIDI_MSC: &str = "Answer MIDI Show Control (MSC)";
pub const MIDI_MSC_DEVICE: &str = "as device";
pub const MIDI_MSC_NOTE: &str = "0 to 126; messages to 127 (every device) are answered too.";
pub const MIDI_MUSICAL: &str =
    "Answer voice messages (notes, controllers, programs) with the actions below";
pub const COL_MESSAGE: &str = "Message";
pub const COL_BYTE_1: &str = "Byte 1";
pub const COL_BYTE_2: &str = "Byte 2";
pub const MIDI_NONE: &str = "None";
pub const MIDI_BAD_DEVICE: &str = "Type a device number from 0 to 126.";
pub const MIDI_CAPTURE_UNUSABLE: &str =
    "That message cannot run an action: send a note, controller or program change.";
pub const MIDI_BYTE_REFUSED: &str =
    "Type a number from 0 to 127, the same after > or <, or leave it empty for any.";
pub const MIDI_WAITING: &str = "\u{2026}";

pub fn midi_not_connected(device: &str) -> String {
    format!("{device} (not connected)")
}

pub fn midi_device_missing(device: &str) -> String {
    format!("Its device {device} is not connected: its cues send nothing until it is back.")
}

pub fn midi_channel(n: u8) -> String {
    format!("Channel {n}")
}

pub fn midi_patch_in_use(patch: &str, cue: &str) -> String {
    format!(
        "{patch} cannot be removed: MIDI cue {cue} sends through it. Put that cue on another patch first."
    )
}

pub fn midi_other_channel(got: u8, wanted: u8) -> String {
    format!(
        "That message came on channel {got}; the workspace listens on channel {wanted}. Still waiting for one on its channel."
    )
}

/// A MIDI patch's name made distinct from the others by a number after it.
pub fn distinct(name: &str, taken: &[&str]) -> String {
    if !taken.contains(&name) {
        return name.to_owned();
    }
    (2..)
        .map(|n| format!("{name} {n}"))
        .find(|c| !taken.contains(&c.as_str()))
        .unwrap_or_else(|| name.to_owned())
}

pub const OVERRIDE_MIDI: &str = "MIDI";
pub const OVERRIDE_VOICE_IN: &str = "Voice messages in";
pub const OVERRIDE_VOICE_OUT: &str = "Voice messages out";
pub const OVERRIDE_MSC_IN: &str = "Show Control (MSC) in";
pub const OVERRIDE_MSC_OUT: &str = "Show Control (MSC) out";
pub const OVERRIDE_SYSEX_IN: &str = "SysEx in";
pub const OVERRIDE_SYSEX_OUT: &str = "SysEx out";
