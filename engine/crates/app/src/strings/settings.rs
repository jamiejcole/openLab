// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of Workspace Settings, Preferences and the little windows beside them.

use openlab_core::protocol::WireResolution;
use openlab_core::{
    NetworkMessageType, NetworkProtocol, OscAddressProblem, QlabCueAction, RouteScaling, WarpKind,
};

use crate::ui::settings::transfer::Group;

pub const LAUNCH_QLAB: &str = "New from QLab";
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
pub const PAGE_AUDIO_INPUTS: &str = "Audio Inputs";
pub const PAGE_VIDEO: &str = "Video Outputs";
pub const PAGE_VIDEO_OUTPUTS: &str = "Output Routing";
pub const PAGE_NETWORK: &str = "Network Outputs";
pub const PAGE_OSC: &str = "OSC Access";
pub const GROUP_MIDI: &str = "MIDI";
pub const GROUP_AUDITION: &str = "Audition";
pub const PAGE_AUDITION: &str = "Audition";
pub const PAGE_MIDI_CONTROLS: &str = "MIDI";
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
pub const MUTE: &str = "Mute";
pub const SOLO: &str = "Solo";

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
pub const AUTO_LOAD: &str = "New cues load when the cue before them starts";
pub const OPEN_CLOSE_NOTE: &str =
    "To skip the cue this time, hold down Ctrl and Alt while opening the workspace.";

// Keyboard
pub const KEYS_WORKSPACE: &str = "Workspace";
pub const KEYS_EDITING: &str = "Cue editing";
pub const PANIC_ALL: &str = "Panic all (fixed)";
pub const STOP_ALL: &str = "Hard stop all (fixed)";
pub const ESC_TWICE: &str = "Esc twice";
pub const PRESS_A_KEY: &str = "Press a key";
pub const NO_KEY: &str = "none";
pub const KEY_UNUSABLE: &str = "openLab has no name for that key, so it cannot be used here.";
pub const KEY_RESERVED: &str = "Esc and the up and down arrows cannot be used.";

/// What the key map's slot does, by its show-file name.
pub fn transport_key(name: &str) -> &'static str {
    match name {
        "go" => "GO",
        "pause_all" => "Pause All",
        "resume_all" => "Resume All",
        "load_selected" => "Load Selected",
        "pause_resume_selected" => "Toggle Selected Pause",
        "preview_selected" => "Preview Selected",
        "panic_selected" => "Panic Selected",
        "edit_number" => "Edit number",
        "edit_name" => "Edit name",
        "edit_notes" => "Edit notes",
        "edit_target" => "Edit target",
        "edit_pre_wait" => "Edit pre-wait",
        "edit_duration" => "Edit duration",
        "edit_post_wait" => "Edit post-wait",
        "cycle_continue" => "Continue mode",
        "toggle_flag" => "Flag or unflag",
        "cycle_target_type" => "Target type",
        "audition_go" => "Audition GO",
        "audition_preview" => "Audition Preview",
        _ => "",
    }
}

/// Why a key was not taken: `name`, another slot of the key map, has it.
pub fn key_of_action(name: &str) -> String {
    format!("Already the key of {}.", transport_key(name))
}

/// As [`key_of_action`], a cue has it as its hotkey: its title, cut so the sentence stays short.
pub fn key_of_cue(title: &str) -> String {
    key_of("cue", title)
}

pub fn key_of_list(name: &str, cart: bool) -> String {
    key_of(if cart { "cart" } else { "list" }, name)
}

fn key_of(what: &str, title: &str) -> String {
    const MOST: usize = 24;
    let mut shown: String = title.chars().take(MOST).collect();
    if title.chars().count() > MOST {
        shown.pop();
        shown.push('\u{2026}');
    }
    format!("Already the hotkey of {what} \u{201c}{shown}\u{201d}.")
}

pub fn capture_for(name: &str) -> String {
    format!("Capture a key for {}", transport_key(name))
}

pub fn clear_for(name: &str) -> String {
    format!("Remove the key of {}", transport_key(name))
}

// OSC addresses of actions
pub const OSC_CONTROLS_INTRO: &str = "openLab answers the addresses of its OSC dictionary, and also any address of your own set below.";
pub const OSC_CONTROLS_OPTIONAL: &str = "These addresses are optional: they are for a device that cannot send the addresses of the OSC dictionary.";
pub const TO_OSC_ACCESS: &str = "Go to OSC Access \u{2192}";
pub const OSC_CONTROLS_SELECTED: &str =
    "Act on the cue selected in the workspace's main window, or on its playhead.";
pub const OSC_CONTROLS_ALL: &str = "Act on every cue and cue list of the workspace.";

/// The line that says the page's addresses need OSC allowed.
pub fn osc_access_line() -> String {
    format!(
        "Your addresses are answered only while \u{201c}{OSC_ENABLED}\u{201d} is ticked on the OSC Access page."
    )
}

/// What a row's Capture does, for a screen reader.
pub fn osc_capture_for(action: &str) -> String {
    format!("Take the address of the next OSC message for {action}")
}

pub fn osc_address(address: &str, problem: OscAddressProblem) -> String {
    let text = problem.to_string();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => osc_address_refused(
            address,
            &format!("{}{}.", first.to_uppercase(), chars.as_str()),
        ),
        None => String::new(),
    }
}

/// An action's typed address was not taken, and why.
pub fn osc_address_refused(address: &str, why: &str) -> String {
    format!("The address \u{201c}{address}\u{201d} was not kept. {why}")
}

// OSC Access
pub const OSC_ENABLED: &str = "Allow OSC control of this workspace";
pub const OSC_PORT: &str = "Listening port";
pub const OSC_TEXT_PORT: &str = "Plain-text port";
pub const PASSCODE: &str = "Passcode";
pub const NO_PASSCODE: &str = "No passcode";
pub const RIGHT_VIEW: &str = "View";
pub const RIGHT_EDIT: &str = "Edit";
pub const RIGHT_CONTROL: &str = "Control";
pub const COL_DELETE: &str = "Delete";
pub const NEW_PASSCODE: &str = "New Passcode";
pub const PASSCODE_NOTE: &str =
    "What an OSC client may do depends on the passcode it connects with.";
pub const PASSCODES_FULL: &str = "The table is full: it holds at most 16 passcodes.";
pub const PASSCODE_INVALID: &str = "A passcode is four digits.";
pub const PASSCODE_TAKEN: &str = "That passcode is already in the table.";
pub const OSC_NOT_RUNNING: &str = "OSC is not running in this engine.";

/// This computer's network addresses, as one line.
pub fn addresses(found: &[std::net::Ipv4Addr]) -> String {
    if found.is_empty() {
        return "This computer has no network address.".to_owned();
    }
    let found: Vec<String> = found.iter().map(ToString::to_string).collect();
    format!("This computer's addresses: {}", found.join(", "))
}

/// A passcode row's Delete button.
pub fn delete_passcode(passcode: &str) -> String {
    format!("Delete passcode {passcode}")
}

