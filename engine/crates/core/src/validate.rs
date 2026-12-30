// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace validation (NFR-03). Problems that would make the show ambiguous are errors
//! (the file is refused); everything else is repaired or left for the cue to show as broken,
//! with a warning naming the cue.
//!
//! After [`repair`], every number in the workspace is finite and in range, so the workspace
//! always saves and loads back unchanged.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use crate::audition::AuditionRow;
use crate::cart::{
    CartGrid, CartPosition, MAX_CART_CUES, MAX_CART_SIZE, MIN_CART_SIZE, allowed_in_cart,
};
use crate::cue::{
    ContinueMode, Cue, FadeLevels, FadeSpec, GroupMode, Hotkey, PatchFadeLevels, TargetType,
};
use crate::cue::{
    CueKind, CueLevels, LevelLimits, MAX_CHANNELS, MAX_CUE_OUTPUTS, MAX_DB, MAX_DEVICE_OUTPUTS,
    MAX_SLICE_MARKERS, MAX_TIME, OUTPUT_MAX_DB_RANGE, OUTPUT_MIN_DB_RANGE, OscArg, PlayCount,
    SILENCE_DB, SliceMarker,
};
use crate::effects::{EffectIssue, Effects, EffectsOf, Medium, repair_pairs};
use crate::limits::{fade_holds_levels, relative_targets};
use crate::model::{
    CueId, CueList, CueListId, MAX_PANIC_DURATION, NetworkPatchId, OutputPatch, PatchCrosspoint,
    PatchId, PatchOutput, RegionId, RouteId, StageId, Target, Workspace, WorkspaceSettings,
    hotkey_field,
};
use crate::network::MAX_HOST_BYTES;
use crate::osc_access::{
    MAX_OSC_PASSCODE_BYTES, MAX_OSC_PASSCODES, OscAccess, is_valid_new_passcode,
};
use crate::picture::BlendMode;
use crate::tree::walk_mut;
use crate::video::{
    MAX_REGIONS, MAX_ROUTE_PIXELS, MAX_ROUTES, MAX_STAGE_LAYER, MAX_STAGE_PIXELS, MAX_STAGES,
    OutputRoute, Stage,
};
use crate::video_blend::{MAX_BLEND_GAMMA, MIN_BLEND_GAMMA};
use crate::video_warp::{MAX_WARP_POINTS, MAX_WARPED_REGIONS, Warp, WarpKind};

/// Longest name of a workspace, cue list, patch or network patch, in Unicode scalar values (not
/// bytes: a name in any script gets the same room, and a UI text field counts characters).
/// QLab 5 documents no limit; it took 300 characters, and we allow 1024.
pub const MAX_NAME_SCALARS: usize = 1024;

/// Longest cue name, in bytes: 256 characters of any script (at most 4 bytes each). Cue names are
/// free text otherwise (QLab 5 sets no rule).
pub const MAX_CUE_NAME_BYTES: usize = 1024;

/// Longest cue notes, in bytes (the bound on a Network cue's string argument too).
pub const MAX_CUE_NOTES_BYTES: usize = 64 * 1024;

/// Hard bounds on a Network cue's address and arguments. QLab 5 accepts a malformed message and
/// shows the cue broken until it is fixed (manual pp. 371-372), so the send limits in `network`
/// are not enforced at the edit: the cue engine reports `network_message_invalid` and never
/// sends. These bounds, far above the send limits (512 / 32 / 4096 bytes), only keep a hostile
/// or broken client from filling the document with megabytes through one command. Load keeps a
/// value over them and warns ([`IssueKind::TooLarge`]).
pub const MAX_NETWORK_ADDRESS_BYTES: usize = 64 * 1024;
pub const MAX_NETWORK_ARGS: usize = 1024;
pub const MAX_NETWORK_STRING_BYTES: usize = 64 * 1024;

/// Why `name` is refused as a new name (workspace, cue list, patch, network patch): too long, or
/// holding a control character other than a newline (NUL, a tab, escape codes, a carriage
/// return). A newline is allowed, as in QLab 5's names. Load keeps such a name and warns
/// ([`IssueKind::InvalidName`]).
pub fn name_problem(name: &str) -> Option<&'static str> {
    // Bounded scan: stops at the first control character or just past the limit.
    if name.chars().take(MAX_NAME_SCALARS + 1).count() > MAX_NAME_SCALARS {
        Some("a name is at most 1024 characters")
    } else if name.chars().any(|c| c.is_control() && c != '\n') {
        Some("a name cannot contain control characters other than a newline")
    } else {
        None
    }
}

/// Why `host` is refused as a new network patch host: longer than a DNS name
/// ([`MAX_HOST_BYTES`]) or holding a control character. Whether it can be addressed at all is
/// [`check_endpoint`](crate::check_endpoint)'s question and makes a Network cue broken, not the
/// edit refused.
pub fn host_problem(host: &str) -> Option<&'static str> {
    if host.len() > MAX_HOST_BYTES {
        Some("a host is at most 253 bytes")
    } else if host.chars().any(char::is_control) {
        Some("a host cannot contain control characters")
    } else {
        None
    }
}

/// Longest network interface name, in characters: the longest Windows gives an adapter.
pub const MAX_INTERFACE_CHARS: usize = 256;

/// Why `name` cannot name a network interface, or none. A name is what the system calls the
/// interface (`en0`, `wlp3s0`, or Windows' `Ethernet 2`), so it may be any text of up to
/// [`MAX_INTERFACE_CHARS`] characters with no control character. Whether such an interface
/// exists on this computer is asked when a message is sent, not here: a show moves between
/// computers.
pub fn interface_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("an interface name is not empty; leave the interface automatic instead")
    } else if name.chars().count() > MAX_INTERFACE_CHARS {
        Some("an interface name is at most 256 characters")
    } else if name.chars().any(char::is_control) {
        Some("an interface name cannot contain control characters")
    } else {
        None
    }
}

/// Deepest allowed cue nesting (a top-level cue is depth 1). Keeps every valid workspace within
/// the JSON parser's recursion limit, so whatever saves also loads.
pub const MAX_GROUP_DEPTH: usize = 32;
/// Largest auto-numbering start value and increment.
pub const MAX_AUTO_NUMBER: f64 = 1_000_000.0;
/// The most names `settings.toolbox_order` holds (more than there are cue types).
pub const MAX_TOOLBOX_ROWS: usize = 64;
/// The longest name in `settings.toolbox_order`.
pub const MAX_TOOLBOX_NAME: usize = 32;
/// Shortest slice of an Audio cue, seconds: between its trim points and slice markers, every
/// slice (and so every loop) is at least this long. QLab 5 refuses a shorter slice or trim in its
/// editor (nothing under 0.05 s), and plays a loop of exactly this length (QLab check D6).
pub const MIN_SLICE_SECONDS: f64 = 0.05;