/// How the workspace's OSC port is, as one line.
pub fn osc_state(port: u16, open: bool, error: Option<&str>, allowed: bool) -> String {
    match (open, error) {
        (true, None) if !allowed => format!(
            "OSC control is off: every message to this workspace is refused. Port {port} is still bound."
        ),
        (true, None) => format!("Open: listening on port {port} (UDP and TCP)."),
        (true, Some(why)) => format!("Port {port} is open, but: {why}"),
        (false, why) => format!(
            "Not listening: port {port} could not be opened ({}). The app-wide port 53000 still works.",
            why.unwrap_or_default()
        ),
    }
}

/// How the workspace's plain-text port is, as one line.
pub fn osc_text_state(port: u16, open: bool, error: Option<&str>) -> String {
    if open {
        format!(
            "Open: a line of text such as /go sent to UDP port {port} is read as that OSC message."
        )
    } else {
        format!(
            "Not listening: plain-text port {port} could not be opened ({}). The app-wide port 53535 still works.",
            error.unwrap_or_default()
        )
    }
}

// Network Outputs
pub const NETWORK_NOTE: &str = "Each destination is a device or program that Network cues send to, and the connection it is sent from.";
pub const AUDIO_EMPTY: &str = "No output patches yet. Choose New Patch to add one: Audio cues, and Video cues with sound, play through a patch to an audio device.";
pub const NETWORK_EMPTY: &str = "No network destinations yet. Choose New Destination to add one, then send messages to it from Network cues.";
pub const NETWORK_NAME: &str = "Network";
pub const NEW_DESTINATION: &str = "New Destination";
pub const COL_HOST: &str = "Address";
pub const COL_PORT: &str = "Port";
pub const COL_PROTOCOL: &str = "Network";
/// What the cues on a destination send: OSC, text or bytes.
pub const COL_SENDS: &str = "Sends";
pub const COL_INTERFACE: &str = "Interface";
/// An empty interface: the system chooses the connection.
pub const INTERFACE_AUTOMATIC: &str = "Automatic";

/// One of this computer's interfaces in the pop-up: its name and address.
pub fn interface_item(name: &str, address: std::net::Ipv4Addr) -> String {
    format!("{name} ({address})")
}

/// An interface a destination names that this machine does not have.
pub fn interface_missing(name: &str) -> String {
    format!("{name} \u{2014} missing")
}

pub fn message_type(message: NetworkMessageType) -> &'static str {
    match message {
        NetworkMessageType::Osc => "OSC",
        NetworkMessageType::Text => "Text",
        NetworkMessageType::Hex => "Hex",
    }
}

pub fn protocol(protocol: NetworkProtocol) -> &'static str {
    match protocol {
        NetworkProtocol::Udp => "UDP",
        NetworkProtocol::Tcp => "TCP",
    }
}

// Audio Outputs
pub const LIMITS: &str = "Volume limits";
pub const LIMIT_MAX: &str = "Maximum";
pub const LIMIT_MIN: &str = "Minimum";
pub const LIMIT_MAX_SHORT: &str = "Max";
pub const LIMIT_MIN_SHORT: &str = "Min";
pub const LIMIT_MAX_NOTE: &str = "The loudest any fader or output can be set.";
pub const LIMIT_MIN_NOTE: &str = "Levels at or below this read as off.";
pub const DB: &str = "dB";
pub const REMOVE_PATCH_HELP: &str = "Remove this patch";
/// An audio patch's button to its editor.
pub const PATCH_EDIT: &str = "Edit";

/// The Edit button of a patch, for a screen reader.
pub fn patch_edit_for(patch: &str) -> String {
    format!("{PATCH_EDIT} {patch}")
}
pub const PATCHES_NOTE: &str = "Each patch sends cues to an audio device on the show's computer.";
pub const PATCH_NAME: &str = "Patch";
pub const NEW_PATCH: &str = "New Patch";
pub const NO_DEVICE: &str = "No device";
pub const SYSTEM_OUTPUT: &str = "The system's output";

/// The same on another computer, with the device it is there now.
pub fn system_output_now(device: &str) -> String {
    format!("{SYSTEM_OUTPUT} ({device})")
}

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
pub const PATCH_NAME_TITLE: &str = "Name";
pub const PATCH_DEVICE_TITLE: &str = "Device";
pub const UNMUTE_ALL: &str = "Unmute All";
pub const COPY_ROUTING: &str = "Copy Routing";
pub const COPY_DEFAULTS: &str = "Defaults";

/// Copy Routing's choice of another patch.
pub fn copy_from(patch: &str) -> String {
    format!("From \u{201c}{patch}\u{201d}")
}
/// A device output's mute and solo buttons.
pub const MUTE_SHORT: &str = "M";
pub const SOLO_SHORT: &str = "S";

/// The routing matrix's main strip and the captions of its columns.
pub const ROUTING_MAIN: &str = "main";
pub const ROUTING_CUE_OUTPUTS: &str = "cue outputs";
pub const ROUTING_INPUTS: &str = "inputs";
pub const ROUTING_CROSSPOINTS: &str = "crosspoints";
pub const ROUTING_NO_DEVICE: &str = "Pick a device to route this patch.";
pub const ROUTING_NOT_CONNECTED: &str =
    "This device is not connected: the routing is kept and heard when it is back.";

/// A device with more outputs than the clock device.
pub fn routing_usable(usable: u32, has: u32) -> String {
    format!(
        "openLab uses the first {usable} of this device's {has} outputs (as many as the clock device has)."
    )
}

/// Routing kept for device outputs the device does not have.
pub fn routing_beyond(has: u32, shown: u32) -> String {
    format!(
        "This device has {has} outputs: the routing to device outputs past them (up to {shown}) is kept with the show, drawn in red, and not heard here."
    )
}

/// A muted cue output's row label, and a muted device output's column label.
pub fn muted_row(number: usize) -> String {
    format!("{number} (muted)")
}

pub fn muted_column(number: u32) -> String {
    format!("{number} M")
}

/// A cue output's row title in the patch editor.
pub fn cue_output_title(output: usize) -> String {
    format!("Cue output {}:", output + 1)
}

/// A device output's row title in the patch editor.
pub fn device_output_title(output: u32) -> String {
    format!("Device output {}:", output + 1)
}
pub const TAB_CUE_OUTPUTS: &str = "Cue Outputs";
pub const TAB_DEVICE_OUTPUTS: &str = "Device Outputs";
pub const MAIN_LEVEL: &str = "Main level (dB)";
pub const OUTPUT_COUNT: &str = "Cue outputs";

pub fn output_level(output: usize) -> String {
    format!("Level of cue output {}", output + 1)
}