/// Whether a slice of `seconds` is shorter than [`MIN_SLICE_SECONDS`]. With a margin far below
/// one sample, so that times typed in milliseconds (`1.051 - 1.0`) are not refused for the
/// rounding of their difference.
fn slice_too_short(seconds: f64) -> bool {
    seconds < MIN_SLICE_SECONDS - 1e-9
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Repaired or left for the cue to show as broken; the workspace still loads.
    Warning,
    /// The workspace is refused.
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidationIssue {
    pub severity: Severity,
    /// The cue the issue is about, if any.
    pub cue_id: Option<CueId>,
    pub kind: IssueKind,
}

/// What is wrong. Typed so the UI can render and localise it. `field` names the JSON field,
/// with nested objects joined by dots (e.g. `levels.master_db`, `settings.panic_duration`).
#[derive(Clone, Debug, PartialEq)]
pub enum IssueKind {
    /// Error: another cue already has `cue_id`.
    DuplicateCueId,
    /// Error.
    DuplicateCueListId { id: CueListId },
    /// Error.
    DuplicatePatchId { id: PatchId },
    /// Error.
    DuplicateNetworkPatchId { id: NetworkPatchId },
    /// Error.
    DuplicateMidiPatchId { id: crate::model::MidiPatchId },
    /// More than [`MAX_MIDI_PATCHES`](crate::MAX_MIDI_PATCHES) MIDI patches: the rest were removed.
    TooManyMidiPatches,
    /// Error.
    DuplicateInputPatchId { id: crate::model::InputPatchId },
    /// More than [`MAX_INPUT_PATCHES`](crate::MAX_INPUT_PATCHES) input patches: the rest were
    /// removed.
    TooManyInputPatches,
    /// Error.
    DuplicateStageId { id: StageId },
    /// The stage's size was outside 1 to [`MAX_STAGE_PIXELS`] a side; it was clamped.
    StageSize { stage: StageId },
    /// The stage's layer was above [`MAX_STAGE_LAYER`]; it was clamped.
    StageLayer { stage: StageId },
    /// More than [`MAX_STAGES`] stages; the extra ones were dropped.
    TooManyStages,
    /// Error.
    DuplicateRouteId { id: RouteId },
    /// Error: two regions (of any stages) share an id.
    DuplicateRegionId { id: RegionId },
    /// The route's size was outside 1 to [`MAX_ROUTE_PIXELS`] a side; it was clamped.
    RouteSize { route: RouteId },
    /// The route's rotation was not 0, 90, 180 or 270; it was set to 0.
    RouteRotation { route: RouteId },
    /// More than [`MAX_ROUTES`] routes; the extra ones were dropped.
    TooManyRoutes,
    /// The stage had more than [`MAX_REGIONS`] regions; the extra ones were dropped.
    TooManyRegions { stage: StageId },
    /// The region did not lie wholly inside its stage; it was moved (and shrunk) inside.
    RegionBounds { stage: StageId, region: RegionId },
    /// The region named a route the workspace does not have; it now has none.
    RegionRouteMissing { region: RegionId, route: RouteId },
    /// An edge blend of the region was wider than its side; it was cut to the side.
    RegionBlend { region: RegionId },
    /// The stage's blend gamma was not a number from 0.1 to 5; it was set within that.
    StageBlendGamma { stage: StageId },
    /// The stage's mask path was empty, too long or had control characters; it was removed.
    StageMask { stage: StageId },
    /// The region's warp was not one a region may have (`Warp::problem`), or took the workspace
    /// past [`MAX_WARP_POINTS`] or [`MAX_WARPED_REGIONS`]; the region is unwarped.
    RegionWarp { stage: StageId, region: RegionId },
    /// The route's warp kind was not one this version knows; it is Perspective.
    RouteWarp { route: RouteId },
    /// Error: the cue is nested deeper than [`MAX_GROUP_DEPTH`].
    NestingTooDeep,
    /// `number` was already used by `first`; this cue's number was cleared.
    DuplicateCueNumber { number: String, first: CueId },
    /// `number` was already used by the cue list `first`; this list's number was cleared.
    DuplicateListNumber { number: String, first: CueListId },
    /// The target cue does not exist.
    TargetMissing { target: CueId },
    /// The target cue's kind cannot be targeted by this cue (e.g. a Fade targeting a Memo).
    TargetWrongKind { target: CueId },
    /// The cue targets itself.
    TargetSelf,
    /// The Start cue would start itself again: through a chain of such cues, or
    /// by starting a group that contains it.
    TriggerCycle,
    /// The Audio cue's patch does not exist.
    PatchMissing { patch: PatchId },
    /// The Network cue's destination does not exist.
    NetworkPatchMissing { patch: NetworkPatchId },
    /// The Video or Text cue's stage does not exist.
    StageMissing { stage: StageId },
    /// A time was NaN, negative or above its maximum (24 h unless documented); it was clamped.
    InvalidTime { field: &'static str },
    /// A level was NaN or above [`MAX_DB`]; it was clamped (NaN becomes silence).
    InvalidLevel { field: &'static str },
    /// Some other number was out of range or not finite; it was clamped or reset.
    InvalidValue { field: &'static str },
    /// The open cue (`open`) or the close cue of the settings was turned off: it named a cue the
    /// workspace does not have (`missing`; the id was cleared too) or was ticked without a cue.
    StartCueOff { open: bool, missing: bool },
    /// The audition output `row` named a patch or stage the workspace does not have: it was set
    /// to no output.
    AuditionOutputMissing { row: AuditionRow },
    /// A cart held a Group cue or more cues than its largest grid has tiles: it opened as a cue
    /// list, its cues kept.
    CartOpenedAsList { list: CueListId },
    /// An Audio cue's end time was not after its start time; it was cleared (play to end).
    InvalidEndTime,
    /// An Audio cue's end time was less than [`MIN_SLICE_SECONDS`] after its start time; it was
    /// moved to exactly that (`end`), the shortest trim QLab 5 allows.
    EndTimeTooShort { end: f64 },
    /// A slice marker at `time` was at or outside the trim points; it was removed.
    SliceOutsideTrim { time: f64 },
    /// A second slice marker at `time` was removed.
    DuplicateSlice { time: f64 },
    /// The slice marker at `time` made a slice shorter than [`MIN_SLICE_SECONDS`] (counted from
    /// the start time or the marker before it, or up to the end time) and the slice next to it
    /// left no room to lengthen it: it was removed, and the merged slice plays as the longer of
    /// the two did.
    SliceTooShort { time: f64 },
    /// The slice marker at `from` made a slice shorter than [`MIN_SLICE_SECONDS`]; it was moved
    /// to `to`, which makes that slice exactly that long, keeping its play count.
    SliceMoved { from: f64, to: f64 },
    /// Slice markers were out of order; they were sorted.
    SlicesUnsorted,
    /// The cue had `count` more slice markers than [`MAX_SLICE_MARKERS`], the most the audio
    /// engine can play; the last ones were removed.
    TooManySlices { count: usize },
    /// `count` entries of `field` referred to channels or outputs that do not exist; removed.
    IndexOutOfRange { field: &'static str, count: usize },
    /// The Audio cue has `count` more outputs than its patch; they are kept but silent.
    UnpatchedOutputs { count: usize },
    /// `count` repeated entries of `field` were removed (the first is kept).
    DuplicateEntries { field: &'static str, count: usize },
    /// A hotkey's key name is empty or has upper-case letters, whitespace or control
    /// characters, so it would never fire. Left as is.
    InvalidHotkey { field: &'static str },
    /// A patch had no outputs (one was added) or more than [`MAX_CUE_OUTPUTS`] (extras removed).
    PatchChannelCount { patch: PatchId },
    /// A patch level was out of range (clamped), or a crosspoint or device-output entry named
    /// an output no patch can have or repeated a pair (removed).
    InvalidPatchValue { patch: PatchId, field: &'static str },
    /// `second_trigger` is `play_next` or `play_previous` on a cue that is not a Playlist group:
    /// kept, but a second trigger does nothing (as `nothing`) until the cue is one.
    SecondTriggerNeedsPlaylist,
    /// The cue's hotkey is the workspace's key for `action` (a field of `settings.hotkeys`, e.g.
    /// `go` for Space): kept, but the workspace action wins and the key never starts the cue
    /// (QLab 5's "Hotkey used by workspace", check K1b).
    HotkeyUsedByWorkspace { action: &'static str },
    /// Warning, only when loading a show file older than version 3: this Fade cue targets a
    /// group, and since version 3 a group Fade moves each child relative to its level (QLab 5,
    /// check F2) where it used to set it, so the cue may now sound different. Kept as it is.
    GroupFadeNowRelative,
    /// Warning, only when loading a show file older than version 6: the workspace had its own
    /// Next Cue or Previous Cue key. Version 6 has none (QLab 5's key map has no such action and
    /// takes no Up or Down arrow; the arrows and Select Next / Previous move the selection and
    /// with it the playhead), so the key was removed.
    PlayheadKeysRemoved,
    /// Warning, only when loading a show file older than version 7: a patch output had a delay.
    /// Version 7 has none (QLab 5 has no per-output delay), so the delays were removed and those
    /// outputs now play undelayed.
    OutputDelaysRemoved,
    /// Warning, only when loading a show file older than version 9: it had a global master level
    /// other than 0 dB. Version 9 has none (QLab 5 has no global master), so the level was removed
    /// and the show plays as its cue and patch levels say.
    GlobalMasterRemoved,
    /// Warning, once, on load: levels in the file were between silence and the workspace's minimum
    /// volume limit. At or below the minimum is silence (QLab 5), so they were made silent.
    LevelsBelowMinimum,
    /// Warning: the file's `show_mode` is not `true` or `false`, so the workspace opens in Edit
    /// Mode.
    ShowModeUnreadable,
    /// An OSC rights set had Edit or Control without View: they were cleared. `row` is the
    /// passcode row (`None`: the No Passcode row).
    OscRightsNeedView { row: Option<usize> },
    /// The OSC passcode in row `row` was removed (`reason`: empty, too long, a repeat, or past
    /// the table's size limit). Passcodes are never named: they are secret.
    OscPasscodeDropped { row: usize, reason: &'static str },
    /// The custom OSC address of `action` was removed: `reason` says what was wrong with it (an
    /// address the OSC dictionary has, or another action's, included). The address is not named:
    /// it may be long or hold control characters.
    OscControlDropped {
        action: crate::OscControlAction,
        /// As far as one may be long.
        address: String,
        reason: crate::OscAddressProblem,
    },
    /// The OSC passcode in row `row` is not made of digits only (QLab's are numeric): kept, since
    /// removing it would change who can connect, but the user should replace it.
    OscPasscodeNotDigits { row: usize },
    /// The name or host in `field` (`name`, `cue_lists.name`, `patches.name`, `patches.outputs.name`,
    /// `network_patches.name`, `network_patches.host`, `network_patches.interface`) is over-long or has a control character:
    /// kept as it is, since load never refuses a show; editing it needs a valid value.
    InvalidName { field: &'static str },
    /// The cue's `field` (`name`, `notes`, `address`, `args`, `args.value`) is over its memory
    /// bound of `limit` (bytes; entries for `args`): kept as it is, since load never refuses a
    /// show; an edit cannot put such a value in a cue.
    TooLarge { field: &'static str, limit: usize },
    /// Something about the effects of the cue, or of `patch`.
    Effect {
        patch: Option<PatchId>,
        issue: EffectIssue,
    },
}

impl IssueKind {
    /// Reports a state the model holds on purpose (routing beyond a patch's outputs, an effect
    /// openLab does not have): nothing is repaired, and no edit is refused for it.
    pub(crate) fn is_kept_state(&self) -> bool {
        matches!(
            self,
            Self::UnpatchedOutputs { .. }
                | Self::Effect {
                    issue: EffectIssue::Missing { .. },
                    ..
                }
        )
    }
}

/// A field as the operator knows it, and whether the words take a plural verb.
fn field_words(field: &str) -> (String, bool) {
    let (words, plural) = match field {
        "pre_wait" => ("pre-wait", false),
        "post_wait" => ("post-wait", false),
        "duration" => ("duration", false),
        "start_time" => ("start time", false),
        "end_time" => ("end time", false),
        "load_to_time" => ("load to time", false),
        "fade_in.duration" => ("fade-in time", false),
        "fade_out.duration" => ("fade-out time", false),
        "fade_and_stop_others.duration" => ("time to fade out the other cues", false),
        "duck_others.duration" => ("time to duck the other cues", false),
        "duck_others.db" => ("level to duck the other cues to", false),
        "levels" => ("levels", true),
        "levels.master_db" | "master_db" => ("main level", false),
        "levels.outputs" => ("output levels", true),
        "levels.outputs.db" | "levels.output_db" | "outputs.level_db" => ("output level", false),
        "levels.crosspoints" | "crosspoints" => ("crosspoint levels", true),
        "levels.crosspoints.db" | "crosspoints.db" => ("crosspoint level", false),
        "levels.gangs" => ("gangs", true),
        "levels.input_db" => ("input levels", true),
        "levels.input_db.db" => ("input level", false),
        "levels.trim_db" => ("main trim", false),
        "levels.output_trim_db" => ("output trims", true),
        "levels.output_trim_db.db" => ("output trim", false),
        "device_outputs" => ("device output settings", true),
        "device_outputs.level_db" => ("device output level", false),
        "outputs.channels" => ("cue output pairs", true),
        "device_outputs.channels" => ("device output pairs", true),
        "curve" | "fade_curve" => ("fade curve", false),
        "crossfade.duration" => ("crossfade time", false),
        "crossfade.fade_out" => ("crossfade fade-out curve", false),
        "crossfade.fade_in" => ("crossfade fade-in curve", false),
        "fps" => ("send rate (1 to 120 messages a second)", false),
        "fade_from" => ("fade start value (at most 1,000,000,000 either way)", false),
        "fade_to" => ("fade end value (at most 1,000,000,000 either way)", false),
        "fade_shape" => ("built-in fade shape", false),
        "rate" | "rate.to" => ("playback rate (0.03 to 33)", false),
        "slices.time" => ("slice markers", true),
        "triggers.hotkey" => ("hotkey", false),
        "triggers.wall_clock" => ("time-of-day trigger", false),
        "triggers.midi" => ("MIDI trigger", false),
        "triggers.timecode" => ("timecode trigger", false),
        "cart_position" => ("tile in its cart", false),
        "continue_mode" => ("continue mode (a cue in a cart does not continue)", false),
        "timecode.channel" => ("timecode input channel (1 to 64)", false),
        "timecode.freewheel" => ("timecode freewheel time (0 to 2 seconds)", false),
        "timecode.lookback" => ("timecode lookback time", false),
        "timecode.midi_device" => ("timecode MIDI input", false),
        "settings.midi_controls" => ("MIDI controls", true),
        "channel" => ("MIDI channel", false),
        "byte1" | "byte2" => ("MIDI data byte", false),
        "bend" => ("pitch bend", false),
        "msc_format" => ("MSC command format", false),
        "msc_device_id" => ("MSC device ID", false),
        "q_number" => ("MSC cue number", false),
        "q_list" => ("MSC cue list", false),
        "q_path" => ("MSC cue path", false),
        "sysex" => ("SysEx message", false),
        "address" => ("message address", false),
        "message_text" => ("text or hex message (at most 64 KiB)", false),
        "args" => ("message arguments", true),
        "args.value" => ("longest text argument", false),
        "notes" => ("notes", true),
        "notes_runs" => ("styled parts of its notes", true),
        "runs" => ("styled parts of its text", true),
        "name" => ("name", false),
        "cue" | "settings" | "patch" => ("settings", true),
        "settings.auto_number_increment" => ("step for numbering new cues", false),
        "settings.osc_port" => ("OSC port", false),
        "settings.osc_text_port" => ("plain-text port", false),
        "settings.min_go_interval" => ("double-GO protection time", false),
        "settings.output_max_db" => ("maximum volume limit", false),
        "settings.output_min_db" => ("minimum volume limit", false),
        "settings.panic_duration" => ("panic fade time", false),
        other => {
            if let Some(action) = other.strip_prefix("settings.hotkeys.") {
                return (format!("{} key", action_words(action)), false);
            }
            let words = other.strip_prefix("settings.").unwrap_or(other);
            return (words.replace(['_', '.'], " "), words.ends_with('s'));
        }
    };
    (words.to_owned(), plural)
}

/// The path of a cue list's own field, from the cue's field it is judged as.
fn list_field(field: &str) -> &'static str {
    match field {
        "notes" => "cue_lists.notes",
        "notes_runs" => "cue_lists.notes_runs",
        "triggers.hotkey" => "cue_lists.triggers.hotkey",
        "triggers.wall_clock" => "cue_lists.triggers.wall_clock",
        "triggers.midi" => "cue_lists.triggers.midi",
        "triggers.timecode" => "cue_lists.triggers.timecode",
        "fade_and_stop_others.duration" => "cue_lists.fade_and_stop_others.duration",
        "duck_others.duration" => "cue_lists.duck_others.duration",
        "duck_others.db" => "cue_lists.duck_others.db",
        _ => "cue_lists.settings",
    }
}

/// A workspace key's action as its key map row names it.
fn action_words(action: &str) -> String {
    match action {
        "go" => "GO".to_owned(),
        other => other.replace('_', " "),
    }
}

/// What a field-level issue is about: the cue's own field ("its notes"), a named part of the
/// workspace ("a cue list's name"), or the workspace's own setting; and whether it is plural.
fn subject(field: &str, of_cue: bool) -> (String, bool) {
    let owned = |s: &str| (s.to_owned(), false);
    match field {
        "cue_lists.name" => owned("a cue list's name"),
        "cart.rows" => owned("a cart's number of rows (1 to 15, room for its cues)"),
        "cart.columns" => owned("a cart's number of columns (1 to 15, room for its cues)"),
        "patches.name" => owned("an audio patch's name"),
        "patches.outputs.name" => owned("the name of an audio patch's output"),
        "network_patches.name" => owned("a network destination's name"),
        "network_patches.host" => owned("a network destination's address"),
        "network_patches.interface" => owned("a network destination's network interface"),
        "midi_patches.name" => owned("a MIDI patch's name"),
        "midi_patches.device" => owned("a MIDI patch's device name"),
        "input_patches.name" => owned("an input patch's name"),
        "input_patches.device" => owned("an input patch's device name"),
        "stages.name" => owned("a stage's name"),
        "routes.name" => owned("an output route's name"),
        _ if field.starts_with("cue_lists.") => {
            let (words, plural) = field_words(field.trim_start_matches("cue_lists."));
            (format!("a cue list's {words}"), plural)
        }
        _ => {
            let (words, plural) = field_words(field);
            let owner = if of_cue { "its" } else { "the workspace's" };
            (format!("{owner} {words}"), plural)
        }
    }
}

/// `count` entries of a list field, in words: "2 crosspoint levels", "1 gang".
fn counted(field: &str, count: usize) -> String {
    let (words, _) = field_words(field);
    if count == 1 {
        let one = words.strip_suffix('s').unwrap_or(&words);
        format!("1 {one}")
    } else {
        format!("{count} {words}")
    }
}

/// "is" or "are", "was" or "were".
fn be(plural: bool, past: bool) -> &'static str {
    match (plural, past) {
        (false, false) => "is",
        (true, false) => "are",
        (false, true) => "was",
        (true, true) => "were",
    }
}

/// "it" or "they".
fn it(plural: bool) -> &'static str {
    if plural { "they" } else { "it" }
}

/// An issue said of a refused edit: what is wrong with the new value, never a repair or a value
/// kept, since nothing was changed.
pub struct Refused<'a>(&'a ValidationIssue);

impl fmt::Display for Refused<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(id) = self.0.cue_id {
            write!(f, "{}: ", id.0)?;
        }
        self.0.describe(f, true)
    }
}

/// An issue without the cue's id in front, for a line that names the cue itself.
pub struct Described<'a>(&'a ValidationIssue);

impl fmt::Display for Described<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.describe(f, false)
    }
}

impl ValidationIssue {
    /// The issue as the reason an edit was refused.
    pub fn as_refusal(&self) -> Refused<'_> {
        Refused(self)
    }

    /// The issue as a load repair, without the cue's id in front.
    pub fn described(&self) -> Described<'_> {
        Described(self)
    }

    /// Whether the cue engine reports this as one of the cue's own problems (a target, patch,
    /// destination or stage gone), so a load repair saying it again would repeat it.
    pub fn is_cue_problem(&self) -> bool {
        matches!(
            self.kind,
            IssueKind::TargetMissing { .. }
                | IssueKind::TargetWrongKind { .. }
                | IssueKind::TargetSelf
                | IssueKind::PatchMissing { .. }
                | IssueKind::NetworkPatchMissing { .. }
                | IssueKind::StageMissing { .. }
        )
    }
}

impl fmt::Display for ValidationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(id) = self.cue_id {
            write!(f, "{}: ", id.0)?;
        }
        self.describe(f, false)
    }
}