pub fn output_name(output: usize) -> String {
    format!("Name of cue output {}", output + 1)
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
pub const TEMPLATES_NOTE: &str = "A new cue starts with the settings of its type's template below. Cues already made are not changed.";
pub const TEMPLATE_RESET: &str = "Reset Template";
pub const TEMPLATE_RESET_TIP: &str = "Give this type its built-in settings again.";
pub const TEMPLATE_NO_NUMBER: &str = "n/a";
pub const TEMPLATE_NO_TARGET: &str = "(takes no target)";
pub const TEMPLATE_LOAD_AHEAD: &str = "Load ahead";
pub const TEMPLATE_SKIP_DISARMED: &str = "Skip disarmed";
pub const TEMPLATE_BAD_TIME: &str = "A time is seconds, or minutes and seconds such as 1:30.";

/// A field of the template editor, by its label.
pub fn template_field(name: &str) -> String {
    format!("Template {name}")
}

// Video
pub const VIDEO_NOTE_OUTPUTS: &str =
    "A stage is a picture Video cues are drawn on; its regions go to output routes.";
pub const VIDEO_NOTE_ROUTING: &str = "Output routes take the regions of stages to displays.";
pub const VIDEO_NOTE_DEVICES: &str = "The displays connected to the show's computer.";
pub const NO_STAGES: &str = "No stages.";
pub const NO_ROUTES: &str = "No output routes.";
pub const NO_DISPLAYS_ROW: &str = "No displays.";
pub const COL_RESOLUTION: &str = "Resolution";
pub const COL_DESTINATIONS: &str = "Destinations";
pub const COL_LAYOUT: &str = "Layout";
pub const COL_GUIDES: &str = "Guides";
pub const COL_RATE: &str = "Refresh rate";
pub const NOT_ROUTED: &str = "Not routed";
pub const ADD_EMPTY_STAGE: &str = "Empty Stage";
pub const ADD_STAGE_ON_ROUTE: &str = "Stage on an output route:";
pub const ADD_ROUTE_ON: &str = "On a display:";
pub const ADD_ROUTE_NONE: &str = "With no display";
pub const DISPLAYS_SETTINGS: &str = "Displays Settings\u{2026}";
pub const DISPLAYS_SETTINGS_TIP: &str = "Open this computer's display settings";
pub const MONITOR_TIP: &str =
    "Open a monitor window: a live copy of this stage's picture, whether or not a display shows it";
pub const GUIDES_VISIBLE: &str = "Visible";
pub const GUIDES_TIP: &str =
    "Draw this route's outline, centre lines and name over its display, to line up a projector";
pub const GUIDE_COLOUR_TIP: &str = "The colour this route's guides are drawn in";
pub const LAYOUT_TIP: &str =
    "The whole display, or the part of it this route is shown on (a display splitter's output)";
pub const LAYOUT_FULL: &str = "Full";
pub const LAYOUT_HORIZONTAL: &str = "Horizontal";
pub const LAYOUT_VERTICAL: &str = "Vertical";
/// Under a stage whose every region goes to a route with no display.
pub const STAGE_SHOWN_NOWHERE: &str =
    "Shown on no display: none of its regions goes to a route that has one.";
pub const ROUTE_DISPLAY_MISSING: &str =
    "Its display is not connected: this output is not shown until it is.";

pub fn route_failed(reason: &str) -> String {
    format!("Cannot be shown: {reason}")
}

pub fn displays_settings_failed(error: &str) -> String {
    format!("The display settings did not open: {error}")
}

/// A pixel size, "1920 × 1080".
pub fn pixel_size(width: u32, height: u32) -> String {
    format!("{width} \u{d7} {height}")
}

pub fn refresh_rate(fps: u32) -> String {
    format!("{fps} fps")
}

pub fn device_number(number: usize) -> String {
    format!("Device {number}:")
}

pub fn display_absent(name: &str) -> String {
    format!("{name} (not connected)")
}

pub fn edit_named(name: &str) -> String {
    format!("Edit \u{201c}{name}\u{201d}")
}

pub fn remove_named(name: &str) -> String {
    format!("Remove {name}")
}

pub fn monitor_of(name: &str) -> String {
    format!("{name}, open monitor window")
}

pub fn drag_to_move(name: &str) -> String {
    format!("Drag to move \u{201c}{name}\u{201d}")
}

pub fn guides_of(name: &str) -> String {
    format!("Guides on \u{201c}{name}\u{201d}")
}

pub fn guide_colour_of(name: &str) -> String {
    format!("Guide colour of \u{201c}{name}\u{201d}")
}

/// A layout's words: "Full", or the layout and the part, "2 wide · 1".
pub fn layout_title(part: Option<openlab_core::Partial>) -> String {
    match part {
        None => LAYOUT_FULL.to_owned(),
        Some(p) => format!(
            "{} \u{b7} {}",
            layout_name(p.columns, p.rows),
            u16::from(p.index) + 1
        ),
    }
}

/// "2 wide", "3 high" or "2 × 2" (columns by rows).
pub fn layout_name(columns: u8, rows: u8) -> String {
    if rows == 1 {
        format!("{columns} wide")
    } else if columns == 1 {
        format!("{rows} high")
    } else {
        format!("{columns} \u{d7} {rows}")
    }
}

pub fn layout_rows(rows: u8) -> String {
    format!("{rows} rows")
}

pub fn layout_part(index: u8) -> String {
    format!("Part {}", u16::from(index) + 1)
}
pub const STAGE_NAME: &str = "Stage";
pub const ROUTE_NAME: &str = "Output";
pub const NEW_STAGE: &str = "New Stage";
pub const NEW_ROUTE: &str = "Add Output Route";
/// The add pull-downs' titles, which name the key that opens them on their page.
pub const NEW_STAGE_KEY: &str = "New Stage  Ctrl+N";
pub const NEW_ROUTE_KEY: &str = "Add Output Route  Ctrl+N";
pub const COL_LAYER: &str = "Layer";
pub const KEEP_BLACK: &str = "Black between cues";
pub const MONITOR: &str = "Monitor";
pub const COL_DISPLAY: &str = "Display";
pub const NO_DISPLAY: &str = "No display";

pub fn scaling(scaling: RouteScaling) -> &'static str {
    match scaling {
        RouteScaling::Fill => "Fill",
        RouteScaling::Fit => "Fit",
        RouteScaling::Stretch => "Stretch",
        RouteScaling::Centre => "Centre",
    }
}

pub fn warp_kind(kind: WarpKind) -> &'static str {
    match kind {
        WarpKind::Perspective => "Perspective",
        WarpKind::Linear => "Linear",
        WarpKind::Bezier => "B\u{e9}zier",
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
pub const STAGE_NAME_LABEL: &str = "Name:";
pub const LAYER_LABEL: &str = "Layer:";
pub const LAYER_TIP: &str = "Stages on one display are drawn higher layer on top: 0 to 1000";
/// The words that stand for the top layer and the bottom one.
pub const LAYER_TOP: &str = "front";
pub const LAYER_BOTTOM: &str = "back";
pub const KEEP_BLACK_TIP: &str =
    "Keep the stage black between cues once a picture has played on it, until a panic";
pub const SIZE_LABEL: &str = "Size:";
pub const RESIZE: &str = "Change Size\u{2026}";
pub const RESIZE_TIP: &str =
    "Change the stage\u{2019}s size in pixels, and choose what happens to its regions";
pub const MASK_LABEL: &str = "Mask:";
pub const MASK_CHOOSE: &str = "Choose Mask\u{2026}";
pub const MASK_HINT: &str = "None: the whole stage shows.";
pub const MASK_TIP: &str =
    "Choose a still image: white shows the stage, black hides it, greys show part of it";
pub const MASK_CLEAR: &str = "Remove the mask";
pub const TAB_LAYOUT: &str = "Layout";
pub const TAB_WARPING: &str = "Warping";
pub const COL_REGION: &str = "Region";
pub const COL_PREVIEW: &str = "Preview";
pub const COL_ROUTE: &str = "Route";
pub const COL_GRID: &str = "Grid";
pub const NEW_REGION: &str = "New Region";
pub const NEW_REGION_NONE: &str = "With no output route";
pub const NO_ROUTE: &str = "No output route";
pub const NO_REGION: &str = "No region chosen";
/// What an empty field of a region shows.
pub const DASH: &str = "\u{2014}";
pub const REGION_SIZE: &str = "Region size:";
pub const REGION_WIDTH: &str = "Region width in pixels";
pub const REGION_HEIGHT: &str = "Region height in pixels";
pub const LOWER_LEFT: &str = "Lower left:";
pub const LOWER_LEFT_X: &str = "Lower left corner, pixels right of the stage\u{2019}s centre";
pub const LOWER_LEFT_Y: &str = "Lower left corner, pixels above the stage\u{2019}s centre";
pub const UPPER_RIGHT: &str = "Upper right:";
pub const ASPECT_LOCK: &str = "Keep the region\u{2019}s shape";
pub const ASPECT_LOCK_TIP: &str = "When on, typing the width sets the height to keep the region\u{2019}s shape, and the other way round";
pub const BLEND: &str = "Blend edges:";
/// The four blend widths' fields, in the order the model holds them.
pub const BLEND_SIDES: [&str; 4] = [
    "Top blend width in pixels",
    "Left blend width in pixels",
    "Right blend width in pixels",
    "Bottom blend width in pixels",
];
pub const BLEND_AUTO: &str = "Blend overlaps automatically";
pub const BLEND_AUTO_TIP: &str =
    "Each edge fades across where other regions on an output route overlap this one";
pub const BLEND_GAMMA: &str = "Overlap blend gamma:";
pub const BLEND_GAMMA_TIP: &str = "The curve of the fade where regions overlap: 1 is straight";
pub const MODE_MOVE: &str = "Move";
pub const MODE_DRAW: &str = "Draw";
pub const CANVAS: &str = "Stage and its regions";
pub const GUIDES_OF_STAGE: &str = "Guides on its output routes";
pub const GUIDES_OF_STAGE_TIP: &str =
    "Draw the guides of every output route this stage\u{2019}s regions are sent to";
pub const SCALE: &str = "Canvas scale";
pub const SCALE_FIT: &str = "Fit";
pub const GRID_TIP: &str = "Draws a test grid over this region on the canvas and on its output";
pub const GRID_SETTINGS: &str = "Grid Settings\u{2026}";
pub const GRID_SHADE: &str = "Shade:";
pub const GRID_DARK: &str = "Dark";
pub const GRID_LIGHT: &str = "Light";
pub const GRID_BLENDS: &str = "Blend edges while a grid shows";
pub const GRID_BLENDS_TIP: &str =
    "Off: while a grid of this stage shows, its regions are drawn with hard edges";
pub const GRID_SHOW_ALL: &str = "Show Every Grid";
pub const GRID_HIDE_ALL: &str = "Hide Every Grid";
pub const GRID_SAVE: &str = "Save Grid Image\u{2026}";
pub const GRID_TOO_BIG: &str = "This stage is too large to save its grid as one image.";
pub const BAD_STAGE_NAME: &str = "A stage needs a name.";
pub const BAD_LAYER: &str = "A layer is a whole number from 0 to 1000.";
pub const BAD_NUMBER: &str = "Type a number of pixels.";
pub const STAGE_GONE: &str = "That stage is no longer in the workspace.";

pub fn region(letter: &str) -> String {
    format!("Region {letter}")
}

pub fn region_place(letter: &str) -> String {
    format!("Where region {letter} is on the stage")
}

pub fn region_route(letter: &str) -> String {
    format!("Region {letter}, output route")
}

pub fn region_grid(letter: &str) -> String {
    format!("Show the grid of region {letter}")
}

pub fn remove_region(letter: &str) -> String {
    format!("Remove region {letter}")
}

/// A region's name on the canvas, with the output route it goes to.
pub fn region_on(letter: &str, route: &str) -> String {
    format!("{letter} \u{2192} {route}")
}

/// A new region's choice: on the output route of this title.
pub fn new_region_on(route: &str) -> String {
    format!("On {route}")
}

/// An output route where one is chosen: its name, then its display and its turn.
pub fn route_title(name: &str, parts: &[String]) -> String {
    format!("{name} ({})", parts.join(", "))
}
/// In [`route_title`]'s brackets for a route with no display here.
pub const ROUTE_NO_DISPLAY: &str = "no display";

pub fn degrees(rotation: u16) -> String {
    format!("{rotation}\u{b0}")
}

pub fn percent(scale: u16) -> String {
    format!("{scale}%")
}

pub fn grid_settings_for(stage: &str) -> String {
    format!("Grid settings for {stage}")
}

/// The name a stage's grid image is first given.
pub fn grid_file(stage: &str) -> String {
    format!("{stage} grid.png")
}

pub fn grid_not_saved(why: &str) -> String {
    format!("The grid image could not be saved: {why}")
}

pub fn mask_problem(name: &str, why: &str) -> String {
    format!("{name}: {why}")
}

pub fn too_many_regions(most: usize) -> String {
    format!("A stage has at most {most} regions, so no more can be drawn.")
}

pub fn outside_stage(width: u32, height: u32) -> String {
    format!("A region must lie wholly inside its stage ({width} \u{d7} {height}).")
}

pub fn bad_blend(most: u32) -> String {
    format!("A blend width is a whole number of pixels from 0 to {most}.")
}

pub fn bad_gamma(least: f64, most: f64) -> String {
    format!("Blend gamma is a number from {least} to {most}.")
}

// Its Warping tab
pub const WARP_MIDDLE: &str = "Middle:";
pub const WARP_MIDDLE_X: &str = "Region\u{2019}s middle, pixels right of the route\u{2019}s centre";
pub const WARP_MIDDLE_Y: &str = "Region\u{2019}s middle, pixels above the route\u{2019}s centre";
pub const WARP_POINT: &str = "Point:";
pub const WARP_POINT_X: &str = "Chosen point, pixels right of the route\u{2019}s centre";
pub const WARP_POINT_Y: &str = "Chosen point, pixels above the route\u{2019}s centre";
pub const MESH: &str = "Mesh cells:";
pub const MESH_ACROSS: &str = "across";
pub const MESH_DOWN: &str = "down";
pub const MESH_ACROSS_STEPPER: &str = "Mesh cells across";
pub const MESH_DOWN_STEPPER: &str = "Mesh cells down";
pub const WARP_RESET: &str = "Reset to:";
pub const WARP_REGION_SIZE: &str = "Region Size";
pub const WARP_REGION_SIZE_TIP: &str =
    "One mesh cell, the region as its place on the stage puts it on its output route";
pub const WARP_WHOLE_ROUTE: &str = "Whole Route";
pub const WARP_WHOLE_ROUTE_TIP: &str = "One mesh cell, the region filling its output route";
pub const WARP_VIEWING: &str = "Regions shown on output route:";
pub const WARP_KIND: &str = "Warping:";
pub const WARP_LINKS: &str = "Point links";
pub const WARP_LINK: &str = "Link Points That Meet";
pub const WARP_UNLINK: &str = "Unlink Every Point";
pub const WARP_GUIDES: &str = "Guide lines:";
pub const WARP_GUIDES_POPUP: &str = "Guide lines on the warping canvas";
pub const WARP_CANVAS: &str = "Output route and its warped regions";

pub fn warp_no_route(letter: &str) -> String {
    format!("Region {letter} is sent to no output route, so it has nothing to warp.")
}

pub fn guide_lines(columns: u8, rows: u8) -> String {
    format!("{columns}\u{d7}{rows}")
}

// The stage's resize dialog
pub const RESIZE_TITLE: &str = "Change Stage Size";
pub const NEW_SIZE: &str = "New size:";
pub const WIDTH_PIXELS: &str = "Width in pixels";
pub const HEIGHT_PIXELS: &str = "Height in pixels";
pub const KEEP_SHAPE: &str = "Keep the stage\u{2019}s shape";
pub const RESIZE_REGIONS: &str = "Regions:";
pub const RESIZE_SCALE: &str = "Scale with the stage";
pub const RESIZE_CROP: &str = "Keep their size (crop or pad)";
pub const RESIZE_ANCHOR: &str = "Keep them at:";
pub const RESIZE_PREVIEW: &str = "The stage at its new size";

pub fn anchor(row: usize, column: usize) -> String {
    format!("Anchor {},{}", row + 1, column + 1)
}

pub fn bad_stage_size(most: u32) -> String {
    format!("A stage is a whole number of pixels from 1 to {most} wide and high.")
}

// The output route's dialog
pub const ROUTE_TITLE: &str = "Edit Output Route";
pub const USE_DISPLAY_SIZE: &str = "Use Display Size";
pub const USE_DISPLAY_SIZE_TIP: &str = "Make the route the size of the display chosen below";
pub const ROTATION_LABEL: &str = "Rotation:";
pub const REAR: &str = "Rear projection";
pub const REAR_TIP: &str =
    "Mirror the output left to right, for a picture projected onto the back of a screen";
pub const SCALING_LABEL: &str = "Scaling:";
pub const DISPLAY_LABEL: &str = "Display:";
pub const DISPLAY_SIZE_LABEL: &str = "Display size:";
pub const BAD_ROUTE_NAME: &str = "An output route needs a name.";
pub const ROUTE_GONE: &str = "That output route is no longer in the workspace.";

pub fn bad_route_size(most: u32) -> String {
    format!("An output route is a whole number of pixels from 1 to {most} wide and high.")
}

/// What a route's scaling does with a picture not of its display's shape.
pub fn scaling_note(scaling: RouteScaling) -> &'static str {
    match scaling {
        RouteScaling::Centre => {
            "Drawn pixel for pixel in the middle of the display: what does not fit is cut off, and black shows where the route does not reach."
        }
        RouteScaling::Fit => {
            "Drawn as large as fits whole on the display, its shape kept, with black where it does not reach."
        }
        RouteScaling::Stretch => {
            "Drawn over the whole display, squeezed or stretched to the display\u{2019}s shape."
        }
        RouteScaling::Fill => {
            "Covers the whole display, its shape kept: what reaches past the display\u{2019}s edges is cut off."
        }
    }
}