impl ValidationIssue {
    /// The words for the issue: a repair made on load, or (`refused`) what is wrong with an edit
    /// that was refused.
    fn describe(&self, f: &mut fmt::Formatter<'_>, refused: bool) -> fmt::Result {
        let of_cue = self.cue_id.is_some();
        match &self.kind {
            IssueKind::DuplicateCueId => write!(f, "duplicate cue id"),
            IssueKind::DuplicateCueListId { id } => write!(f, "duplicate cue list id {}", id.0),
            IssueKind::DuplicatePatchId { id } => write!(f, "duplicate patch id {}", id.0),
            IssueKind::DuplicateStageId { id } => write!(f, "duplicate stage id {}", id.0),
            IssueKind::StageSize { stage } => write!(
                f,
                "stage {}: its size was outside 1 to {MAX_STAGE_PIXELS} pixels a side, so it was set to the nearest allowed size",
                stage.0
            ),
            IssueKind::StageLayer { stage } => write!(
                f,
                "stage {}: its layer was above {MAX_STAGE_LAYER}, so it was set to {MAX_STAGE_LAYER}",
                stage.0
            ),
            IssueKind::TooManyStages => {
                write!(
                    f,
                    "the workspace had more than {MAX_STAGES} stages, so the extra stages were removed"
                )
            }
            IssueKind::DuplicateRouteId { id } => write!(f, "duplicate output route id {}", id.0),
            IssueKind::DuplicateRegionId { id } => write!(f, "duplicate region id {}", id.0),
            IssueKind::RouteSize { route } => write!(
                f,
                "output route {}: its size was outside 1 to {MAX_ROUTE_PIXELS} pixels a side, so it was set to the nearest allowed size",
                route.0
            ),
            IssueKind::RouteRotation { route } => write!(
                f,
                "output route {}: its rotation was not 0, 90, 180 or 270, so it was set to 0",
                route.0
            ),
            IssueKind::TooManyRoutes => write!(
                f,
                "the workspace had more than {MAX_ROUTES} output routes, so the extra routes were removed"
            ),
            IssueKind::TooManyRegions { stage } => write!(
                f,
                "stage {}: it had more than {MAX_REGIONS} regions, so the extra regions were removed",
                stage.0
            ),
            IssueKind::RegionBounds { stage, region } => write!(
                f,
                "stage {}, region {}: the region was not inside its stage, so it was moved inside",
                stage.0, region.0
            ),
            IssueKind::RegionRouteMissing { region, route } => write!(
                f,
                "region {}: its output route {} was not found, so it now has none",
                region.0, route.0
            ),
            IssueKind::RegionBlend { region } => write!(
                f,
                "region {}: an edge blend was wider than the region, so it was cut to the region",
                region.0
            ),
            IssueKind::StageBlendGamma { stage } => write!(
                f,
                "stage {}: its blend gamma was not from {MIN_BLEND_GAMMA} to {MAX_BLEND_GAMMA}, so it was set to the nearest allowed value",
                stage.0
            ),
            IssueKind::StageMask { stage } => write!(
                f,
                "stage {}: its mask path could not be used, so the stage has no mask",
                stage.0
            ),
            IssueKind::RegionWarp { stage, region } => write!(
                f,
                "stage {}, region {}: its warp was damaged or too large, so the region is unwarped",
                stage.0, region.0
            ),
            IssueKind::RouteWarp { route } => write!(
                f,
                "output route {}: its warp type was not known, so it is perspective",
                route.0
            ),
            IssueKind::DuplicateNetworkPatchId { id } => {
                write!(f, "duplicate network patch id {}", id.0)
            }
            IssueKind::DuplicateMidiPatchId { id } => {
                write!(f, "duplicate MIDI patch id {}", id.0)
            }
            IssueKind::TooManyMidiPatches => write!(
                f,
                "more than {} MIDI patches, so the rest were removed",
                crate::MAX_MIDI_PATCHES
            ),
            IssueKind::DuplicateInputPatchId { id } => {
                write!(f, "duplicate input patch id {}", id.0)
            }
            IssueKind::TooManyInputPatches => write!(
                f,
                "more than {} input patches, so the rest were removed",
                crate::MAX_INPUT_PATCHES
            ),
            IssueKind::NestingTooDeep => {
                write!(f, "nested deeper than {MAX_GROUP_DEPTH} levels")
            }
            IssueKind::DuplicateCueNumber { number, first } if refused => {
                write!(f, "its number “{number}” is already used by {}", first.0)
            }
            IssueKind::DuplicateCueNumber { number, first } => write!(
                f,
                "its number “{number}” was already used by {}, so it was removed; give it a new number",
                first.0
            ),
            IssueKind::DuplicateListNumber { number, first } => write!(
                f,
                "its number “{number}” was already used by cue list {}, so it was removed; give it a new number",
                first.0
            ),
            IssueKind::TargetMissing { .. } => {
                write!(f, "its target no longer exists; choose a new one")
            }
            IssueKind::TargetWrongKind { .. } => {
                write!(
                    f,
                    "its target is a kind of cue it cannot act on; choose another"
                )
            }
            IssueKind::TargetSelf => write!(f, "it targets itself; choose another target"),
            IssueKind::TriggerCycle => write!(
                f,
                "it would start itself again through a chain of cues; remove one Start or Go To cue from the chain"
            ),
            IssueKind::PatchMissing { .. } => {
                write!(f, "its audio patch no longer exists; choose another")
            }
            IssueKind::NetworkPatchMissing { .. } => {
                write!(
                    f,
                    "its network destination no longer exists; choose another"
                )
            }
            IssueKind::StageMissing { .. } => {
                write!(f, "its stage no longer exists; choose another")
            }
            IssueKind::InvalidTime { field } => {
                let (what, plural) = subject(field, of_cue);
                if refused {
                    write!(f, "{what} {} outside the allowed range", be(plural, false))
                } else {
                    write!(
                        f,
                        "{what} {} outside the allowed range, so {} {} set to the nearest allowed time",
                        be(plural, true),
                        it(plural),
                        be(plural, true)
                    )
                }
            }
            IssueKind::InvalidLevel { field } => {
                let (what, plural) = subject(field, of_cue);
                let (level, nearest) = if plural {
                    ("valid", "levels")
                } else {
                    ("a valid level", "level")
                };
                if refused {
                    write!(f, "{what} {} not {level}", be(plural, false))
                } else {
                    write!(
                        f,
                        "{what} {} not {level}, so {} {} set to the nearest allowed {nearest}",
                        be(plural, true),
                        it(plural),
                        be(plural, true)
                    )
                }
            }
            IssueKind::InvalidValue { field } => {
                let (what, plural) = subject(field, of_cue);
                if refused {
                    write!(f, "{what} {} not valid", be(plural, false))
                } else {
                    write!(
                        f,
                        "{what} {} not valid, so {} {} corrected",
                        be(plural, true),
                        it(plural),
                        be(plural, true)
                    )
                }
            }
            IssueKind::StartCueOff { open, missing } => {
                let which = if *open { "open cue" } else { "close cue" };
                if *missing {
                    write!(
                        f,
                        "the {which} named a cue that is not in the workspace, so the {which} was turned off and cleared; choose another in Workspace Settings"
                    )
                } else {
                    write!(
                        f,
                        "the {which} was ticked without a cue, so it was turned off"
                    )
                }
            }
            IssueKind::AuditionOutputMissing { row } => {
                let (kind, output) = match row {
                    AuditionRow::Audio { .. } => ("audio", "an audio patch"),
                    AuditionRow::Video { .. } => ("video", "a stage"),
                    AuditionRow::Midi { .. } => ("MIDI", "a MIDI patch"),
                    AuditionRow::Timecode { .. } => ("timecode", "an audio patch"),
                    AuditionRow::Network { .. } => ("network", "a network destination"),
                    AuditionRow::PatchCues { .. } => ("patch cues", "a patch"),
                };
                write!(
                    f,
                    "the audition output for {kind} named {output} that is not in the workspace, so auditions send no {kind}; choose another in Workspace Settings"
                )
            }
            IssueKind::InvalidEndTime if refused => {
                write!(f, "its end time is not after its start time")
            }
            IssueKind::InvalidEndTime => write!(
                f,
                "its end time was not after its start time, so it now plays to the end of the file"
            ),
            IssueKind::EndTimeTooShort { .. } if refused => write!(
                f,
                "its end time is less than {} ms after its start time",
                MIN_SLICE_SECONDS * 1000.0
            ),
            IssueKind::EndTimeTooShort { end } => write!(
                f,
                "its end time was less than {} ms after its start time, so it was moved to {end} s",
                MIN_SLICE_SECONDS * 1000.0
            ),
            IssueKind::SliceOutsideTrim { time } => {
                write!(
                    f,
                    "the slice marker at {time} s was outside the trim points, so it was removed"
                )
            }
            IssueKind::DuplicateSlice { time } => {
                write!(f, "a second slice marker at {time} s was removed")
            }
            IssueKind::SliceMoved { from, to } => write!(
                f,
                "the slice marker at {from} s made a slice shorter than {} ms, so it was moved to {to} s",
                MIN_SLICE_SECONDS * 1000.0
            ),
            IssueKind::SliceTooShort { time } => write!(
                f,
                "the slice marker at {time} s made a slice shorter than {} ms, so it was removed",
                MIN_SLICE_SECONDS * 1000.0
            ),
            IssueKind::SlicesUnsorted => write!(
                f,
                "its slice markers were out of order, so they were sorted"
            ),
            IssueKind::TooManySlices { count } => write!(
                f,
                "{count} slice markers beyond the limit of {MAX_SLICE_MARKERS} were removed"
            ),
            IssueKind::IndexOutOfRange { field, count } => {
                let plural = *count != 1;
                if refused {
                    write!(
                        f,
                        "{} {} to outputs or channels that do not exist",
                        counted(field, *count),
                        if plural { "point" } else { "points" }
                    )
                } else {
                    write!(
                        f,
                        "{} pointed to outputs or channels that do not exist, so {} {} removed",
                        counted(field, *count),
                        it(plural),
                        be(plural, true)
                    )
                }
            }
            IssueKind::UnpatchedOutputs { count } => {
                write!(
                    f,
                    "{count} of its outputs go beyond its patch's outputs and are silent; add outputs to the patch or remove them"
                )
            }
            IssueKind::DuplicateEntries { field, count } => {
                let plural = *count != 1;
                if refused {
                    write!(
                        f,
                        "{} {} repeated",
                        counted(field, *count),
                        be(plural, false)
                    )
                } else {
                    write!(
                        f,
                        "{} {} repeated, so the repeats were removed",
                        counted(field, *count),
                        be(plural, true)
                    )
                }
            }
            IssueKind::InvalidHotkey { field } => {
                let (what, _) = subject(field, of_cue);
                if refused {
                    write!(f, "{what} is not a valid key name")
                } else {
                    write!(f, "{what} is not a valid key name, so it never works")
                }
            }
            IssueKind::PatchChannelCount { patch } => write!(
                f,
                "patch {}: it must have 1 to {MAX_CUE_OUTPUTS} outputs, so the count was corrected",
                patch.0
            ),
            IssueKind::HotkeyUsedByWorkspace { action } if !of_cue => write!(
                f,
                "a cue list's hotkey is also the workspace's {} key, which wins, so the hotkey does not start the list",
                action_words(action)
            ),
            IssueKind::HotkeyUsedByWorkspace { action } => write!(
                f,
                "its hotkey is also the workspace's {} key, which wins, so the hotkey does not start this cue",
                action_words(action)
            ),
            IssueKind::PlayheadKeysRemoved => write!(
                f,
                "this show had its own Next Cue or Previous Cue key; the key map no longer has \
                 them (the Up and Down arrows and Select Next / Previous move the playhead with \
                 the selection), so the key was removed"
            ),
            IssueKind::OutputDelaysRemoved => write!(
                f,
                "this show delayed some patch outputs; patches no longer have output delays, so \
                 the delays were removed and those outputs play undelayed: align speakers in a \
                 processor or the audio interface"
            ),
            IssueKind::GlobalMasterRemoved => write!(
                f,
                "this show had a global master level; workspaces no longer have one, so it was \
                 removed and the show plays at its cue and patch levels: set the patch main \
                 levels in the patch editor if you need the old overall level"
            ),
            IssueKind::LevelsBelowMinimum => write!(
                f,
                "some levels in this show were at or below the workspace's minimum volume limit, \
                 so they are now silent: lower the limit and set them again if you need them"
            ),
            IssueKind::CartOpenedAsList { .. } => write!(
                f,
                "a cart held a Group cue or more than {MAX_CART_CUES} cues, which a cart cannot, \
                 so it was opened as a cue list with all its cues"
            ),
            IssueKind::ShowModeUnreadable => write!(
                f,
                "the workspace's Show Mode setting is damaged, so it opened in Edit Mode"
            ),
            IssueKind::GroupFadeNowRelative => write!(
                f,
                "this Fade targets a group: fades aimed at groups now move each child relative \
                 to its own level, as in QLab 5, instead of setting it; check that it still does \
                 what the show needs"
            ),
            IssueKind::OscRightsNeedView { row: Some(row) } => write!(
                f,
                "OSC passcode row {row}: Edit and Control need View; they were cleared"
            ),
            IssueKind::OscRightsNeedView { row: None } => write!(
                f,
                "OSC No Passcode rights: Edit and Control need View; they were cleared"
            ),
            IssueKind::OscPasscodeDropped { row, reason } => {
                write!(f, "OSC passcode row {row} removed: {reason}")
            }
            IssueKind::OscControlDropped {
                action,
                address,
                reason,
            } => write!(
                f,
                "the custom OSC address {address:?} of {} was removed: {reason}",
                action.words()
            ),
            IssueKind::OscPasscodeNotDigits { row } => write!(
                f,
                "OSC passcode row {row} is not made of digits only; replace it"
            ),
            IssueKind::InvalidName { field } => {
                let (what, plural) = subject(field, of_cue);
                let has = if plural { "have" } else { "has" };
                write!(
                    f,
                    "{what} {} too long or {has} a control character other than a new line",
                    be(plural, false)
                )?;
                if refused {
                    Ok(())
                } else {
                    write!(
                        f,
                        "; {} {} kept, so retype {} when you next edit {}",
                        it(plural),
                        be(plural, true),
                        if plural { "them" } else { "it" },
                        if plural { "them" } else { "it" }
                    )
                }
            }
            IssueKind::TooLarge { field, limit } => {
                let (what, plural) = subject(field, of_cue);
                let unit = if *field == "args" { "entries" } else { "bytes" };
                write!(f, "{what} {} longer than {limit} {unit}", be(plural, false))?;
                if refused {
                    Ok(())
                } else {
                    let them = if plural { "them" } else { "it" };
                    write!(
                        f,
                        "; {} {} kept, so shorten {them} when you next edit {them}",
                        it(plural),
                        be(plural, true)
                    )
                }
            }
            IssueKind::SecondTriggerNeedsPlaylist if !of_cue => write!(
                f,
                "a cue list's second trigger plays the next or previous child, which only a \
                 Playlist group has, so it does nothing there"
            ),
            IssueKind::SecondTriggerNeedsPlaylist => write!(
                f,
                "its second trigger plays the next or previous child, which only a Playlist group \
                 has, so it does nothing here"
            ),
            IssueKind::Effect { patch, issue } => {
                if let Some(patch) = patch {
                    write!(f, "patch {}: ", patch.0)?;
                }
                issue.describe(f, refused)
            }
            IssueKind::InvalidPatchValue { patch, field } => {
                let (words, plural) = field_words(field);
                if refused {
                    write!(
                        f,
                        "patch {}: its {words} {} not valid",
                        patch.0,
                        be(plural, false)
                    )
                } else {
                    write!(
                        f,
                        "patch {}: its {words} {} not valid, so {} {} corrected",
                        patch.0,
                        be(plural, true),
                        it(plural),
                        be(plural, true)
                    )
                }
            }
        }
    }
}