// Deleting a stage that cues are on
pub fn stage_in_use(name: &str, cue: &str) -> String {
    format!("\u{201c}{name}\u{201d} cannot be removed while cue {cue} uses it. Stop the cue first.")
}

pub fn delete_stage_title(name: &str) -> String {
    format!("Delete the stage \u{201c}{name}\u{201d}?")
}

/// The cues on the stage by name, the first six of them, and what becomes of them.
pub fn delete_stage_text(cues: &[String]) -> String {
    let more = cues.len().saturating_sub(6);
    let mut named = cues.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
    if more > 0 {
        named = format!("{named} and {more} more");
    }
    if cues.len() == 1 {
        format!(
            "{named} is on this stage. It will be broken until you give it a stage again, which you can do in its I/O tab. You can also undo this."
        )
    } else {
        format!(
            "On this stage: {named}. They will be broken until you give them a stage again, which you can do in their I/O tab. You can also undo this."
        )
    }
}

// Import and export
pub const EXPORT: &str = "Export\u{2026}";
pub const IMPORT: &str = "Import\u{2026}";
pub const IMPORT_TIP: &str =
    "Bring settings in from a settings file, another open workspace or the app\u{2019}s defaults.";
pub const EXPORT_TIP: &str =
    "Save this workspace\u{2019}s settings (not its cues or media) as a settings file.";
pub const FROM_FILE: &str = "From a Settings File\u{2026}";
pub const FROM_DEFAULTS: &str = "From the App\u{2019}s Defaults";
pub const FROM_NONE: &str = "No Other Workspace Is Open";
pub const DEFAULTS_NAME: &str = "the app\u{2019}s defaults";
pub const IMPORT_SHOW_MODE: &str =
    "Settings cannot be changed while the workspace is in Show Mode.";
pub const IMPORT_GO: &str = "Import";
pub const LEFT_OUT: &str = "Left out of the file:";
pub const FILE_UNREADABLE: &str = "The file could not be read.";
pub const FILE_TOO_LARGE: &str = "The file is too large to be a settings file.";
pub const FILE_DAMAGED: &str = "The file is not an openLab settings file, or it is damaged.";
pub const FILE_NEWER: &str = "The file is from a newer openLab.";
pub const FILE_EMPTY: &str = "The file holds no settings openLab can use.";

pub fn not_written(why: &str) -> String {
    format!("The settings could not be written: {why}")
}

pub fn left_out(what: &str) -> String {
    format!("{what} was not taken.")
}

pub fn mapping_left_out(patch: &str) -> String {
    format!("Where patch {patch} plays was not taken.")
}

pub fn display_left_out(route: &str) -> String {
    format!("The display of output route {route} was not taken.")
}

pub fn quoted(name: &str) -> String {
    format!("\u{201c}{name}\u{201d}")
}

pub fn from_workspace(name: &str) -> String {
    format!("From \u{201c}{name}\u{201d}")
}

/// The name an exported file starts with.
pub fn export_name(workspace: &str) -> String {
    format!("{workspace} Settings")
}