/// Reports every issue without changing the workspace. Same rules as [`repair`].
pub fn validate(workspace: &Workspace) -> Vec<ValidationIssue> {
    repair(&mut workspace.clone())
}

/// Reports every issue and repairs what can be repaired: clears duplicate cue numbers (later
/// cue in list order and depth-first group order loses), clamps out-of-range numbers, tidies
/// slices and drops references to channels that do not exist. Error-severity issues are
/// reported but not repaired.
pub fn repair(workspace: &mut Workspace) -> Vec<ValidationIssue> {
    let mut checker = Checker::default();
    for id in duplicates(workspace.cue_lists.iter().map(|l| l.id)) {
        checker.error(None, IssueKind::DuplicateCueListId { id });
    }
    for id in duplicates(workspace.patches.iter().map(|p| p.id)) {
        checker.error(None, IssueKind::DuplicatePatchId { id });
    }
    for id in duplicates(workspace.network_patches.iter().map(|p| p.id)) {
        checker.error(None, IssueKind::DuplicateNetworkPatchId { id });
    }
    if workspace.midi_patches.len() > crate::MAX_MIDI_PATCHES {
        workspace.midi_patches.truncate(crate::MAX_MIDI_PATCHES);
        checker.warn(None, IssueKind::TooManyMidiPatches);
    }
    for id in duplicates(workspace.midi_patches.iter().map(|p| p.id)) {
        checker.error(None, IssueKind::DuplicateMidiPatchId { id });
    }
    if workspace.input_patches.len() > crate::MAX_INPUT_PATCHES {
        workspace.input_patches.truncate(crate::MAX_INPUT_PATCHES);
        checker.warn(None, IssueKind::TooManyInputPatches);
    }
    for id in duplicates(workspace.input_patches.iter().map(|p| p.id)) {
        checker.error(None, IssueKind::DuplicateInputPatchId { id });
    }
    checker.list_numbers(&mut workspace.cue_lists);
    checker.routes(&mut workspace.routes);
    checker.stages(&mut workspace.stages, &workspace.routes);
    checker.warp_budget(&mut workspace.stages);
    checker.names(workspace);
    checker.settings(&mut workspace.settings);
    for patch in &mut workspace.patches {
        checker.patch(patch);
    }
    checker.templates(&mut workspace.settings.cue_templates);
    for list in &mut workspace.cue_lists {
        for field in list.timecode.repair() {
            checker.warn(None, IssueKind::InvalidValue { field });
        }
        checker.cues(&mut list.cues, 1);
        checker.cart(list);
        checker.list_settings(list);
    }
    checker.fades_within_limits(&mut workspace.cue_lists);
    checker.references(workspace);
    checker.open_close_cues(workspace);
    for row in crate::audition::silence_missing(workspace) {
        checker.warn(None, IssueKind::AuditionOutputMissing { row });
    }
    if checker.below_minimum {
        checker.warn(None, IssueKind::LevelsBelowMinimum);
    }
    checker.issues
}

/// Issues `cues` would raise on their own if placed at `depth` (a top-level cue is depth 1):
/// ranges, slices, hotkeys, nesting, and duplicate ids or numbers among themselves. Does not
/// look at the rest of the workspace, nor at references. Commands use it so an edit never
/// introduces something [`repair`] would have to fix. The caller bounds the nesting first
/// (this recurses).
pub(crate) fn subtree_issues(
    workspace: &Workspace,
    cues: &[Cue],
    depth: usize,
) -> Vec<ValidationIssue> {
    let mut checker = Checker {
        limits: workspace.settings.limits(),
        ..Checker::default()
    };
    for patch in &workspace.patches {
        checker.patch_outputs.insert(patch.id, patch.outputs.len());
    }
    let mut repaired = cues.to_vec();
    checker.cues(&mut repaired, depth);
    // Some repairs are silent (levels below silence, empty gangs, empty numbers). Whatever
    // repair would change counts, so a command's result always saves and loads back unchanged.
    let reported = (checker.issues.iter()).any(|i| !i.kind.is_kept_state());
    if !reported && repaired != cues {
        checker.warn(
            cues.first().map(|cue| cue.id),
            IssueKind::InvalidValue { field: "cue" },
        );
    }
    checker.issues
}

/// Whether [`repair`] would leave `workspace` as it is and find no error in it. What another
/// computer sends is asked this: no engine's own workspace, loaded or edited, fails it.
pub fn is_sound(workspace: &Workspace) -> bool {
    let mut repaired = workspace.clone();
    no_error(&repair(&mut repaired)) && repaired == *workspace
}

/// [`is_sound`] of one cue with what is in it, placed in `workspace` at `depth` (a top-level cue
/// is depth 1), without looking at the other cues.
pub fn cue_is_sound(workspace: &Workspace, cue: &Cue, depth: usize) -> bool {
    let mut checker = Checker {
        limits: workspace.settings.limits(),
        ..Checker::default()
    };
    for patch in &workspace.patches {
        checker.patch_outputs.insert(patch.id, patch.outputs.len());
    }
    let mut repaired = [cue.clone()];
    checker.cues(&mut repaired, depth);
    no_error(&checker.issues) && repaired[0] == *cue
}

fn no_error(issues: &[ValidationIssue]) -> bool {
    issues.iter().all(|i| i.severity != Severity::Error)
}

/// Issues `settings` would raise on load, including silent repairs (a command's result must
/// save and load back unchanged).
pub(crate) fn settings_problems(settings: &WorkspaceSettings) -> Vec<ValidationIssue> {
    let mut repaired = settings.clone();
    let mut checker = Checker::default();
    checker.settings(&mut repaired);
    if repaired != *settings {
        checker.warn(None, IssueKind::InvalidValue { field: "settings" });
    }
    checker.issues
}

/// As [`settings_problems`], for one output patch.
pub(crate) fn patch_problems(patch: &OutputPatch, limits: LevelLimits) -> Vec<ValidationIssue> {
    let mut repaired = patch.clone();
    let mut checker = Checker {
        limits,
        ..Checker::default()
    };
    checker.patch(&mut repaired);
    let reported = checker.issues.iter().any(|i| !i.kind.is_kept_state());
    if !reported && repaired != *patch {
        checker.warn(
            None,
            IssueKind::InvalidPatchValue {
                patch: patch.id,
                field: "patch",
            },
        );
    }
    checker.issues
}

fn duplicates<T: Copy + Eq + Hash>(ids: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    ids.filter(|id| !seen.insert(*id)).collect()
}

/// Clamps `value` into `lo..=hi` (NaN becomes `lo`). Returns whether it changed.
fn clamp(value: &mut f64, lo: f64, hi: f64) -> bool {
    let fixed = if value.is_nan() {
        lo
    } else {
        value.clamp(lo, hi)
    };
    let changed = fixed != *value;
    *value = fixed;
    changed
}

/// Removes later items whose key was already seen; returns how many were removed.
fn dedupe<T, K: Eq + Hash>(items: &mut Vec<T>, key: impl Fn(&T) -> K) -> usize {
    let mut seen = HashSet::new();
    retain_counted(items, |item| seen.insert(key(item)))
}

/// Removes items failing `keep`; returns how many were removed.
fn retain_counted<T>(items: &mut Vec<T>, keep: impl FnMut(&T) -> bool) -> usize {
    let before = items.len();
    items.retain(keep);
    before - items.len()
}

#[derive(Default)]
struct Checker {
    issues: Vec<ValidationIssue>,
    cue_ids: HashSet<CueId>,
    numbers: HashMap<String, CueId>,
    /// Output count of each patch, after repair.
    patch_outputs: HashMap<PatchId, usize>,
    /// The workspace's volume limits, once `settings` has checked them.
    limits: LevelLimits,
    /// A level between silence and the minimum was made silent: one warning for the whole file.
    below_minimum: bool,
}

impl Checker {
    fn warn(&mut self, cue_id: Option<CueId>, kind: IssueKind) {
        self.issues.push(ValidationIssue {
            severity: Severity::Warning,
            cue_id,
            kind,
        });
    }

    fn error(&mut self, cue_id: Option<CueId>, kind: IssueKind) {
        self.issues.push(ValidationIssue {
            severity: Severity::Error,
            cue_id,
            kind,
        });
    }

    fn time_in(
        &mut self,
        cue_id: Option<CueId>,
        field: &'static str,
        value: &mut f64,
        lo: f64,
        hi: f64,
    ) {
        if clamp(value, lo, hi) {
            self.warn(cue_id, IssueKind::InvalidTime { field });
        }
    }

    fn time(&mut self, cue_id: Option<CueId>, field: &'static str, value: &mut f64) {
        self.time_in(cue_id, field, value, 0.0, MAX_TIME);
    }

    fn level(&mut self, cue_id: Option<CueId>, field: &'static str, value: &mut f64) {
        if value.is_nan() || *value > MAX_DB {
            clamp(value, SILENCE_DB, MAX_DB);
            self.warn(cue_id, IssueKind::InvalidLevel { field });
        } else if *value < SILENCE_DB {
            // Anything below silence is silence; normalise without a warning.
            *value = SILENCE_DB;
        }
        if *value > self.limits.max_db {
            *value = self.limits.max_db;
            self.warn(cue_id, IssueKind::InvalidLevel { field });
        }
        self.silence_below_minimum(value);
    }

    /// Every level at or below the minimum is silence, so the file is told once and no later edit
    /// of something else silences it (one rule everywhere: `LevelLimits::apply`).
    fn silence_below_minimum(&mut self, value: &mut f64) {
        if *value > SILENCE_DB && *value <= self.limits.min_db {
            *value = SILENCE_DB;
            self.below_minimum = true;
        }
    }

    /// A Fade aimed at anything but a Group or a list holds levels, which obey the limits like any
    /// other (aimed at one of those, `fade_levels` kept them as changes in dB). Runs once every cue is in
    /// shape, since a Fade's target may come later in the file.
    fn fades_within_limits(&mut self, lists: &mut [CueList]) {
        let groups = relative_targets(lists, &[]);
        let limits = self.limits;
        let no_floor = LevelLimits {
            max_db: limits.max_db,
            min_db: SILENCE_DB,
        };
        for list in lists.iter_mut() {
            walk_mut(&mut list.cues, &mut |cue| {
                let CueKind::Fade { target, .. } = &cue.kind else {
                    return;
                };
                // Its levels for a patch always are levels.
                let fades = fade_holds_levels(*target, &groups);
                let id = cue.id;
                if cue.kind.clamp_levels(no_floor, fades) {
                    self.warn(Some(id), IssueKind::InvalidLevel { field: "levels" });
                }
                if cue.kind.clamp_levels(limits, fades) {
                    self.below_minimum = true;
                }
            });
        }
    }

    fn too_large(&mut self, cue_id: Option<CueId>, field: &'static str, len: usize, limit: usize) {
        if len > limit {
            self.warn(cue_id, IssueKind::TooLarge { field, limit });
        }
    }

    fn count(&mut self, cue_id: Option<CueId>, field: &'static str, count: usize) {
        if count > 0 {
            self.warn(cue_id, IssueKind::IndexOutOfRange { field, count });
        }
    }

    fn duplicates(&mut self, cue_id: Option<CueId>, field: &'static str, count: usize) {
        if count > 0 {
            self.warn(cue_id, IssueKind::DuplicateEntries { field, count });
        }
    }

    fn hotkey(&mut self, cue_id: Option<CueId>, field: &'static str, hotkey: Option<&Hotkey>) {
        if let Some(hotkey) = hotkey {
            let key = &hotkey.key;
            if key.is_empty()
                || key
                    .chars()
                    .any(|c| c.is_uppercase() || c.is_whitespace() || c.is_control())
            {
                self.warn(cue_id, IssueKind::InvalidHotkey { field });
            }
        }
    }

    /// A wall-clock trigger whose time is out of range (an hour past 23, a minute or second past
    /// 59) or that has no day to fire on is switched off, its time put in range and its days
    /// set to every day: it never fires on a time or day the file did not mean.
    fn wall_clock(&mut self, cue_id: Option<CueId>, trigger: &mut crate::cue::WallClockTrigger) {
        if trigger.second_of_day().is_some() && !trigger.days.is_empty() {
            return;
        }
        trigger.enabled = false;
        trigger.hours = trigger.hours.min(23);
        trigger.minutes = trigger.minutes.min(59);
        trigger.seconds = trigger.seconds.min(59);
        if trigger.days.is_empty() {
            trigger.days = crate::cue::Weekdays::EVERY_DAY;
        }
        self.warn(
            cue_id,
            IssueKind::InvalidValue {
                field: "triggers.wall_clock",
            },
        );
    }

    /// The OSC passcode table: rights need View; rows that are empty, too long, repeated
    /// or past the table's size are removed (the first of a repeat stays). A passcode that is
    /// not digits is kept and pointed out: dropping it would silently lock a console out of a
    /// show migrated from a file whose passcode was any text.
    fn osc_access(&mut self, access: &mut OscAccess) {
        if !access.no_passcode.is_consistent() {
            access.no_passcode = access.no_passcode.consistent();
            self.warn(None, IssueKind::OscRightsNeedView { row: None });
        }
        let mut seen: HashSet<String> = HashSet::new();
        let rows = std::mem::take(&mut access.passcodes);
        for (row, mut entry) in rows.into_iter().enumerate() {
            let reason = if entry.passcode.is_empty() {
                Some("it is empty")
            } else if entry.passcode.len() > MAX_OSC_PASSCODE_BYTES {
                Some("it is too long")
            } else if seen.contains(&entry.passcode) {
                Some("it repeats an earlier row")
            } else if access.passcodes.len() >= MAX_OSC_PASSCODES {
                Some("the table is full")
            } else {
                None
            };
            if let Some(reason) = reason {
                self.warn(None, IssueKind::OscPasscodeDropped { row, reason });
                continue;
            }
            if !entry.rights.is_consistent() {
                entry.rights = entry.rights.consistent();
                self.warn(None, IssueKind::OscRightsNeedView { row: Some(row) });
            }
            if !is_valid_new_passcode(&entry.passcode) {
                self.warn(None, IssueKind::OscPasscodeNotDigits { row });
            }
            seen.insert(entry.passcode.clone());
            access.passcodes.push(entry);
        }
    }