pub fn kept_patches(count: usize) -> String {
    format!("Patches a cue plays through were kept ({count}).")
}

pub fn kept_destinations(count: usize) -> String {
    format!("Destinations a cue sends to were kept ({count}).")
}

pub fn kept_stages(count: usize) -> String {
    format!("Stages a cue plays on were kept ({count}).")
}

pub fn displays_away(count: usize) -> String {
    format!(
        "Output routes shown on a display this computer does not have are unavailable until one is chosen ({count})."
    )
}

pub fn devices_away(count: usize) -> String {
    format!(
        "Patches that play on a device this computer does not have are unavailable until one is chosen ({count})."
    )
}

pub fn group(group: Group) -> &'static str {
    match group {
        Group::General => "General",
        Group::Keys => "Keys",
        Group::OscControls => "OSC addresses for actions",
        Group::Templates => "Cue templates",
        Group::Audio => "Audio",
        Group::Network => "Network destinations",
        Group::Video => "Video outputs",
        Group::Osc => "OSC access",
        Group::Audition => "Audition",
    }
}

// Preferences
pub const PREFERENCES: &str = "Preferences";
pub const PREFS_GENERAL: &str = "General";
pub const PREFS_AUDIO: &str = "Audio";
pub const AT_LAUNCH: &str = "At launch:";
pub const AT_LAUNCH_NOTE: &str = "What openLab does each time it starts on this computer.";
/// The launch choices' names.
pub fn launch(choice: crate::prefs::Launch) -> &'static str {
    use crate::prefs::Launch;
    match choice {
        Launch::Launcher => "Show the launcher",
        Launch::Restore => "Reopen the last workspaces",
        Launch::NewBlank => "Open a new blank workspace",
        Launch::Nothing => "Do nothing",
    }
}
pub const HOLD_KEYS: &str = "Keep the keyboard on openLab in Show Mode";
pub const HOLD_KEYS_NOTE: &str = "While a workspace is in Show Mode and openLab is in front, Alt+Tab, Alt+Esc, Ctrl+Esc and Windows+Tab do nothing. The Windows key by itself still opens Start; the mouse, touchpad gestures and Task Manager always work.";
pub const ASK_OPEN_CUE: &str = "Ask before running a workspace\u{2019}s open cue";
pub const ASK_OPEN_CUE_NOTE: &str = "A workspace can start a cue when it opens. With this ticked, a question comes first. Holding Ctrl and Alt while opening skips the cue.";
pub const AUTOSAVE_AFTER: &str = "Autosave after:";
pub const AUTOSAVE_NOTE: &str = "A workspace is autosaved once it has been left alone for this long, and at least every ten minutes while it is being edited. Autosave is switched on or off for each workspace.";
pub const LOG_LEVEL: &str = "Log level:";
pub const LOG_LEVEL_NOTE: &str =
    "How much the show log records. Each step above 0 adds a line for each such event of a cue.";
pub const DUPLICATE_OSC: &str = "Ignore repeated OSC messages within:";
pub const DUPLICATE_NOTE: &str =
    "An identical message from the same sender inside this time is dropped. 0 drops none.";
pub const MILLISECONDS: &str = "ms";
pub const CLOCK_DEVICE: &str = "Clock device:";
pub const CLOCK_NOTE: &str =
    "The device whose clock the show runs on. A change takes effect the next time openLab starts.";
pub const RESTART_FOR_CLOCK: &str = "The clock device changes when openLab next starts.";
pub const OUTPUT_DEVICE: &str = "Output device";
pub const BUFFER_SIZE: &str = "Buffer size";
pub const BUFFER_NOTE: &str = "Frames per callback: a smaller size answers sooner, a larger one is safer on a slow computer. A change applies at once; cues playing on that device carry on after a short gap.";
pub const NO_OUTPUT_DEVICES: &str = "No output devices were found on this computer. Connect an audio interface, or check the system's sound settings.";
pub const SYSTEM_DEFAULT: &str = "System Default";
pub const CLOCK_NOW: &str = "clock device";
/// The buffer sizes offered, in frames.
pub const BUFFER_SIZES: [u32; 7] = [16, 32, 64, 128, 256, 512, 1024];

pub fn log_level(level: u8) -> &'static str {
    match level {
        0 => "0 - Normal",
        1 => "1 - Cue start and stop",
        2 => "2 - Plus pause, resume and seek",
        _ => "3 - Plus loading",
    }
}

pub fn buffer_of(device: &str) -> String {
    format!("Buffer size of {device}")
}

/// What a device row says under its name: its outputs, and whether the show runs on its clock.
pub fn device_detail(outputs: u32, clock: bool) -> String {
    let mut text = format!("{outputs} outputs");
    if clock {
        text.push_str(" \u{b7} ");
        text.push_str(CLOCK_NOW);
    }
    text
}

// Find Missing Files
pub const MISSING_TITLE: &str = "Find Missing Files";
/// The Find Missing Files window of a workspace, as the macOS app titles it.
pub fn missing_title(workspace: &str) -> String {
    format!("{MISSING_TITLE} \u{2014} {workspace}")
}
pub const SEARCHING: &str = "Searching\u{2026}";
pub const FOUND_PICK: &str = "Choose\u{2026}";
pub const FOUND_CHANGE: &str = "Change\u{2026}";
pub const FOUND_USE: &str = "Use This File";
pub const FOUND_SKIP: &str = "Skip";

pub fn found_several(count: usize) -> String {
    format!("{count} files with this name")
}

pub fn found_question(cue: &str, count: usize, name: &str) -> String {
    format!(
        "{cue}: {count} files named \u{201c}{name}\u{201d} were found. Which one should be used?"
    )
}
pub const RELINK: &str = "Relink";
pub const SEARCH_CUT_SHORT: &str = "The folder was too large to search in full, so the search stopped early: choose a smaller folder to look further.";
pub const SEARCH_CAPPED: &str =
    "Not every match fits in the list: relink these, then search again for the rest.";

pub fn search_failed(why: &str) -> String {
    format!("The search did not finish. {why}")
}

pub fn relink_failed(why: &str) -> String {
    format!("The ticked files were not relinked. {why}")
}

pub fn not_found(count: usize) -> String {
    format!("{count} not found.")
}

/// What Relink did, and how many files are missing still.
pub fn relinked(done: usize, left: usize) -> String {
    let done = match done {
        1 => "Relinked 1 file.".to_owned(),
        _ => format!("Relinked {done} files."),
    };
    match left {
        0 => format!("{done} No file is missing now."),
        1 => format!("{done} 1 file is still missing."),
        _ => format!("{done} {left} files are still missing."),
    }
}