    /// Cue templates (CUE-10): one that names no cue type, is of another one or holds children
    /// is dropped; a number or hotkey is cleared; the rest is repaired as a cue is.
    fn templates(&mut self, templates: &mut std::collections::BTreeMap<String, Cue>) {
        let keys: Vec<String> = templates.keys().cloned().collect();
        for key in keys {
            let Some(cue) = templates.get_mut(&key) else {
                continue;
            };
            let id = Some(cue.id);
            if cue.number.take().is_some() {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "template.number",
                    },
                );
            }
            if cue.triggers.hotkey.take().is_some()
                || std::mem::take(&mut cue.triggers.hotkey_enabled)
            {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "template.hotkey",
                    },
                );
            }
            if let CueKind::Audio { media, .. } | CueKind::Video { media, .. } = &mut cue.kind
                && media
                    .as_ref()
                    .is_some_and(|m| !crate::command::templates::file_allowed(m.as_str()))
            {
                *media = None;
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "template.media",
                    },
                );
            }
            if crate::command::templates::template_problem(&key, cue).is_some() {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "settings.cue_templates",
                    },
                );
                templates.remove(&key);
                continue;
            }
            // A template's id is not a cue id (a cue made from one takes a new id), so it is
            // checked against no other id: one equal to a cue's or another template's is no
            // clash that could stop the show from saving.
            let cue_ids = std::mem::take(&mut self.cue_ids);
            let numbers = std::mem::take(&mut self.numbers);
            self.cues(std::slice::from_mut(cue), 1);
            self.cue_ids = cue_ids;
            self.numbers = numbers;
        }
    }

    /// Custom OSC addresses: one that breaks the edit rules, or repeats an earlier action's, is
    /// removed (the first action keeps it), so a hand-edited file never makes an address run two
    /// actions or shadow a dictionary address.
    fn osc_controls(&mut self, controls: &mut crate::OscControls) {
        let mut kept = crate::OscControls::default();
        for action in crate::OscControlAction::ALL {
            let Some(address) = controls.slot_mut(action).take() else {
                continue;
            };
            match crate::check_osc_control(&kept, action, &address) {
                Ok(()) => *kept.slot_mut(action) = Some(address),
                Err(reason) => {
                    let shown = address.chars().take(crate::MAX_OSC_CONTROL_ADDRESS_BYTES);
                    let kind = IssueKind::OscControlDropped {
                        action,
                        address: shown.collect(),
                        reason,
                    };
                    self.warn(None, kind);
                }
            }
        }
        *controls = kept;
    }

    fn settings(&mut self, s: &mut WorkspaceSettings) {
        self.time_in(
            None,
            "settings.min_go_interval",
            &mut s.min_go_interval,
            0.0,
            10.0,
        );
        self.time_in(
            None,
            "settings.panic_duration",
            &mut s.panic_duration,
            0.0,
            MAX_PANIC_DURATION,
        );
        if s.osc_port == 0 {
            s.osc_port = crate::DEFAULT_OSC_PORT;
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "settings.osc_port",
                },
            );
        }
        // One UDP port cannot take both OSC and plain text: a file that names the OSC port (or 0)
        // gets the default plain-text port back, or the next one when the OSC port is that.
        if s.osc_text_port == 0 || s.osc_text_port == s.osc_port {
            s.osc_text_port = if s.osc_port == crate::DEFAULT_OSC_TEXT_PORT {
                crate::DEFAULT_OSC_TEXT_PORT + 1
            } else {
                crate::DEFAULT_OSC_TEXT_PORT
            };
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "settings.osc_text_port",
                },
            );
        }
        for (field, value, (lo, hi)) in [
            (
                "settings.output_max_db",
                &mut s.output_max_db,
                OUTPUT_MAX_DB_RANGE,
            ),
            (
                "settings.output_min_db",
                &mut s.output_min_db,
                OUTPUT_MIN_DB_RANGE,
            ),
        ] {
            if clamp(value, lo, hi) {
                self.warn(None, IssueKind::InvalidValue { field });
            }
        }
        self.limits = s.limits();
        self.osc_access(&mut s.osc_access);
        for (name, key) in s.hotkeys.slots() {
            self.hotkey(None, hotkey_field(name), key.as_ref());
        }
        // A name that is not a lower-case cue type name, a repeat, and anything past the limit go.
        let before = s.toolbox_order.len();
        let mut seen = HashSet::new();
        s.toolbox_order.retain(|name| {
            !name.is_empty()
                && name.len() <= MAX_TOOLBOX_NAME
                && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && seen.insert(name.clone())
        });
        s.toolbox_order.truncate(MAX_TOOLBOX_ROWS);
        if s.toolbox_order.len() != before {
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "settings.toolbox_order",
                },
            );
        }
        self.osc_controls(&mut s.osc_controls);
        if !crate::midi::repair_controls(&mut s.midi_controls).is_empty() {
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "settings.midi_controls",
                },
            );
        }
        if !(s.auto_number_increment > 0.0 && s.auto_number_increment <= MAX_AUTO_NUMBER) {
            s.auto_number_increment = if s.auto_number_increment > 0.0 {
                MAX_AUTO_NUMBER
            } else {
                1.0
            };
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "settings.auto_number_increment",
                },
            );
        }
    }

    fn routes(&mut self, routes: &mut Vec<OutputRoute>) {
        if routes.len() > MAX_ROUTES {
            routes.truncate(MAX_ROUTES);
            self.warn(None, IssueKind::TooManyRoutes);
        }
        for id in duplicates(routes.iter().map(|r| r.id)) {
            self.error(None, IssueKind::DuplicateRouteId { id });
        }
        for route in routes.iter_mut() {
            let (size, rotation) = route.repair();
            if size {
                self.warn(None, IssueKind::RouteSize { route: route.id });
            }
            if rotation {
                self.warn(None, IssueKind::RouteRotation { route: route.id });
            }
            if route.warp == WarpKind::Unknown {
                route.warp = WarpKind::Perspective;
                self.warn(None, IssueKind::RouteWarp { route: route.id });
            }
        }
        // A route saved without a guide colour gets one, in list order, so it never follows
        // its place later. A repair, not a warning.
        crate::video::fill_guide_colours(routes);
    }

    /// After [`Self::routes`]: regions are checked against the routes left.
    fn stages(&mut self, stages: &mut Vec<Stage>, routes: &[OutputRoute]) {
        if stages.len() > MAX_STAGES {
            stages.truncate(MAX_STAGES);
            self.warn(None, IssueKind::TooManyStages);
        }
        for id in duplicates(stages.iter().map(|s| s.id)) {
            self.error(None, IssueKind::DuplicateStageId { id });
        }
        for id in duplicates(stages.iter().flat_map(|s| s.regions.iter().map(|r| r.id))) {
            self.error(None, IssueKind::DuplicateRegionId { id });
        }
        for stage in stages {
            if stage.clamp_size() {
                self.warn(None, IssueKind::StageSize { stage: stage.id });
            }
            if stage.clamp_layer() {
                self.warn(None, IssueKind::StageLayer { stage: stage.id });
            }
            if stage.blend_gamma.repair() {
                self.warn(None, IssueKind::StageBlendGamma { stage: stage.id });
            }
            if stage
                .mask
                .as_ref()
                .is_some_and(|m| crate::video_blend::mask_problem(m).is_some())
            {
                stage.mask = None;
                self.warn(None, IssueKind::StageMask { stage: stage.id });
            }
            if stage.regions.len() > MAX_REGIONS {
                stage.regions.truncate(MAX_REGIONS);
                self.warn(None, IssueKind::TooManyRegions { stage: stage.id });
            }
            let size = (stage.width, stage.height);
            for region in &mut stage.regions {
                if region.move_inside(size) {
                    self.warn(
                        None,
                        IssueKind::RegionBounds {
                            stage: stage.id,
                            region: region.id,
                        },
                    );
                }
                let (w, h) = (region.width, region.height);
                if region.blend.clamp_to(w, h) {
                    self.warn(None, IssueKind::RegionBlend { region: region.id });
                }
                let damaged = region.warp.as_ref().is_some_and(|w| w.problem().is_some());
                let identity = region.warp.as_ref().is_some_and(Warp::is_identity);
                if damaged || identity {
                    region.warp = None;
                }
                if damaged {
                    self.warn(
                        None,
                        IssueKind::RegionWarp {
                            stage: stage.id,
                            region: region.id,
                        },
                    );
                }
                if let Some(route) = region.route
                    && !routes.iter().any(|r| r.id == route)
                {
                    region.route = None;
                    self.warn(
                        None,
                        IssueKind::RegionRouteMissing {
                            region: region.id,
                            route,
                        },
                    );
                }
            }
        }
    }

    /// After [`Self::stages`]: warps past the workspace's [`MAX_WARP_POINTS`] or
    /// [`MAX_WARPED_REGIONS`] are dropped, the last regions' first, each with a warning.
    fn warp_budget(&mut self, stages: &mut [Stage]) {
        let mut left = MAX_WARP_POINTS;
        let mut warped = 0usize;
        for stage in stages {
            for region in &mut stage.regions {
                let Some(n) = region.warp.as_ref().map(Warp::point_count) else {
                    continue;
                };
                if n <= left && warped < MAX_WARPED_REGIONS {
                    left -= n;
                    warped += 1;
                    continue;
                }
                region.warp = None;
                self.warn(
                    None,
                    IssueKind::RegionWarp {
                        stage: stage.id,
                        region: region.id,
                    },
                );
            }
        }
    }

    fn patch(&mut self, patch: &mut OutputPatch) {
        let id = patch.id;
        let max = MAX_CUE_OUTPUTS as usize;
        if patch.outputs.is_empty() || patch.outputs.len() > max {
            patch.outputs.truncate(max);
            if patch.outputs.is_empty() {
                patch.outputs.push(PatchOutput {
                    name: String::new(),
                    level_db: 0.0,
                    mute: false,
                    polarity_inverted: false,
                    chain: Default::default(),
                });
            }
            self.warn(None, IssueKind::PatchChannelCount { patch: id });
        }
        let mut bad = Vec::new();
        let master = patch.master_db;
        if master.is_nan() || master > MAX_DB {
            bad.push("master_db");
        }
        clamp(&mut patch.master_db, SILENCE_DB, MAX_DB);
        if patch.master_db > self.limits.max_db {
            patch.master_db = self.limits.max_db;
            bad.push("master_db");
        }
        self.silence_below_minimum(&mut patch.master_db);
        for output in &mut patch.outputs {
            if output.level_db.is_nan() || output.level_db > MAX_DB {
                bad.push("outputs.level_db");
            }
            clamp(&mut output.level_db, SILENCE_DB, MAX_DB);
            if output.level_db > self.limits.max_db {
                output.level_db = self.limits.max_db;
                bad.push("outputs.level_db");
            }
            self.silence_below_minimum(&mut output.level_db);
        }
        self.patch_routing(patch, &mut bad);
        // After the outputs and device outputs are in shape: a pair needs its neighbour.
        let count = patch.outputs.len();
        let outputs = patch.outputs.iter_mut().map(|o| &mut o.chain);
        if repair_pairs(outputs.enumerate(), count) {
            bad.push("outputs.channels");
        }
        let devices = patch.device_outputs.iter_mut();
        if repair_pairs(
            devices.map(|d| (d.device_output as usize, &mut d.chain)),
            MAX_DEVICE_OUTPUTS as usize,
        ) {
            bad.push("device_outputs.channels");
        }
        let outputs = patch.outputs.iter_mut().map(|o| &mut o.chain);
        let devices = patch.device_outputs.iter_mut().map(|d| &mut d.chain);
        for chain in outputs.chain(devices) {
            let of = (EffectsOf::Output, Medium::Sound);
            self.effects(None, Some(id), of, &mut chain.effects);
        }
        for field in bad {
            self.warn(None, IssueKind::InvalidPatchValue { patch: id, field });
        }
        self.patch_outputs.entry(id).or_insert(patch.outputs.len());
    }

    /// A patch's crosspoints and device-output levels: entries naming a cue output or device
    /// output no patch can have, and repeats of a pair (the first is kept), are removed; levels
    /// are put within range. Sorted, which changes nothing they mean. A device output the
    /// machine's device lacks is kept: the engine warns about it when the show plays.
    fn patch_routing(&mut self, patch: &mut OutputPatch, bad: &mut Vec<&'static str>) {
        let in_range = |output: u32, device_output: u32| {
            output < MAX_CUE_OUTPUTS && device_output < MAX_DEVICE_OUTPUTS
        };
        let crosspoints = &mut patch.crosspoints;
        let mut dropped = retain_counted(crosspoints, |c| in_range(c.output, c.device_output));
        crosspoints.sort_by_key(PatchCrosspoint::key);
        dropped += dedupe(crosspoints, PatchCrosspoint::key);
        if dropped > 0 {
            bad.push("crosspoints");
        }
        for crosspoint in crosspoints.iter_mut() {
            if self.patch_level(&mut crosspoint.db) {
                bad.push("crosspoints.db");
            }
        }
        let outputs = &mut patch.device_outputs;
        let mut dropped = retain_counted(outputs, |d| in_range(0, d.device_output));
        outputs.sort_by_key(|d| d.device_output);
        dropped += dedupe(outputs, |d| d.device_output);
        if dropped > 0 {
            bad.push("device_outputs");
        }
        for output in outputs.iter_mut() {
            if self.patch_level(&mut output.level_db) {
                bad.push("device_outputs.level_db");
            }
        }
    }

    /// Puts one patch level within range and the workspace's limits; true when that changed
    /// what it means (not a number, or above a maximum).
    fn patch_level(&mut self, db: &mut f64) -> bool {
        let mut bad = db.is_nan() || *db > MAX_DB;
        clamp(db, SILENCE_DB, MAX_DB);
        if *db > self.limits.max_db {
            *db = self.limits.max_db;
            bad = true;
        }
        self.silence_below_minimum(db);
        bad
    }

    /// A cue list's number: an empty one is none, and a repeat loses it (the later list), as a cue's does.
    fn list_numbers(&mut self, lists: &mut [CueList]) {
        let mut seen: HashMap<String, CueListId> = HashMap::new();
        for list in lists {
            let Some(number) = list.number.take() else {
                continue;
            };
            if number.is_empty() {
                continue;
            }
            if let Some(&first) = seen.get(&number) {
                self.warn(None, IssueKind::DuplicateListNumber { number, first });
            } else {
                seen.insert(number.clone(), list.id);
                list.number = Some(number);
            }
        }
    }

    /// A list's own settings, judged and repaired as a cue's are, on a cue that stands in for
    /// it; what is found is said of the list.
    fn list_settings(&mut self, list: &mut CueList) {
        if list.settings.is_default() {
            return;
        }
        let mut own = Checker {
            limits: self.limits,
            ..Checker::default()
        };
        let mut cue = [list.settings.as_cue(list.id)];
        own.cues(&mut cue, 1);
        let [cue] = cue;
        *list.settings = crate::ListSettings::from_cue(cue);
        for issue in own.issues {
            let kind = match issue.kind {
                IssueKind::InvalidHotkey { field } => IssueKind::InvalidHotkey {
                    field: list_field(field),
                },
                IssueKind::InvalidValue { field } => IssueKind::InvalidValue {
                    field: list_field(field),
                },
                IssueKind::InvalidTime { field } => IssueKind::InvalidTime {
                    field: list_field(field),
                },
                IssueKind::InvalidLevel { field } => IssueKind::InvalidLevel {
                    field: list_field(field),
                },
                IssueKind::TooLarge { field, limit } => IssueKind::TooLarge {
                    field: list_field(field),
                    limit,
                },
                other => other,
            };
            self.warn(None, kind);
        }
    }

    /// A cart's grid and its cues' tiles (CL-04), or a list's cues with no tile. Sizes out of
    /// range are clamped; a cart too small for its cues grows, rows first; a cue with no tile, a
    /// tile off the grid or another cue's moves to the first free tile; a cue that continues
    /// stops. A cart that holds a Group cue or more cues than [`MAX_CART_CUES`] opens as a cue
    /// list, so nothing is lost.
    fn cart(&mut self, list: &mut CueList) {
        let Some(mut grid) = list.cart else {
            for cue in &mut list.cues {
                if cue.cart_position.take().is_some() {
                    self.warn(
                        Some(cue.id),
                        IssueKind::InvalidValue {
                            field: "cart_position",
                        },
                    );
                }
            }
            return;
        };
        if list.cues.len() > MAX_CART_CUES || !list.cues.iter().all(allowed_in_cart) {
            list.cart = None;
            for cue in &mut list.cues {
                cue.cart_position = None;
            }
            self.warn(None, IssueKind::CartOpenedAsList { list: list.id });
            return;
        }
        let size = |n: u16| n.clamp(MIN_CART_SIZE, MAX_CART_SIZE);
        let (rows, columns) = (size(grid.rows), size(grid.columns));
        grid = CartGrid { rows, columns };
        while grid.tile_count() < list.cues.len() {
            if grid.rows < MAX_CART_SIZE {
                grid.rows += 1;
            } else {
                grid.columns += 1;
            }
        }
        if grid.rows != list.cart.map_or(0, |g| g.rows) {
            self.warn(None, IssueKind::InvalidValue { field: "cart.rows" });
        }
        if grid.columns != list.cart.map_or(0, |g| g.columns) {
            self.warn(
                None,
                IssueKind::InvalidValue {
                    field: "cart.columns",
                },
            );
        }
        list.cart = Some(grid);
        let mut taken: Vec<CartPosition> = Vec::with_capacity(list.cues.len());
        let mut homeless = Vec::new();
        for (index, cue) in list.cues.iter_mut().enumerate() {
            if cue.continue_mode != ContinueMode::DoNotContinue {
                cue.continue_mode = ContinueMode::DoNotContinue;
                self.warn(
                    Some(cue.id),
                    IssueKind::InvalidValue {
                        field: "continue_mode",
                    },
                );
            }
            match cue.cart_position {
                Some(tile) if grid.holds(tile) && !taken.contains(&tile) => taken.push(tile),
                _ => homeless.push(index),
            }
        }
        for index in homeless {
            let Some(cue) = list.cues.get_mut(index) else {
                continue;
            };
            // The grid has a tile for every cue, so one is always free.
            cue.cart_position = grid.first_free(&taken);
            if let Some(tile) = cue.cart_position {
                taken.push(tile);
            }
            self.warn(
                Some(cue.id),
                IssueKind::InvalidValue {
                    field: "cart_position",
                },
            );
        }
    }

    fn cues(&mut self, cues: &mut [Cue], depth: usize) {
        for cue in cues {
            let id = Some(cue.id);
            if !self.cue_ids.insert(cue.id) {
                self.error(id, IssueKind::DuplicateCueId);
            }
            if depth == MAX_GROUP_DEPTH + 1 {
                self.error(id, IssueKind::NestingTooDeep);
            }
            if let Some(number) = cue.number.take() {
                if let Some(&first) = self.numbers.get(&number) {
                    self.warn(id, IssueKind::DuplicateCueNumber { number, first });
                } else if !number.is_empty() {
                    self.numbers.insert(number.clone(), cue.id);
                    cue.number = Some(number);
                }
            }
            // Only a cue on a cart's tile has one (`Checker::cart`); a group's child never does.
            if depth > 1 && cue.cart_position.take().is_some() {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "cart_position",
                    },
                );
            }
            self.too_large(id, "name", cue.name.len(), MAX_CUE_NAME_BYTES);
            self.too_large(id, "notes", cue.notes.len(), MAX_CUE_NOTES_BYTES);
            // Styled parts beyond their limits or outside the notes: dropped or put within them.
            if crate::video_text::repair_runs(&cue.notes, &mut cue.notes_runs) {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "notes_runs",
                    },
                );
            }
            self.hotkey(id, "triggers.hotkey", cue.triggers.hotkey.as_ref());
            self.wall_clock(id, &mut cue.triggers.wall_clock);
            if cue.triggers.timecode.repair() {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "triggers.timecode",
                    },
                );
            }
            if !crate::midi::repair_trigger(&mut cue.triggers.midi).is_empty() {
                self.warn(
                    id,
                    IssueKind::InvalidValue {
                        field: "triggers.midi",
                    },
                );
            }
            self.time(id, "pre_wait", &mut cue.pre_wait);
            self.time(id, "post_wait", &mut cue.post_wait);
            self.time(
                id,
                "fade_and_stop_others.duration",
                &mut cue.fade_and_stop_others.duration,
            );
            self.time(id, "duck_others.duration", &mut cue.duck_others.duration);
            // A change in dB, not a level: the volume limits do not apply to it (the engine keeps
            // what it plays within them).
            if clamp(&mut cue.duck_others.db, SILENCE_DB, MAX_DB) {
                self.warn(
                    id,
                    IssueKind::InvalidLevel {
                        field: "duck_others.db",
                    },
                );
            }
            self.kind_values(id, &mut cue.kind);
            if let CueKind::Group { children, .. } = &mut cue.kind {
                self.cues(children, depth + 1);
            }
        }
    }

    fn effects(
        &mut self,
        id: Option<CueId>,
        patch: Option<PatchId>,
        (of, medium): (EffectsOf, Medium),
        effects: &mut Effects,
    ) {
        for issue in effects.repair(of, medium) {
            self.warn(id, IssueKind::Effect { patch, issue });
        }
    }

    fn kind_values(&mut self, id: Option<CueId>, kind: &mut CueKind) {
        let of = match kind {
            CueKind::Fade { .. } => EffectsOf::Fade,
            _ => EffectsOf::Cue,
        };
        if let Some(effects) = kind.effects_mut() {
            self.effects(id, None, (of, Medium::Sound), effects);
        }
        if let Some(effects) = kind.picture_effects_mut() {
            self.effects(id, None, (of, Medium::Picture), effects);
        }
        if let CueKind::Video { picture, .. } | CueKind::Text { picture, .. } = kind
            && picture.blend_mode == BlendMode::Invalid
        {
            picture.blend_mode = BlendMode::Normal;
            self.warn(
                id,
                IssueKind::InvalidValue {
                    field: "blend_mode",
                },
            );
        }
        match kind {
            CueKind::Audio {
                patch,
                start_time,
                end_time,
                fade_in,
                fade_out,
                fade_shape,
                slices,
                last_slice_play_count,
                levels,
                rate,
                ..
            } => {
                self.rate(id, "rate", rate);
                // A shape with a value it may not hold: none, so the fades follow their curves.
                if fade_shape.as_ref().is_some_and(|s| !s.is_valid()) {
                    *fade_shape = None;
                    self.warn(
                        id,
                        IssueKind::InvalidValue {
                            field: "fade_shape",
                        },
                    );
                }
                self.media_timing(
                    id,
                    start_time,
                    end_time,
                    [fade_in, fade_out],
                    slices,
                    last_slice_play_count,
                );
                let outputs = self
                    .patch_outputs
                    .get(patch)
                    .copied()
                    .unwrap_or(MAX_CUE_OUTPUTS as usize);
                self.cue_levels(id, levels, outputs);
            }
            CueKind::Fade {
                duration,
                curve,
                levels,
                geometry,
                path,
                target_type,
                patch_levels,
                rate,
                ..
            } => {
                self.rate(id, "rate.to", &mut rate.to);
                self.target_type(id, target_type);
                self.patch_fade_levels(id, patch_levels);
                self.time(id, "duration", duration);
                // Too many points: cut; values and settings within range (too few is a problem
                // of the cue, `path_too_short`, not a repair).
                for field in path.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
                // A shape with a value it may not hold: the default shapes.
                if curve.repair() {
                    self.warn(id, IssueKind::InvalidValue { field: "curve" });
                }
                self.fade_levels(id, levels);
                // Beyond its range: at its end (not finite: its default), with a warning each.
                for field in geometry.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            // Negative: that long before the end of the target (QLab 5, manual pp. 680-681).
            CueKind::Load { load_to_time, .. } => {
                self.time_in(id, "load_to_time", load_to_time, -MAX_TIME, MAX_TIME);
            }
            CueKind::Wait { duration } => self.time(id, "duration", duration),
            // Channels and the first channel within range, with a warning each; its levels as
            // an Audio cue's.
            CueKind::Mic {
                channels,
                first_channel,
                patch,
                duration,
                levels,
                ..
            } => {
                self.time(id, "duration", duration);
                if !(1..=crate::MAX_MIC_CHANNELS).contains(channels) {
                    *channels = (*channels).clamp(1, crate::MAX_MIC_CHANNELS);
                    self.warn(id, IssueKind::InvalidValue { field: "channels" });
                }
                if !(1..=crate::MAX_INPUT_CHANNEL).contains(first_channel) {
                    *first_channel = (*first_channel).clamp(1, crate::MAX_INPUT_CHANNEL);
                    self.warn(
                        id,
                        IssueKind::InvalidValue {
                            field: "first_channel",
                        },
                    );
                }
                let outputs = (*patch)
                    .and_then(|p| self.patch_outputs.get(&p).copied())
                    .unwrap_or(MAX_CUE_OUTPUTS as usize);
                self.cue_levels(id, levels, outputs);
            }
            CueKind::Video {
                duration,
                geometry,
                timing,
                sound,
                ..
            } => {
                if let Some(d) = duration {
                    self.time(id, "duration", d);
                }
                // Its sound's levels, as an Audio cue's.
                let outputs = (sound.patch)
                    .and_then(|p| self.patch_outputs.get(&p).copied())
                    .unwrap_or(MAX_CUE_OUTPUTS as usize);
                self.cue_levels(id, &mut sound.levels, outputs);
                self.rate(id, "rate", &mut timing.rate);
                // The same trims, slices and fades as an Audio cue's, checked the same way.
                self.media_timing(
                    id,
                    &mut timing.start_time,
                    &mut timing.end_time,
                    [&mut timing.fade_in, &mut timing.fade_out],
                    &mut timing.slices,
                    &mut timing.last_slice_play_count,
                );
                // Beyond its range: at its end (not finite: its default), with a warning each.
                for field in geometry.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            // Frames within the rate's day and the end not before the start, with a warning
            // each.
            CueKind::Timecode {
                rate,
                start_frame,
                end_frame,
                ..
            } => {
                for field in crate::timecode::repair_frames(*rate, start_frame, end_frame) {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            // The text and style within their limits, with a warning each; the geometry as a
            // Video cue's.
            CueKind::Text {
                geometry, style, ..
            } => {
                for field in geometry.repair().into_iter().chain(style.repair()) {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            CueKind::Network {
                address,
                args,
                send,
                ..
            } => {
                // Its duration, rate, fade values and curve within range, with a warning each.
                self.time(id, "duration", &mut send.duration);
                for field in send.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
                self.too_large(id, "address", address.len(), MAX_NETWORK_ADDRESS_BYTES);
                self.too_large(id, "args", args.len(), MAX_NETWORK_ARGS);
                let longest = args
                    .iter()
                    .map(|a| match a {
                        OscArg::String { value } => value.len(),
                        _ => 0,
                    })
                    .max()
                    .unwrap_or(0);
                self.too_large(id, "args.value", longest, MAX_NETWORK_STRING_BYTES);
                for arg in args {
                    if arg.is_damaged() {
                        *arg = OscArg::Float { value: 0.0 };
                        self.warn(
                            id,
                            IssueKind::InvalidValue {
                                field: "args.value",
                            },
                        );
                    }
                }
            }
            // Every value within range, with a warning each; a SysEx text that does not parse
            // is kept (the cue shows broken), one over its stored length is cut.
            CueKind::Midi { message, .. } => {
                for field in message.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            CueKind::Reset { target_type, .. } => self.target_type(id, target_type),
            CueKind::Group { crossfade, .. } => {
                for field in crossfade.repair() {
                    self.warn(id, IssueKind::InvalidValue { field });
                }
            }
            CueKind::Start { .. }
            | CueKind::Stop { .. }
            | CueKind::Pause { .. }
            | CueKind::Devamp { .. }
            | CueKind::GoTo { .. }
            | CueKind::Arm { .. }
            | CueKind::Disarm { .. }
            | CueKind::Target { .. }
            | CueKind::Memo => {}
        }
    }

    /// A playback rate beyond its range: at its end.
    fn rate(&mut self, id: Option<CueId>, field: &'static str, rate: &mut f64) {
        if crate::playback_rate::repair_rate(rate) {
            self.warn(id, IssueKind::InvalidValue { field });
        }
    }

    /// An Audio or Video cue's trims, fades and slices (file format §5): times in range, the out
    /// point after the in point by at least [`MIN_SLICE_SECONDS`], slices inside the trims.
    fn media_timing(
        &mut self,
        id: Option<CueId>,
        start_time: &mut f64,
        end_time: &mut Option<f64>,
        [fade_in, fade_out]: [&mut FadeSpec; 2],
        slices: &mut Vec<SliceMarker>,
        last_slice_play_count: &mut PlayCount,
    ) {
        self.time(id, "start_time", start_time);
        if let Some(mut end) = *end_time {
            if end.is_finite() && end > MAX_TIME {
                end = MAX_TIME;
                self.warn(id, IssueKind::InvalidTime { field: "end_time" });
            }
            *end_time = (end.is_finite() && end > *start_time).then_some(end);
            if end_time.is_none() {
                self.warn(id, IssueKind::InvalidEndTime);
            } else if slice_too_short(end - *start_time) {
                // Kept as close as allowed: a trim shorter than QLab's floor becomes the
                // floor, rather than the whole file (beyond the longest time: cleared).
                let floor = *start_time + MIN_SLICE_SECONDS;
                *end_time = (floor <= MAX_TIME).then_some(floor);
                match *end_time {
                    Some(end) => self.warn(id, IssueKind::EndTimeTooShort { end }),
                    None => self.warn(id, IssueKind::InvalidEndTime),
                }
            }
        }
        self.time(id, "fade_in.duration", &mut fade_in.duration);
        self.time(id, "fade_out.duration", &mut fade_out.duration);
        self.slices(id, slices, last_slice_play_count, *start_time, *end_time);
    }

    fn slices(
        &mut self,
        id: Option<CueId>,
        slices: &mut Vec<SliceMarker>,
        last_play_count: &mut PlayCount,
        start: f64,
        end: Option<f64>,
    ) {
        for slice in slices.iter_mut() {
            self.time(id, "slices.time", &mut slice.time);
        }
        let mut outside = Vec::new();
        slices.retain(|s| {
            let inside = s.time > start && end.is_none_or(|end| s.time < end);
            if !inside {
                outside.push(s.time);
            }
            inside
        });
        for time in outside {
            self.warn(id, IssueKind::SliceOutsideTrim { time });
        }
        if !slices.is_sorted_by(|a, b| a.time <= b.time) {
            // Stable, so the first of equal markers keeps its play count.
            slices.sort_by(|a, b| a.time.total_cmp(&b.time));
            self.warn(id, IssueKind::SlicesUnsorted);
        }
        let mut duplicates = Vec::new();
        slices.dedup_by(|later, earlier| {
            let duplicate = later.time == earlier.time;
            if duplicate {
                duplicates.push(later.time);
            }
            duplicate
        });
        for time in duplicates {
            self.warn(id, IssueKind::DuplicateSlice { time });
        }
        // Every slice at least `MIN_SLICE_SECONDS`, changing the cue as little as possible. A
        // slice too short is lengthened to exactly that by moving the marker that ends it (later;
        // for the last slice, the last marker earlier), keeping its play count, so a stutter or
        // a vamp stays one; only where the slice after (before) it leaves no room are the two
        // merged, and the merged slice plays as the longer of the two did (the later one on a
        // tie), so a short loop is never spread over a long neighbour. Without an end time the
        // last slice cannot be checked (the file's length is not in the model).
        let mut moved = Vec::new();
        let mut short = Vec::new();
        let mut marks: Vec<SliceMarker> = std::mem::take(slices);
        let mut kept: Vec<SliceMarker> = Vec::with_capacity(marks.len());
        let mut prev = start;
        let mut i = 0;
        while let Some(&s) = marks.get(i) {
            i += 1;
            if !slice_too_short(s.time - prev) {
                prev = s.time;
                kept.push(s);
                continue;
            }
            let next = marks.get(i).map(|n| n.time).or(end);
            let longer = prev + MIN_SLICE_SECONDS;
            if longer <= MAX_TIME && next.is_none_or(|n| !slice_too_short(n - longer)) {
                moved.push((s.time, longer));
                prev = longer;
                kept.push(SliceMarker { time: longer, ..s });
                continue;
            }
            // No room: merge with the next slice (`next` is known here).
            let next_len = next.map_or(f64::INFINITY, |n| n - s.time);
            short.push(s.time);
            let take_short = s.time - prev > next_len;
            match marks.get_mut(i) {
                Some(n) if take_short => n.play_count = s.play_count,
                Some(_) => {}
                None if take_short => *last_play_count = s.play_count,
                None => {}
            }
        }
        if let Some(end) = end {
            while let Some(&last) = kept.last()
                && slice_too_short(end - last.time)
            {
                let before = kept.len().checked_sub(2).and_then(|k| kept.get(k));
                let prev = before.map_or(start, |b| b.time);
                let earlier = end - MIN_SLICE_SECONDS;
                if !slice_too_short(earlier - prev) {
                    moved.push((last.time, earlier));
                    if let Some(l) = kept.last_mut() {
                        l.time = earlier;
                    }
                    break;
                }
                short.push(last.time);
                if last.time - prev > end - last.time {
                    *last_play_count = last.play_count;
                }
                kept.pop();
            }
        }
        // Last, so the markers that go are the ones a player would reach last.
        let excess = kept.len().saturating_sub(MAX_SLICE_MARKERS);
        kept.truncate(MAX_SLICE_MARKERS);
        *slices = kept;
        if excess > 0 {
            self.warn(id, IssueKind::TooManySlices { count: excess });
        }
        for (from, to) in moved {
            self.warn(id, IssueKind::SliceMoved { from, to });
        }
        for time in short {
            self.warn(id, IssueKind::SliceTooShort { time });
        }
    }

    fn cue_levels(&mut self, id: Option<CueId>, levels: &mut CueLevels, patch_outputs: usize) {
        let max = MAX_CUE_OUTPUTS as usize;
        self.level(id, "levels.master_db", &mut levels.master_db);
        let extra = levels.outputs.len().saturating_sub(max);
        levels.outputs.truncate(max);
        self.count(id, "levels.outputs", extra);
        // Outputs the patch lacks are kept (silent at runtime), so shrinking a patch by mistake
        // and restoring it later loses no routing.
        let unpatched = levels.outputs.len().saturating_sub(patch_outputs);
        if unpatched > 0 {
            self.warn(id, IssueKind::UnpatchedOutputs { count: unpatched });
        }
        for output in &mut levels.outputs {
            self.level(id, "levels.outputs.db", &mut output.db);
        }
        let dropped = retain_counted(&mut levels.crosspoints, |c| {
            c.input < MAX_CHANNELS && c.output < MAX_CUE_OUTPUTS
        });
        self.count(id, "levels.crosspoints", dropped);
        let duplicates = dedupe(&mut levels.crosspoints, |c| (c.input, c.output));
        self.duplicates(id, "levels.crosspoints", duplicates);
        for crosspoint in &mut levels.crosspoints {
            self.level(id, "levels.crosspoints.db", &mut crosspoint.db);
        }
        self.gangs(id, &mut levels.gangs);
        // Input levels and trims are levels like the rest: within the same range and limits.
        let extra = levels.input_db.len().saturating_sub(MAX_CHANNELS as usize);
        levels.input_db.truncate(MAX_CHANNELS as usize);
        self.count(id, "levels.input_db", extra);
        for db in &mut levels.input_db {
            self.level(id, "levels.input_db.db", db);
        }
        self.level(id, "levels.trim_db", &mut levels.trim_db);
        let extra = levels.output_trim_db.len().saturating_sub(max);
        levels.output_trim_db.truncate(max);
        self.count(id, "levels.output_trim_db", extra);
        for db in &mut levels.output_trim_db {
            self.level(id, "levels.output_trim_db.db", db);
        }
    }

    /// A cue's or a Fade's gangs: cue outputs a cue can have, each in at most one gang, no gang
    /// empty.
    fn gangs(&mut self, id: Option<CueId>, gangs: &mut Vec<Vec<u32>>) {
        let (mut dropped, mut seen, mut duplicates) = (0, HashSet::new(), 0);
        for gang in gangs.iter_mut() {
            dropped += retain_counted(gang, |&i| i < MAX_CUE_OUTPUTS);
            // An output belongs to at most one gang; the first wins.
            duplicates += retain_counted(gang, |&i| seen.insert(i));
        }
        gangs.retain(|gang| !gang.is_empty());
        self.count(id, "levels.gangs", dropped);
        self.duplicates(id, "levels.gangs", duplicates);
    }

    /// A target type the file names that openLab has not (an audio map's, or garbage): a cue.
    fn target_type(&mut self, id: Option<CueId>, target_type: &mut TargetType) {
        if *target_type == TargetType::Invalid {
            *target_type = TargetType::Cue;
            self.warn(
                id,
                IssueKind::InvalidValue {
                    field: "target_type",
                },
            );
        }
    }

    /// A patch-aimed Fade's levels: each a level, the outputs and crosspoints within what a patch
    /// can have, each pair at most once and sorted as a patch's own crosspoints are.
    fn patch_fade_levels(&mut self, id: Option<CueId>, levels: &mut PatchFadeLevels) {
        let limits = std::mem::replace(
            &mut self.limits,
            LevelLimits {
                max_db: MAX_DB,
                min_db: SILENCE_DB,
            },
        );
        if let Some(db) = &mut levels.master_db {
            self.level(id, "patch_levels.master_db", db);
        }
        let outputs = MAX_CUE_OUTPUTS as usize;
        let extra = levels.output_db.len().saturating_sub(outputs);
        levels.output_db.truncate(outputs);
        self.count(id, "patch_levels.output_db", extra);
        for db in levels.output_db.iter_mut().flatten() {
            self.level(id, "patch_levels.output_db", db);
        }
        let devices = MAX_DEVICE_OUTPUTS as usize;
        let extra = levels.device_output_db.len().saturating_sub(devices);
        levels.device_output_db.truncate(devices);
        self.count(id, "patch_levels.device_output_db", extra);
        for db in levels.device_output_db.iter_mut().flatten() {
            self.level(id, "patch_levels.device_output_db", db);
        }
        let dropped = retain_counted(&mut levels.crosspoints, |c| {
            c.output < MAX_CUE_OUTPUTS && c.device_output < MAX_DEVICE_OUTPUTS
        });
        self.count(id, "patch_levels.crosspoints", dropped);
        let duplicates = dedupe(&mut levels.crosspoints, PatchCrosspoint::key);
        self.duplicates(id, "patch_levels.crosspoints", duplicates);
        if !levels.crosspoints.is_sorted_by_key(PatchCrosspoint::key) {
            levels.crosspoints.sort_by_key(PatchCrosspoint::key);
        }
        for crosspoint in &mut levels.crosspoints {
            self.level(id, "patch_levels.crosspoints.db", &mut crosspoint.db);
        }
        self.limits = limits;
    }

    fn fade_levels(&mut self, id: Option<CueId>, levels: &mut FadeLevels) {
        // A Fade aimed at a Group holds changes in dB, not levels, and which it is is known once
        // every cue is in shape: `fades_within_limits` applies the limits to the others.
        let limits = std::mem::replace(
            &mut self.limits,
            LevelLimits {
                max_db: MAX_DB,
                min_db: SILENCE_DB,
            },
        );
        if let Some(db) = &mut levels.master_db {
            self.level(id, "levels.master_db", db);
        }
        let max = MAX_CUE_OUTPUTS as usize;
        let extra = levels.output_db.len().saturating_sub(max);
        levels.output_db.truncate(max);
        self.count(id, "levels.output_db", extra);
        for db in levels.output_db.iter_mut().flatten() {
            self.level(id, "levels.output_db", db);
        }
        let dropped = retain_counted(&mut levels.crosspoints, |c| {
            c.input < MAX_CHANNELS && c.output < MAX_CUE_OUTPUTS
        });
        self.count(id, "levels.crosspoints", dropped);
        let duplicates = dedupe(&mut levels.crosspoints, |c| (c.input, c.output));
        self.duplicates(id, "levels.crosspoints", duplicates);
        for crosspoint in &mut levels.crosspoints {
            self.level(id, "levels.crosspoints.db", &mut crosspoint.db);
        }
        self.gangs(id, &mut levels.gangs);
        // An input level is never above 0 dB, as the box's own limit.
        let extra = levels.input_db.len().saturating_sub(MAX_CHANNELS as usize);
        levels.input_db.truncate(MAX_CHANNELS as usize);
        self.count(id, "levels.input_db", extra);
        for db in levels.input_db.iter_mut().flatten() {
            self.level(id, "levels.input_db.db", db);
            if *db > 0.0 {
                *db = 0.0;
                self.warn(
                    id,
                    IssueKind::InvalidLevel {
                        field: "levels.input_db.db",
                    },
                );
            }
        }
        self.limits = limits;
    }

    /// Warns about each odd name or host kind; one warning per field kind, not per item, so a
    /// hostile file cannot flood the list. Nothing is changed.
    fn names(&mut self, workspace: &Workspace) {
        fn bad<'a>(mut names: impl Iterator<Item = &'a str>) -> bool {
            names.any(|n| name_problem(n).is_some())
        }
        let fields = [
            ("name", bad(std::iter::once(workspace.name.as_str()))),
            (
                "cue_lists.name",
                bad(workspace
                    .cue_lists
                    .iter()
                    .flat_map(|l| std::iter::once(l.name.as_str()).chain(l.number.as_deref()))),
            ),
            (
                "patches.name",
                bad(workspace.patches.iter().map(|p| p.name.as_str())),
            ),
            (
                "patches.outputs.name",
                bad(workspace
                    .patches
                    .iter()
                    .flat_map(|p| p.outputs.iter().map(|o| o.name.as_str()))),
            ),
            (
                "network_patches.name",
                bad(workspace.network_patches.iter().map(|p| p.name.as_str())),
            ),
            (
                "midi_patches.name",
                bad(workspace.midi_patches.iter().map(|p| p.name.as_str())),
            ),
            (
                "midi_patches.device",
                workspace.midi_patches.iter().any(|p| {
                    p.device
                        .as_deref()
                        .and_then(crate::midi_device_problem)
                        .is_some()
                }),
            ),
            (
                "input_patches.name",
                bad(workspace.input_patches.iter().map(|p| p.name.as_str())),
            ),
            (
                "input_patches.device",
                workspace
                    .input_patches
                    .iter()
                    .any(|p| crate::input_device_problem(&p.device).is_some()),
            ),
            (
                "stages.name",
                bad(workspace.stages.iter().map(|s| s.name.as_str())),
            ),
            (
                "routes.name",
                bad(workspace.routes.iter().map(|r| r.name.as_str())),
            ),
            (
                "network_patches.host",
                workspace
                    .network_patches
                    .iter()
                    .any(|p| host_problem(&p.host).is_some()),
            ),
            (
                "network_patches.interface",
                workspace
                    .network_patches
                    .iter()
                    .any(|p| p.interface.as_deref().and_then(interface_problem).is_some()),
            ),
        ];
        for (field, odd) in fields {
            if odd {
                self.warn(None, IssueKind::InvalidName { field });
            }
        }
    }

    /// The open and close cue of the settings must be cues of the workspace: one that is not is
    /// cleared and turned off (a missing cue cannot be run, and the app has nothing to show for
    /// it), and a row ticked without a cue is turned off.
    fn open_close_cues(&mut self, workspace: &mut Workspace) {
        let mut ids: HashSet<CueId> = HashSet::new();
        for list in &workspace.cue_lists {
            visit(&list.cues, &mut |cue| {
                ids.insert(cue.id);
            });
        }
        let s = &mut workspace.settings;
        for (cue, on, open) in [
            (&mut s.open_cue, &mut s.open_cue_on, true),
            (&mut s.close_cue, &mut s.close_cue_on, false),
        ] {
            if cue.is_some_and(|id| !ids.contains(&id)) {
                (*cue, *on) = (None, false);
                self.warn(
                    None,
                    IssueKind::StartCueOff {
                        open,
                        missing: true,
                    },
                );
            } else if *on && cue.is_none() {
                *on = false;
                self.warn(
                    None,
                    IssueKind::StartCueOff {
                        open,
                        missing: false,
                    },
                );
            }
        }
    }

    fn references(&mut self, workspace: &Workspace) {
        let mut by_id: HashMap<CueId, &Cue> = HashMap::new();
        for list in &workspace.cue_lists {
            visit(&list.cues, &mut |cue| {
                by_id.entry(cue.id).or_insert(cue);
            });
        }
        let named = |id| Target::named(id, |id| by_id.get(&id).copied(), &workspace.cue_lists);
        let cycles = TriggerGraph::new(workspace);
        let patches: HashSet<PatchId> = workspace.patches.iter().map(|p| p.id).collect();
        let network_patches: HashSet<NetworkPatchId> =
            workspace.network_patches.iter().map(|p| p.id).collect();
        let stages: HashSet<StageId> = workspace.stages.iter().map(|s| s.id).collect();

        for list in &workspace.cue_lists {
            if list.settings.second_trigger.playlist_only() {
                self.warn(None, IssueKind::SecondTriggerNeedsPlaylist);
            }
            if let Some(action) = (list.settings.triggers.hotkey.as_ref())
                .and_then(|key| workspace.settings.hotkeys.action_of(key))
            {
                self.warn(None, IssueKind::HotkeyUsedByWorkspace { action });
            }
            visit(&list.cues, &mut |cue| {
                let id = Some(cue.id);
                if let Some(patch) = cue.kind.target_patch()
                    && !patches.contains(&patch)
                {
                    self.warn(id, IssueKind::PatchMissing { patch });
                }
                if let Some(target) = cue.kind.target() {
                    match named(target) {
                        _ if target == cue.id => self.warn(id, IssueKind::TargetSelf),
                        None => self.warn(id, IssueKind::TargetMissing { target }),
                        Some(t) if !can_target(&cue.kind, t) => {
                            self.warn(id, IssueKind::TargetWrongKind { target });
                        }
                        Some(_) => {}
                    }
                }
                if let CueKind::Target {
                    target,
                    new_target: Some(new),
                } = &cue.kind
                {
                    match named(*new) {
                        None => self.warn(id, IssueKind::TargetMissing { target: *new }),
                        Some(n) => {
                            if let Some(t) = target.and_then(|t| by_id.get(&t).copied())
                                && can_target(&cue.kind, Target::Cue(t))
                                && retarget_problem(t, n) == Some(Retarget::WrongKind)
                            {
                                self.warn(id, IssueKind::TargetWrongKind { target: *new });
                            }
                        }
                    }
                }
                if cue.second_trigger.effective(&cue.kind) != cue.second_trigger {
                    self.warn(id, IssueKind::SecondTriggerNeedsPlaylist);
                }
                if let Some(action) = (cue.triggers.hotkey.as_ref())
                    .and_then(|key| workspace.settings.hotkeys.action_of(key))
                {
                    self.warn(id, IssueKind::HotkeyUsedByWorkspace { action });
                }
                if let Some(target) = starts(&cue.kind)
                    && target != cue.id
                    && cycles.component(cue.id).is_some()
                    && cycles.component(cue.id) == cycles.component(target)
                {
                    self.warn(id, IssueKind::TriggerCycle);
                }
                match &cue.kind {
                    CueKind::Audio { patch, .. } | CueKind::Timecode { patch, .. }
                        if !patches.contains(patch) =>
                    {
                        self.warn(id, IssueKind::PatchMissing { patch: *patch });
                    }
                    CueKind::Text { stage, .. } => {
                        if let Some(stage) = stage.filter(|s| !stages.contains(s)) {
                            self.warn(id, IssueKind::StageMissing { stage });
                        }
                    }
                    CueKind::Mic {
                        patch: Some(patch), ..
                    } if !patches.contains(patch) => {
                        self.warn(id, IssueKind::PatchMissing { patch: *patch });
                    }
                    CueKind::Video { stage, sound, .. } => {
                        if let Some(stage) = stage.filter(|s| !stages.contains(s)) {
                            self.warn(id, IssueKind::StageMissing { stage });
                        }
                        if let Some(patch) = sound.patch.filter(|p| !patches.contains(p)) {
                            self.warn(id, IssueKind::PatchMissing { patch });
                        }
                    }
                    CueKind::Network { destination, .. }
                        if !network_patches.contains(destination) =>
                    {
                        self.warn(
                            id,
                            IssueKind::NetworkPatchMissing {
                                patch: *destination,
                            },
                        );
                    }
                    _ => {}
                }
            });
        }
    }
}

/// The cue this cue starts when it runs, if it starts one.
fn starts(kind: &CueKind) -> Option<CueId> {
    match kind {
        CueKind::Start { target } => *target,
        _ => None,
    }
}

/// What starts what: Start cues start their target (one aimed at a cue list starts whatever stands
/// by there, which no file says, so it counts for nothing), and a group may start any of
/// its children (whatever the mode, to stay on the safe side). A triggering cue is in a cycle
/// exactly when it shares a strongly connected component with its target.
struct TriggerGraph {
    component: HashMap<CueId, usize>,
}

impl TriggerGraph {
    fn new(workspace: &Workspace) -> Self {
        let mut cues: Vec<&Cue> = Vec::new();
        let mut node: HashMap<CueId, usize> = HashMap::new();
        for list in &workspace.cue_lists {
            visit(&list.cues, &mut |cue| {
                if let Entry::Vacant(entry) = node.entry(cue.id) {
                    entry.insert(cues.len());
                    cues.push(cue);
                }
            });
        }
        let successors: Vec<Vec<usize>> = cues
            .iter()
            .map(|cue| {
                let children = cue.children().iter().map(|c| c.id);
                children
                    .chain(starts(&cue.kind))
                    .filter_map(|id| node.get(&id).copied())
                    .collect()
            })
            .collect();
        let components = strongly_connected(&successors).unwrap_or_default();
        let component = node
            .into_iter()
            .filter_map(|(id, n)| Some((id, *components.get(n)?)))
            .collect();
        Self { component }
    }

    fn component(&self, id: CueId) -> Option<usize> {
        self.component.get(&id).copied()
    }
}

/// Tarjan's algorithm, iterative so a long chain cannot overflow the stack. O(nodes + edges).
/// Returns each node's component number; `None` only if `successors` names a node that does not
/// exist, which the graph built above never does.
fn strongly_connected(successors: &[Vec<usize>]) -> Option<Vec<usize>> {
    let n = successors.len();
    let mut index: Vec<Option<usize>> = vec![None; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut component = vec![0; n];
    let mut stack = Vec::new();
    // (node, next edge to follow); edge 0 means the node is being entered.
    let mut work: Vec<(usize, usize)> = Vec::new();
    let (mut next_index, mut next_component) = (0, 0);
    for root in 0..n {
        if index.get(root)?.is_some() {
            continue;
        }
        work.push((root, 0));
        while let Some((v, edge)) = work.pop() {
            if edge == 0 {
                *index.get_mut(v)? = Some(next_index);
                *low.get_mut(v)? = next_index;
                next_index += 1;
                stack.push(v);
                *on_stack.get_mut(v)? = true;
            }
            if let Some(&w) = successors.get(v)?.get(edge) {
                work.push((v, edge + 1));
                match *index.get(w)? {
                    None => work.push((w, 0)),
                    Some(w_index) if *on_stack.get(w)? => {
                        let v_low = low.get_mut(v)?;
                        *v_low = (*v_low).min(w_index);
                    }
                    Some(_) => {}
                }
                continue;
            }
            let v_low = *low.get(v)?;
            if Some(v_low) == *index.get(v)? {
                loop {
                    let w = stack.pop()?;
                    *on_stack.get_mut(w)? = false;
                    *component.get_mut(w)? = next_component;
                    if w == v {
                        break;
                    }
                }
                next_component += 1;
            }
            if let Some(&(parent, _)) = work.last() {
                let parent_low = low.get_mut(parent)?;
                *parent_low = (*parent_low).min(v_low);
            }
        }
    }
    Some(component)
}

/// Whether `source` may not be aimed at `new`: at itself, or at what it cannot act on.
pub fn target_refused(source: &Cue, new: Target<'_>) -> bool {
    new.id() == source.id || !can_target(&source.kind, new)
}

/// Fades act on audio levels (a Group fades its children); Devamp needs slices (an Audio or
/// Video cue's) or a playlist (which it lets finish its current child); a Target cue needs a
/// cue that acts on a cue, other than a Fade. Other control cues accept any target, and so a cue
/// list or cart, which a Fade fades as a Group (QLab 5 manual pp. 93-94, 134, 682, 686).
pub(crate) fn can_target(source: &CueKind, target: Target<'_>) -> bool {
    let target = match target {
        Target::Cue(cue) => &cue.kind,
        Target::List(_) => {
            return source.has_target()
                && !matches!(source, CueKind::Devamp { .. } | CueKind::Target { .. });
        }
    };
    match source {
        CueKind::Fade { .. } => matches!(
            target,
            CueKind::Audio { .. }
                | CueKind::Mic { .. }
                | CueKind::Video { .. }
                | CueKind::Text { .. }
                | CueKind::Group { .. }
        ),
        CueKind::Devamp { .. } => matches!(
            target,
            CueKind::Audio { .. }
                | CueKind::Video { .. }
                | CueKind::Group {
                    mode: GroupMode::Playlist { .. },
                    ..
                }
        ),
        // A Target cue retargets a cue that acts on a cue; a Fade's link to its target cannot
        // be swapped while it runs (QLab 5 manual p. 686).
        // A Reset aimed at a patch acts on no cue.
        CueKind::Target { .. } => {
            target.has_target()
                && !matches!(target, CueKind::Fade { .. })
                && target.target_type() != TargetType::Patch
        }
        _ => true,
    }
}

/// Why a Target cue aimed at `target` may not hand it `new` as its temporary target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retarget {
    /// `target` cannot act on `new`, or `new` is `target` itself.
    WrongKind,
    /// `new` has no number (QLab 5 manual p. 686: the new target is named by its number).
    Unnumbered,
}

/// [`Retarget`] for `target` and `new`, or `None` when `new` may be its temporary target.
pub fn retarget_problem(target: &Cue, new: Target<'_>) -> Option<Retarget> {
    if new.id() == target.id || !can_target(&target.kind, new) {
        Some(Retarget::WrongKind)
    } else if new.number().is_none() {
        Some(Retarget::Unnumbered)
    } else {
        None
    }
}

/// Calls `f` on every cue in `cues`, parents first ([`crate::descendants`]).
pub(crate) fn visit<'a>(cues: &'a [Cue], f: &mut impl FnMut(&'a Cue)) {
    crate::tree::descendants(cues).for_each(f);
}