// Overrides and copying media
pub const OVERRIDES_TITLE: &str = "Output Overrides";
pub const OVERRIDE_NETWORK: &str = "Network output";
pub const OVERRIDE_TIMECODE: &str = "Timecode output";
pub const OVERRIDE_TIMECODE_INPUT: &str = "Timecode input";
pub const OVERRIDE_EXTERNAL_INPUT: &str = "OSC from other devices";
pub const OVERRIDE_LOCAL_INPUT: &str = "OSC from this computer";
pub const OVERRIDE_IN: &str = "In";
pub const OVERRIDE_OUT: &str = "Out";
pub const OVERRIDES_OF_NETWORK: &str = "Network";
pub const OVERRIDES_OF_TIMECODE: &str = "Timecode";
pub const OVERRIDES_NOTE: &str = "For every open workspace. Output off: cues run but send nothing. Input off: what comes in does nothing, but an OSC stop of everything still stops the show.";
pub const CAPTURE_HEARS_NOTHING: &str =
    "Capture cannot hear anything: all OSC is off in Output Overrides.";

pub fn copying(cues: usize) -> String {
    format!("Copying the files of {cues} cues\u{2026}")
}

// A QLab workspace
pub const QLAB_TITLE: &str = "New from a QLab Workspace";
pub const QLAB_NOT_READ: &str = "The QLab workspace was not opened";
pub const QLAB_UNSUPPORTED_TEXT: &str = "openLab has no equivalent for these cues. Delete removes a cue. Placeholder keeps its number, name, notes and waits as a red Memo cue, so the cue list keeps its shape.";
pub const QLAB_OUTPUTS_HEADING: &str = "Where should the outputs play?";
pub const QLAB_OUTPUTS_TEXT: &str = "Each audio patch and video output of the QLab workspace is matched by name to a device or display connected now. Change a choice or leave an output unmapped; you can set it later in Workspace Settings.";
pub const QLAB_CUE_COLUMNS: [&str; 5] = ["Number", "Name", "QLab cue type", "Reason", "Action"];
pub const QLAB_OUTPUT_COLUMNS: [&str; 5] =
    ["QLab output", "Type", "Size", "openLab Output", "Match"];
pub const QLAB_AUDIO: &str = "Audio";
pub const QLAB_VIDEO: &str = "Video";
pub const QLAB_NOT_MAPPED: &str = "Not mapped";
pub const QLAB_SYSTEM_OUTPUT: &str = "System Output";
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

pub fn qlab_action(action: QlabCueAction) -> &'static str {
    match action {
        QlabCueAction::Placeholder => "Placeholder",
        QlabCueAction::Delete => "Delete",
    }
}

pub fn notes_omitted(count: u32) -> String {
    format!("\u{2026}and {count} more.")
}

// The notes a converted workspace comes with
pub const QLAB_NOTES_TITLE: &str = "Conversion Notes";
pub const QLAB_NOTES_NONE: &str = "Nothing was dropped or changed.";
pub const QLAB_NOTES_SAVE: &str = "Save Notes\u{2026}";
pub const QLAB_NOTES_DONE: &str = "Done";
pub const QLAB_NOTES_ERROR: &str = "Error";
pub const QLAB_NOTES_WARNING: &str = "Warning";
pub const QLAB_NOTES_NOT_SAVED: &str = "The notes could not be saved.";

pub fn qlab_notes_title(file: &str) -> String {
    format!("Converted from {file}")
}

pub fn qlab_notes_converted(count: u32) -> String {
    format!("Converted: {count}")
}

pub fn qlab_notes_placeholders(count: usize) -> String {
    format!("Kept as placeholders: {count}")
}

pub fn qlab_notes_deleted(count: usize) -> String {
    format!("Deleted: {count}")
}

pub fn qlab_notes_file_name(file: &str) -> String {
    format!("{file} notes.txt")
}

// Audio Inputs
pub const UNTITLED_PATCH: &str = "Untitled patch";

/// A patch's name as lists and titles show it: an unnamed one reads as untitled.
pub fn shown_patch(name: &str) -> &str {
    if name.is_empty() {
        UNTITLED_PATCH
    } else {
        name
    }
}
pub const NEW_INPUT_PATCH: &str = "New Input Patch";
pub const COL_INPUT_DEVICE: &str = "Input device";
pub const REMOVE_INPUT_PATCH: &str = "Remove input patch";
pub const INPUTS_PRIVACY: &str = "Privacy Settings\u{2026}";
pub const INPUTS_ACCESS_DENIED: &str = "openLab may not use audio inputs, so Mic cues cannot play. Allow it in Windows Settings > Privacy & security > Microphone.";
pub const INPUTS_ACCESS_UNDETERMINED: &str =
    "The system asks whether openLab may use audio inputs when a Mic cue first plays.";

/// A device in a patch's device pop-up, with its inputs.
pub fn input_device(name: &str, inputs: u16) -> String {
    if inputs == 1 {
        format!("{name} (1 input)")
    } else {
        format!("{name} ({inputs} inputs)")
    }
}

pub fn input_patch_in_use(patch: &str, cue: &str) -> String {
    let (patch, cue) = (short(patch), short(cue));
    format!(
        "{patch} cannot be removed: Mic cue {cue} reads it. Put that cue on another input patch first."
    )
}

// MIDI Outputs and the MIDI controls
pub const MIDI_NOTE: &str = "Each patch is a name MIDI cues send to, and the output device it reaches on the show's computer.";
pub const MIDI_GRIP: &str = "Drag to move; hold Alt as you let go to make a copy there";
/// A row grip's name, and its tooltip.
pub const GRIP: &str = "Drag to move";
pub const MIDI_PATCH_NAME: &str = "MIDI Patch";
pub const MIDI_UNTITLED: &str = "Untitled patch";
pub const NEW_MIDI_PATCH: &str = "Add Patch";
pub const COL_OUTPUT_DEVICE: &str = "Output device";
pub const MIDI_NO_DEVICE: &str = "No device";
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

pub fn midi_copy(patch: &str) -> String {
    format!("{patch} copy")
}

/// A name in a sentence, cut in its middle at 32 characters, so that the sentence's end is seen.
fn short(name: &str) -> String {
    const MOST: usize = 32;
    let count = name.chars().count();
    if count <= MOST {
        return name.to_owned();
    }
    let head = (MOST - 1) / 2;
    let start: String = name.chars().take(head).collect();
    let end: String = name.chars().skip(count - (MOST - 1 - head)).collect();
    format!("{start}\u{2026}{end}")
}

pub fn midi_patch_in_use(patch: &str, cue: &str) -> String {
    let (patch, cue) = (short(patch), short(cue));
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

// Settings and preferences: the windows' frames, as the macOS app's.
pub const PAGE_VIDEO_DEVICES: &str = "Output Devices";
pub const DONE: &str = "Done";

/// The settings window's title: the workspace it belongs to after it.
pub fn settings_title(workspace: &str) -> String {
    format!("Workspace Settings: {workspace}")
}
pub const IMPORT_KEYS: &str = "Up and Down move, Space ticks, A ticks all, N ticks none.";

/// What the Import sheet asks, naming where the settings come from.
pub fn import_prompt(source: &str) -> String {
    format!(
        "Choose the settings to bring in from {source}. They replace this workspace\u{2019}s current values."
    )
}

/// What a group of an import brings beside its name, where that is not plain.
pub fn includes(group: Group) -> Option<&'static str> {
    match group {
        Group::Audio => {
            Some("Includes the output patches and the devices they play on this computer.")
        }
        Group::Network => Some(
            "Includes each destination\u{2019}s address and the network interface it sends from.",
        ),
        Group::Osc => Some(
            "Includes the OSC and plain-text ports, the passcode table and each passcode\u{2019}s rights.",
        ),
        Group::Video => Some(
            "Includes the stages, the output routes and the display each route is shown on this computer.",
        ),
        _ => None,
    }
}

// The General page, as the macOS app words it.
pub const GO_INTERVAL: &str = "Minimum time between GOs";
pub const KEY_UP: &str = "Wait for the GO key to be released before the next GO";
pub const PANIC_TIME: &str = "Panic fade time";
pub const SECONDS: &str = "seconds";
pub const OPEN_CUE_NUMBER: &str = "When the workspace opens, start cue number:";
/// A ticked open or close cue box left with no number given.
pub const START_CUE_EMPTY: &str = "Enter the number of a cue.";
/// Under a ticked open or close cue whose cue was deleted, or has lost its number.
pub const START_CUE_GONE: &str = "That cue is no longer in the workspace: choose another, or Undo.";
pub const START_CUE_UNNUMBERED: &str =
    "That cue has no number now: give it one, or choose another.";
/// The open or close cue's field was given a number no cue has.
pub fn no_cue_with_number(typed: &str) -> String {
    format!("No cue has the number \u{201c}{typed}\u{201d}.")
}
pub const CLOSE_CUE_NUMBER: &str = "Before the workspace closes, offer cue number:";
pub const AUTOSAVE_THIS: &str = "Autosave this workspace";
pub const BACKUP_COPIES: &str = "Automatically make backup copies of this workspace";
pub const BACKUP_COPIES_NOTE: &str = "Each autosave also puts a copy in a backups folder beside the show file, once it has been saved.";
pub const BACKUP_BEFORE_SAVING: &str = "Make a backup copy before saving";
pub const ROTATE_BACKUPS: &str = "Rotate backups";
/// The button that shows the backups folder, named as each system's file browser is.
pub const REVEAL_BACKUPS: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else {
    "Show in Explorer"
};

pub fn reveal_failed(error: &str) -> String {
    format!("The backups folder did not open: {error}")
}

/// "Backups size: 1.9 MB", in the decimal units a file browser uses.
pub fn backups_size(bytes: u64) -> String {
    format!("Backups size: {}", byte_count(bytes))
}

/// "0 bytes", "1 byte", "12 KB", "1.9 MB", "2.25 GB": whole kilobytes, a tenth of a megabyte,
/// a hundredth of anything larger.
pub fn byte_count(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["GB", "TB", "PB", "EB"];
    match bytes {
        1 => "1 byte".to_owned(),
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", (bytes as f64 / 1e3).round()),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => {
            let mut value = bytes as f64 / 1e9;
            let mut unit = 0;
            while value >= 1000.0 && unit + 1 < UNITS.len() {
                value /= 1000.0;
                unit += 1;
            }
            let name = UNITS.get(unit).copied().unwrap_or("EB");
            format!("{value:.2} {name}")
        }
    }
}
pub const ROTATE_NOTE: &str =
    "Keeps the newest 20 from the last hour, then one an hour for a day, then one a day.";
pub const NUMBER_STEP: &str = "Number new cues, step";
pub const LOAD_AHEAD: &str = "New cues load ahead";
pub const LOCK_PLAYHEAD: &str = "Lock the playhead to the selection";
pub const COPY_MEDIA_ON_ADD: &str = "Copy media into the show folder when files are added";
pub const COPY_MEDIA_NOTE: &str = "A file set as a cue's target is copied into the show folder's audio or video folder and the cue plays the copy, so the folder holds everything the show needs. A file the folder already has is not copied again. Not while the show has never been saved.";
pub const ROW_SIZE: &str = "Cue list row size";
pub const CART_TILE_SIZE: &str = "Cart tile size";
pub const NEWEST_ON_TOP: &str = "Show the newest active cue at the top of Active Cues";
pub const WAITING: &str = "Waiting\u{2026}";
pub const ESC: &str = "Esc";

// Audition
pub const AUDITION_INTRO: &str =
    "Where cues play when you audition them, so that they can be tried beside a running show.";
pub const AUDITION_NOTE: &str = "A chosen output that is missing or disconnected is never replaced by the show\u{2019}s: its cues are skipped, and Warnings says so.";
pub const AUDITION_AUDIO: &str = "Audio:";
pub const AUDITION_VIDEO: &str = "Video:";
pub const AUDITION_MIDI: &str = "MIDI:";
pub const AUDITION_TIMECODE: &str = "Timecode:";
pub const AUDITION_NETWORK: &str = "Network:";
pub const AUDITION_PATCH_CUES: &str = "Cues that target a patch:";
pub const AUDITION_EDIT: &str = "Edit\u{2026}";
pub const AUDITION_OWN_PATCH: &str = "Each cue\u{2019}s own patch";
pub const AUDITION_OWN_STAGE: &str = "Each cue\u{2019}s own stage";
pub const AUDITION_OWN_DESTINATION: &str = "Each cue\u{2019}s own destination";
pub const AUDITION_NONE: &str = "No output";
pub const AUDITION_WINDOW: &str = "A window for each stage";
pub const AUDITION_WINDOWS: &str = "Show Audition Windows";
pub const AUDITION_WINDOWS_TIP: &str = "Open the window of each stage auditioned since the workspace was opened, or of every stage if none was. A video cue auditioned in a window opens its stage\u{2019}s by itself.";
pub const AUDITION_PATCHES: &str = "Audio Patches";
pub const AUDITION_STAGES: &str = "Stages";
pub const AUDITION_MIDI_PATCHES: &str = "MIDI Patches";
pub const AUDITION_DESTINATIONS: &str = "Network Destinations";
pub const AUDITION_PATCH_NOTHING: &str = "Change nothing";
pub const AUDITION_PATCH_ACT: &str = "Change the patch, in the show too";

/// The Edit button of a row of the Audition page, as it is read out.
pub fn audition_edit(row: &str) -> String {
    format!("{AUDITION_EDIT} {row}")
}

/// What Edit opens, or why it is off.
pub fn audition_edit_tip(stage: bool, on: bool) -> &'static str {
    match (stage, on) {
        (true, true) => "Edit the chosen stage",
        (true, false) => "Choose a stage first",
        (false, true) => "Edit the chosen patch",
        (false, false) => "Choose a patch first",
    }
}

/// Said after audition outputs came in that name a patch or stage the workspace does not have.
pub fn auditions_silenced(count: usize) -> String {
    format!(
        "Audition outputs whose patch or stage is not in this workspace were set to no output ({count})."
    )
}

/// Said after a key map came in that left actions without a key.
pub fn keys_left(count: usize) -> String {
    format!(
        "Actions whose usual key is a cue\u{2019}s hotkey here were left without a key ({count})."
    )
}
