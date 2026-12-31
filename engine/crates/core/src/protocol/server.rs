// SPDX-License-Identifier: GPL-3.0-or-later

//! Engine -> client messages.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::wire::{
    CueMediaDuration, CueShownTimes, RuntimeChange, WireBrokenReason, WireCrossfade, WireCueState,
    WireProblem, WireResolution, WireWarning,
};
use super::{
    DocId, MAX_SERVER_FRAME_BYTES, PROTOCOL_VERSION, ProtocolError, RequestId, decode, encode,
    encode_pretty,
};
use crate::command::CommandError;
use crate::cue::Cue;
use crate::effects::EffectCatalogue;
use crate::model::{
    CueId, CueListId, NetworkPatch, NetworkPatchId, NetworkProtocol, OutputPatch, PatchId,
    Workspace, WorkspaceId, WorkspaceSettings,
};

/// Every `type` the engine may send.
pub const SERVER_TYPES: &[&str] = &[
    "welcome",
    "snapshot",
    "model_changed",
    "document",
    "runtime",
    "progress",
    "meters",
    "log",
    "log_entry",
    "status",
    "warnings",
    "workspaces",
    "closed",
    "video_outputs",
    "media_copy_progress",
    "media_copied",
    "osc_captured",
    "midi_captured",
    "midi_devices",
    "input_devices",
    "waveform_partial",
    "result",
    "error",
    "collaboration",
    "remote_show",
    "join_waiting",
    "selections",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Answer to an accepted `hello`. On a connection bound to a workspace: `doc` and its
    /// `snapshot`, everything the client needs to draw the show. On the app connection:
    /// `workspaces`, the open workspaces.
    Welcome {
        protocol_version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        doc: Option<DocId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<Box<Snapshot>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspaces: Option<Vec<WorkspaceInfo>>,
        /// The effects this engine has, with their parameters and ranges, for the client's
        /// editors. Only on a connection bound to a workspace.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effects: Option<Box<EffectCatalogue>>,
    },
    /// The whole state again, after the `snapshot` request (or a resync). A client replaces
    /// everything it holds.
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    /// Edits since the client's last `revision`. Apply `deletes` first, then `upserts` in order.
    ModelChanged {
        revision: u64,
        upserts: Vec<Upsert>,
        deletes: Vec<Delete>,
    },
    /// File name, unsaved edits and undo/redo availability changed (save, edit, undo).
    Document {
        document: DocumentState,
    },
    /// Cue state changes, event-driven. `seq` rises by one per message, so a client sees a gap.
    Runtime {
        seq: u64,
        changes: Vec<RuntimeChange>,
    },
    /// Elapsed and remaining time of running cues, at most 30 Hz, only while something runs or
    /// waits. `items`: actions (audio cues' voices, and cues without a voice); `waits`: pre-wait
    /// and post-wait countdowns (absent when there are none).
    Progress {
        items: Vec<ProgressItem>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waits: Vec<WaitProgress>,
        /// Every output patch a Fade cue aimed at it has moved, with each level it moved as it
        /// is now (CT-10; the patch in the workspace is not changed). In every progress message
        /// while there are any, and in one of its own when they change. Absent: none, every
        /// patch is at its saved levels.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        patches: Vec<PatchLiveLevels>,
    },
    /// Peak levels, at most 30 Hz, only while something plays.
    Meters {
        outputs: Vec<OutputMeter>,
        cues: Vec<CueMeter>,
    },
    Log {
        level: LogLevel,
        message: String,
    },
    /// One new show-log record, as it is made (DX-02): for a live log view. Lossy like
    /// `meters`, and rate-limited: `seq` rises by one per record the engine makes, pushed or
    /// not, so a gap means records to fetch with `log_tail` (whose `seq` says where it ends).
    LogEntry {
        seq: u64,
        entry: LogEntry,
    },
    /// System health, about once a second and when something changes (DX-03). Lossy like
    /// `meters`: the next one replaces it.
    Status {
        status: Box<SystemStatus>,
    },
    /// The workspace-level notices now in force (load repairs, damaged media, ...). Replaces the
    /// previous list; empty clears it. Show-time warnings come in `runtime`.
    Warnings {
        warnings: Vec<WireWarning>,
    },
    /// To app connections: the open workspaces, in open order, whenever one opens or closes or
    /// one's name, path or unsaved state changes. Replaces the previous list.
    Workspaces {
        workspaces: Vec<WorkspaceInfo>,
    },
    /// To the connections bound to `doc`: the workspace was closed. The engine closes the
    /// connection next; a client must not reconnect to it.
    Closed {
        doc: DocId,
    },
    /// To the connections bound to a workspace: the displays, where each of its output routes
    /// is, and its stages' black and monitors, whenever that changes (a display plugged or
    /// unplugged, a route's display chosen, a route shown, hidden or failing, a stage's black
    /// taken down, the stage host started or stopped). Replaces the previous one; at most about
    /// ten a second. The same data as `list_displays` and `list_route_displays`.
    VideoOutputs {
        displays: Vec<crate::stage_link::Display>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<bool>,
        routes: Vec<RouteEntry>,
        stages: Vec<StageEntry>,
    },
    /// To the connections bound to a workspace: a copy of media into its show folder is under
    /// way (WS-04). Sent when it starts and at most about four times a second; lossy like
    /// `progress`. `cues`: the cues whose files are being copied.
    MediaCopyProgress {
        cues: Vec<CueId>,
        files_done: u64,
        files_total: u64,
        bytes_done: u64,
        bytes_total: u64,
        /// The on-demand command (`copy_media`), not a copy made as files were added.
        on_demand: bool,
    },
    /// To the connections bound to a workspace: a copy of media into its show folder ended and
    /// the cues copied were pointed at their copies (one undo step, its `model_changed` first).
    /// Boxed: it lists failures.
    MediaCopied {
        report: Box<MediaCopyReport>,
    },
    /// To the connections bound to a workspace: the address of the OSC message a
    /// `set_osc_capture` wait took (without any `/workspace/{id}` prefix, at most 256 bytes).
    /// The wait has ended; the `document` saying so comes first.
    OscCaptured {
        address: String,
    },
    /// To the connections bound to a workspace: the MIDI voice message a `set_midi_capture`
    /// wait took (on the workspace's MIDI channel, from any input device). The wait has ended;
    /// the `document` saying so comes first.
    MidiCaptured {
        message: crate::midi::VoiceMessage,
    },
    /// To every connection, when the MIDI devices this machine lists change (TRG-02, CT-31):
    /// input and output device names, as `list_midi_devices` answers.
    MidiDevices {
        inputs: Vec<String>,
        outputs: Vec<String>,
    },
    /// To every connection, when the audio input devices this machine lists or the microphone
    /// access change (CT-02), as `list_input_devices` answers.
    InputDevices {
        devices: Vec<crate::InputDeviceEntry>,
        access: crate::MicrophoneAccess,
    },
    /// To the connection that sent a `waveform` request still waiting for its file to be read
    /// (AUD-14): the start of the answer, drawn from what is read so far. `id` is the request's;
    /// at most 32 come before its `result`, each with more columns than the last, and none after
    /// it. Lossy: a client may miss any. `duration`, `start` and `end` are the answer's own;
    /// `buckets` is how many columns the answer will have per channel (at most what was asked),
    /// of which `channels[c].min` and `.max` hold the first ones, from `start`. The `result`
    /// replaces it whole.
    WaveformPartial {
        id: RequestId,
        cue: CueId,
        duration: f64,
        start: f64,
        end: f64,
        buckets: u32,
        channels: Vec<WaveformChannel>,
    },
    /// Answer to a `command`, `transport`, `undo`, `redo`, `request`, `close`, `panic` or
    /// `hotkey`.
    Result {
        id: RequestId,
        #[serde(flatten)]
        outcome: Outcome,
    },
    /// A refusal or failure not tied to a request: version mismatch or bad token (then the engine
    /// closes the connection), or a frame it could not read.
    Error {
        code: ErrorCode,
        message: String,
        /// The engine's own version, so the client can say what it needs.
        protocol_version: u32,
    },
    /// To the connections bound to a workspace of this computer: who may join it changed
    /// (NET-06), as `collaboration` answers. Replaces the previous one.
    Collaboration {
        state: Box<CollaborationState>,
    },
    /// To the connections bound to a workspace that is another computer's (NET-06): what this
    /// computer may do in it and how the link is. After every snapshot, and when it changes.
    /// Replaces the previous one.
    RemoteShow {
        state: Box<RemoteShowState>,
    },
    /// To the connections bound to a workspace several computers are on (NET-06): which cues each
    /// of the others has selected. After every snapshot, and when it changes; replaces the
    /// previous one. The show computer's own app is sent its own entry too, a guest never.
    Selections {
        people: Vec<PersonSelection>,
    },
    /// To the connection whose `join_show` `join` is under way: its code was right, and the
    /// operator of the show computer `host` is asked whether to let this computer in.
    JoinWaiting {
        join: RequestId,
        host: String,
    },
}

/// Who may join a workspace from another computer (NET-06). The rights and the list are this
/// computer's, for every show shared on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollaborationState {
    /// Whether this workspace is shared.
    pub sharing: bool,
    /// The addresses other computers can reach this one at while it is shared, to be typed there:
    /// one for each network, the likeliest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// Why it cannot be joined although it is shared (the port is taken); absent: it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The code a new computer joins with; absent: not shared, or not listening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<JoinCode>,
    /// Every computer that has joined a show here and was not forgotten, by name.
    pub guests: Vec<GuestEntry>,
    /// Whether a new computer waits to be let in (`set_ask_first`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ask_first: bool,
    /// The computers that wait for `answer_guest` to join this show, the first first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asking: Vec<AskingGuest>,
}

/// The cues one person on a show has selected; who has none is not listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonSelection {
    /// The same for as long as that computer is joined; 0: the show computer.
    pub person: u64,
    /// The computer's name; absent: it is the show computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Which colour stands for it, the same on every computer: 0 the show computer's, the others'
    /// from 1, the lowest nobody has.
    pub colour: u8,
    /// Those of the show, at most [`MAX_SHOWN_SELECTION`](super::MAX_SHOWN_SELECTION).
    pub cues: Vec<CueId>,
}

/// A computer that gave the right code and waits to be let in. Nothing of it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskingGuest {
    /// What `answer_guest` names.
    pub key: crate::CollabKey,
    /// The name it gave itself.
    pub name: String,
    pub address: String,
}

/// The join code now, good for one computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinCode {
    pub code: crate::CollabCode,
    /// Whole seconds until another one replaces it.
    pub expires_in: u32,
}

/// A computer that has joined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestEntry {
    /// What `set_guest_rights` and `forget_guest` name.
    pub key: crate::CollabKey,
    /// The name it gave itself.
    pub name: String,
    /// The rights it was given; in Show Mode it has View alone.
    pub rights: crate::CollabRights,
    /// Where it is joined to this workspace from; absent: it is not joined now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// A workspace that is another computer's, as this one has joined it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteShowState {
    /// The show computer's name.
    pub host: String,
    /// Its key, by which `list_hosts` and `forget_host` name it.
    pub key: crate::CollabKey,
    pub address: String,
    /// What this computer may do now. Edit and Control are off while the show is in Show Mode
    /// (`document.show_mode` says so) and while the link is not `connected`.
    pub rights: crate::CollabRights,
    /// What it was given, where that is more: Show Mode has not taken it away for good. Absent
    /// while the link is not `connected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given: Option<crate::CollabRights>,
    /// What the show computer gave it, where this computer has chosen fewer (`set_remote_rights`);
    /// `rights` and `given` are then of what was chosen. Absent while the link is not `connected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<crate::CollabRights>,
    pub link: RemoteLink,
}

/// How the link to the show computer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteLink {
    Connected,
    /// It dropped: what is shown is as it was then, and the engine tries again by itself.
    Retrying,
    /// It is over; `closed` follows, and the engine does not try again.
    Ended {
        reason: RemoteEnd,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteEnd {
    /// The show was closed on the show computer.
    ShowClosed,
    /// The show is not shared any more, or this computer may not see it any more.
    AccessEnded,
    /// The show computer forgot this one: joining again needs a code.
    Forgotten,
    /// It dropped, and the engine has stopped trying to get back.
    Unreachable,
    /// It dropped, and another computer than the one joined answers at that address now.
    HostChanged,
    /// It dropped, and the show computer has another openLab version now.
    OtherVersion,
    /// It dropped, and the show computer takes no more computers now.
    Refused,
    /// This computer joined that show computer again: the newer link holds.
    Replaced,
}

/// A show another computer shares, to choose from when it shares several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedShow {
    pub workspace_id: WorkspaceId,
    pub name: String,
}

/// Outcome of a request: `{"ok": {...}}` or `{"error": {...}}` next to the id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(OkBody),
    Error(ErrorBody),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OkBody {
    /// The model revision after the request, for those that edit (`command`, `undo`, `redo`,
    /// `relink`). The matching `model_changed` is sent before this result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ResultData>,
}

/// One open workspace, as the app connection lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// What `hello { workspace }` and `close { doc }` name.
    pub doc: DocId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    /// Where it is saved; `null` = never saved.
    pub path: Option<String>,
    /// Edits since the last save.
    pub dirty: bool,
    /// [`crate::path_hash`] of `path` as the engine names this doc's autosave
    /// (`<workspace_id>-<path_hash>`, the `path_hash` of a `recovery_entries` entry); `null` for a
    /// doc never saved. Absent from an engine that predates it: read as `null`.
    #[serde(default)]
    pub path_hash: Option<String>,
    /// Copied from a template and never saved: not blank, though `dirty` may be false. Its
    /// autosave is written as it opens.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_template: bool,
    /// The show computer's name, for a workspace that is another computer's (NET-06; its `path`
    /// is `null`). Absent: one of this computer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// A doc's runtime `seq` once an action was handled there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSeq {
    pub doc: DocId,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResultData {
    /// `new`, `open` or `open_recovery` opened this workspace; bind a connection to it.
    Opened { doc: DocId },
    /// `list_midi_devices`: the MIDI devices this machine lists, by name; empty until the
    /// engine's MIDI thread has looked.
    MidiDevices {
        inputs: Vec<String>,
        outputs: Vec<String>,
    },
    /// `list_input_devices`: the audio input devices this machine lists and the microphone
    /// access; empty until the engine's input thread has looked.
    InputDevices {
        devices: Vec<crate::InputDeviceEntry>,
        access: crate::MicrophoneAccess,
    },
    Devices {
        devices: Vec<DeviceEntry>,
        /// The device chosen with `set_output_device` (opened at the next engine start); absent
        /// when none is chosen. The device playing now is `status.device`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
    },
    /// Boxed, so every server message is not as large as this one (its fields sit beside `type`
    /// on the wire all the same).
    Relink(Box<RelinkReport>),
    /// `open` found an autosave newer than the show file and nothing was opened. Send `open`
    /// again with a `recovery` choice.
    RecoveryOffer {
        /// The `path` of the `open` this answers, so a client can match the offer to its request.
        path: String,
        workspace_name: String,
        /// When the autosave was written: milliseconds since the Unix epoch (wall clock, UTC).
        modified_ms: i64,
    },
    /// Answer to `inspect_qlab`. Boxed, as the relink report is.
    QlabReport(Box<crate::QlabReport>),
    /// Answer to `scan_recovery`, newest first.
    RecoveryEntries { entries: Vec<RecoveryEntryInfo> },
    /// Answer to `list_templates`. Boxed, as the relink report is.
    Templates(Box<TemplateList>),
    /// Answer to `log_tail`: the newest show-log entries, oldest first.
    LogTail {
        entries: Vec<LogEntry>,
        /// Entries the engine could not write to the log file so far (the disk fell behind).
        /// They are still in `entries` while they are in the engine's memory.
        dropped: u64,
        /// The `seq` of the newest record the engine has made (0: none yet), the last of
        /// `entries` unless `max` cut them short. A `log_entry` with a `seq` up to this one is
        /// already covered by this answer.
        #[serde(default)]
        seq: u64,
    },
    /// Answer to `preshow_check` (SM-06).
    /// Boxed: the report is large and a `ServerMessage` is passed around by value.
    PreshowCheck(Box<PreshowReport>),
    /// Answer to `waveform` (AUD-14). Boxed, as the report is.
    Waveform(Box<WaveformData>),
    /// Answer to `sequence_span`: seconds; absent when the end is unknown (audio not probed,
    /// a loop or group with no end) or the cue is unknown.
    SequenceSpan {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<f64>,
    },
    /// Answer to `transport`: the doc's runtime `seq` once the action was handled. Every
    /// `runtime` change the action made has a `seq` up to this one, so a client that has applied
    /// `seq` sees everything the action did (the broadcast can reach it after this result).
    Transport { seq: u64 },
    /// Answer to `panic` and `hotkey`: as [`Self::Transport`], for every open doc. Of two actions in a doc,
    /// the one with the higher `seq` was carried out later, whatever connections they came on and in
    /// whatever order their answers arrive; with the same one, the later changed nothing.
    Acted { docs: Vec<DocSeq> },
    /// Answer to `preferences` and `set_preferences`: the app preferences.
    Preferences {
        autosave_interval: u32,
        log_level: u8,
        duplicate_osc_ms: u32,
    },
    /// Answer to `osc_state`: the port the workspace's OSC listens on (the one in use while
    /// `open`, else the one asked for), whether its sockets are open, and why the last start or
    /// change failed (absent: no failure).
    Osc {
        port: u16,
        open: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The workspace's plain-text port beside it; absent when the workspace is on the
        /// app-wide plain-text port and this engine has none (a test engine).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<OscTextState>,
    },
    /// Answer to `list_patch_mappings`: every patch of the workspace, in workspace order.
    PatchMappings { patches: Vec<PatchMappingEntry> },
    /// Answer to `list_displays`. `video` is false where this machine's openLab has no video
    /// output, absent while the stage host has not started.
    Displays {
        displays: Vec<crate::stage_link::Display>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<bool>,
    },
    /// Answer to `list_route_displays`: every output route and every stage of the workspace,
    /// each in workspace order.
    RouteDisplays {
        routes: Vec<RouteEntry>,
        stages: Vec<StageEntry>,
    },
    /// Test support: answer to `midi_sent`: each message the virtual MIDI outputs were sent, in
    /// order.
    #[cfg(feature = "test-support")]
    MidiSent { messages: Vec<MidiSentEntry> },
    /// Test support: answer to `stage_probe`: the test card's frame number if the stage shows
    /// one, and the colour (RGBA) at each point asked for.
    #[cfg(feature = "test-support")]
    StageProbe {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u16>,
        colours: Vec<[u8; 4]>,
    },
    /// Answer to `collaboration`. Boxed, as the reports are.
    Collaboration(Box<CollaborationState>),
    /// `join_show` reached a computer that shares several shows, and joined none: send it again
    /// with a `workspace`. The code is used by then and is not needed again.
    SharedShows { shows: Vec<SharedShow> },
    /// Answer to `list_show_files`. Boxed, as the reports are.
    ShowFiles(Box<crate::ShowFiles>),
    /// Answer to `cue_still`.
    CueStill(Box<crate::StillPiece>),
    /// Answer to `list_hosts`: the computers whose shows this one has joined, the latest first.
    Hosts {
        hosts: Vec<crate::settings::CollabHost>,
    },
    /// Answer to `find_shows`.
    FoundShows {
        shows: Vec<crate::FoundShow>,
        state: crate::FindState,
    },
}

/// Test support: one message a virtual MIDI output was sent: the device and the bytes.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiSentEntry {
    pub device: String,
    pub bytes: Vec<u8>,
}

/// One output route on this machine: the display chosen for it (absent: none), and where it is
/// now (absent while the stage host has not said).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteEntry {
    pub route: crate::RouteId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping: Option<crate::settings::DisplayChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<crate::stage_link::RouteState>,
    /// Its alignment guides are shown (`set_route_guides`). Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guides: bool,
    /// The colour its guides are drawn in: the route's own, picked or given when it was added or
    /// loaded. Absent only from an engine that predates guides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide_colour: Option<crate::GuideColour>,
}

/// One stage on this machine: whether its black is down and its monitor open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageEntry {
    pub stage: crate::StageId,
    /// The stage's black is down (QLab 5 manual p. 227): a panic took it down, or no picture has
    /// played on it since its workspace opened. Kept whether or not the stage keeps black now, so
    /// keep-black ticked again leaves it down; a stage keeping black draws nothing between cues
    /// until a cue plays on it again. Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub panicked: bool,
    /// The stage's monitor window is open (`set_stage_monitor`). Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
    /// The window its pictures are auditioned in is open (PB-09, `set_audition_windows`). Absent:
    /// `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audition_window: bool,
    /// The regions whose test grid shows (`set_region_grids`). Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grids: Vec<crate::RegionId>,
    /// The shade of the stage's grids (`set_grid_shade`). Absent: `dark`.
    #[serde(default, skip_serializing_if = "is_dark")]
    pub grid_shade: crate::stage_link::GridShade,
    /// The stage's edge blends are off while any of its grids shows (`set_grid_blends`).
    /// Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grid_blends_off: bool,
    /// Why the stage's mask is not in use (its file missing, unreadable, not an image or too
    /// large): the stage draws unmasked, or with its last mask while its file is gone. Absent:
    /// no mask, or the mask is in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_problem: Option<String>,
    /// The mask's problem is that its file is not there (Find Missing Files can point the stage
    /// at another). Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mask_missing: bool,
}

fn is_dark(shade: &crate::stage_link::GridShade) -> bool {
    *shade == crate::stage_link::GridShade::Dark
}

/// A workspace's plain-text port as `osc` reports it: its `osc_text_port` setting (the app-wide
/// 53535 for a workspace on that), whether it is listening there, and why not (absent: no
/// failure).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OscTextState {
    pub port: u16,
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One patch's mapping on this machine; `mapping` is absent for a patch that has none (never
/// mapped, or cleared).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchMappingEntry {
    pub patch: PatchId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping: Option<crate::settings::PatchMapping>,
    /// Where the patch plays now: the device and channels it resolves to, or why it cannot
    /// play (`unmapped` also while the patch waits for a free mixer slot). Absent from an engine
    /// that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<WireResolution>,
}

/// An Audio cue's file waveform over file seconds `start..end`. `channels[c]` holds file channel
/// `c`'s minimum and maximum per bucket, full scale being ±[`WAVEFORM_PEAK_SCALE`]. There are
/// fewer buckets than asked when the range has fewer frames than that.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaveformData {
    pub cue: CueId,
    /// The whole file's length, seconds.
    pub duration: f64,
    pub start: f64,
    /// The end asked for, clamped to the file.
    pub end: f64,
    pub channels: Vec<WaveformChannel>,
}

/// One file channel's peaks: `min[i]` and `max[i]` are bucket `i`'s extremes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveformChannel {
    pub min: Vec<i16>,
    pub max: Vec<i16>,
}

/// What a `waveform` peak of full scale (1.0) is sent as.
pub const WAVEFORM_PEAK_SCALE: i16 = 32767;

/// The pre-show check (SM-06, NFR-07): everything that would keep the show from running,
/// computed from the engine's state when the request is handled (no disk or network I/O: media
/// status is the latest probe). Every list is sorted for display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreshowReport {
    /// True when nothing is a problem: no broken cue, no `system` problem, and none of the
    /// lists below holds a problem. Not problems: `network` entries that are only `not_checked`,
    /// patches no cue uses, and the informational `preload_over_budget` warning.
    pub ok: bool,
    pub summary: PreshowSummary,
    /// Cues with static problems, in workspace order (lists in order, cues depth-first).
    pub broken_cues: Vec<PreshowCue>,
    /// Media files that are missing or cannot be played, by path.
    pub media: Vec<PreshowMedia>,
    /// Output patches with no device to play on, in workspace order, then patches cues name that
    /// the workspace does not have, by id. A patch no cue uses is listed (`cues` is empty) but is
    /// not counted in the summary and does not fail the check.
    pub patches: Vec<PreshowPatch>,
    /// Network destinations cues use, by name, then destinations cues name that the workspace
    /// does not have, by id.
    pub network: Vec<PreshowTarget>,
    /// The workspace-level warnings in force (device lost or stalled, damaged media, cues whose
    /// slices cannot play, ...), as in the `warnings` message, less the notices about a patch no
    /// cue uses and a device's own notices while no cue's patch is on that device (the clock
    /// device's loss, stall or failure counts while there is any cue); by `code`, then cue, then message. `preload_over_budget` is information:
    /// listed, not counted, never a failure.
    pub system: Vec<WireWarning>,
}

/// How many problems a [`PreshowReport`] holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreshowSummary {
    pub broken_cues: u64,
    /// Media files missing or unsupported (the cause of broken cues, not counted in `total`).
    pub media: u64,
    /// Patches with no device that some cue uses (not counted in `total`; unused ones are not
    /// counted at all).
    pub patches: u64,
    /// Destinations with status `missing` (the problems).
    pub network: u64,
    /// Destinations with status `not_checked`: reachability is not probed, so they are neither
    /// a problem nor known to be fine.
    pub network_unchecked: u64,
    /// `system` entries that are problems (not `preload_over_budget`).
    pub system: u64,
    /// `broken_cues + system`: the problem rows a list shows. Media, patches and destinations
    /// are the causes of broken cues, already in `broken_cues`.
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreshowCue {
    pub cue: CueId,
    pub list: CueListId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The name shown in the cue list (a cue named after its file shows the file name).
    pub name: String,
    pub problems: Vec<WireProblem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreshowMediaStatus {
    /// Not found on disk.
    Missing,
    /// Found but cannot be played; see `reason`.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreshowMedia {
    pub path: String,
    pub status: PreshowMediaStatus,
    /// For `unsupported`: the probe's message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The cues that use the file, in workspace order.
    pub cues: Vec<CueId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreshowPatch {
    pub patch: PatchId,
    /// Absent when the workspace has no such patch (a cue names a deleted one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The device this machine maps the patch to; absent when it is not mapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Whether this machine has a device mapping for the patch (WS-07).
    pub mapped: bool,
    /// Why the patch cannot play; absent when the workspace has no such patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<WireResolution>,
    /// The audio cues on the patch, in workspace order (empty for an unused patch).
    pub cues: Vec<CueId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreshowTargetStatus {
    /// The workspace has no such destination (a cue names a deleted one).
    Missing,
    /// The destination exists; reachability is not probed in this version.
    NotChecked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreshowTarget {
    pub patch: NetworkPatchId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<NetworkProtocol>,
    pub status: PreshowTargetStatus,
    /// The network cues that use the destination, in workspace order.
    pub cues: Vec<CueId>,
}

/// One show-log record (DX-02): what the engine writes to its log file, one JSON line each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Wall clock, milliseconds since the Unix epoch (UTC).
    pub time_ms: i64,
    /// Show time: seconds of audio rendered since the engine started the device; absent before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_time: Option<f64>,
    pub level: LogLevel,
    pub kind: LogKind,
    pub message: String,
    /// The cue the record is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<CueId>,
    /// For `trigger`: where it came from (`ui`, `osc 192.0.2.7`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// What a show-log record is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    /// A GO, with the cue it starts.
    Go,
    /// Any other transport action (stop, pause, panic, playhead moves...).
    Transport,
    /// An input arrived from a client or OSC, before it was acted on.
    Trigger,
    CueStart,
    CueStop,
    /// A cue broke while running or could not start.
    CueFail,
    /// An OSC message arrived at the engine's OSC port, whatever its address and whether or not
    /// anything handled it; `source` is `osc <ip>`. Rate-limited per source.
    OscIn,
    /// An OSC message a Network cue sent; `source` names the destination. Rate-limited.
    OscOut,
    /// A MIDI message arrived from an input device (while the workspace logs MIDI input);
    /// `source` is `midi <device>`. Rate-limited per device.
    MidiIn,
    /// A MIDI message a MIDI cue sent (while the workspace logs MIDI output); `source` names
    /// the patch. Rate-limited.
    MidiOut,
    /// Audio device events.
    Device,
    /// Open, save, close.
    Document,
    /// Everything else the engine reports (warnings, errors, health).
    Engine,
}

/// The `status` message (DX-03).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SystemStatus {
    /// CPU used by the engine process since the previous status, in percent of one core (can
    /// exceed 100 on several cores); `null` where the platform gives no figure.
    pub cpu_percent: Option<f64>,
    /// Audio engine load: time the audio callback takes over the time of its block, worst case
    /// since the previous status (1.0 = no headroom); `null` when no callback ran since then
    /// (device lost) and for offline rendering.
    pub engine_load: Option<f64>,
    /// Output underruns and overruns the device layer reported, since start.
    pub xruns: u64,
    pub disk: DiskStatus,
    /// The primary device: the one opened at start, whose clock is the show's.
    pub device: DeviceStatus,
    /// Every output device the engine has opened since start (the primary, and each device a
    /// patch was mapped to, closed ones included), the primary first, then the others in the order
    /// they opened (AUD-02). Absent from an engine that predates it: read as empty.
    #[serde(default)]
    pub outputs: Vec<OutputStatus>,
    /// Show-log records lost since start because the disk could not keep up.
    pub log_dropped: u64,
    /// Sequence number of the newest show-log record (as in `log_entry` and `log_tail`; 0:
    /// none yet). A client following `log_entry` that sees a higher number than the last it
    /// received missed a push and reads the gap with `log_tail`. Absent from older engines: 0.
    #[serde(default)]
    pub log_seq: u64,
    /// Network output is off to other devices and to this computer (PB-10): Network cues send
    /// nothing. The UI must show this plainly while it is true.
    #[serde(default)]
    pub network_output_disabled: bool,
    /// Network output to other devices is off, whatever that to this computer is. The UI must
    /// show this plainly while it is true. Absent: as `network_output_disabled` says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_external_output_disabled: bool,
    /// The same for output to this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_local_output_disabled: bool,
    /// The timecode output override is on: Timecode cues keep running and keep their clock but
    /// send no LTC. The UI must show this plainly while it is true.
    #[serde(default)]
    pub timecode_output_disabled: bool,
    /// The timecode input override is on: incoming LTC and MTC act on nothing. The UI must
    /// show this plainly while it is true.
    #[serde(default)]
    pub timecode_input_disabled: bool,
    /// The network input override for other devices is on: OSC and plain text from them are held
    /// back. The UI must show this plainly while it is true. Absent: off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_external_input_disabled: bool,
    /// The same for senders on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_local_input_disabled: bool,
    /// The MIDI input and output overrides on (each kind switches on its own); absent: all
    /// off. The UI must show these plainly while any is on.
    #[serde(default, skip_serializing_if = "crate::midi::MidiOverrides::is_off")]
    pub midi_overrides: crate::midi::MidiOverrides,
}

impl SystemStatus {
    /// Which kinds of network output are off.
    pub fn network_output(&self) -> super::NetworkOutputOverrides {
        super::NetworkOutputOverrides {
            external_disabled: self.network_output_disabled
                || self.network_external_output_disabled,
            local_disabled: self.network_output_disabled || self.network_local_output_disabled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskStatus {
    /// Files streaming from disk now.
    pub streams: u32,
    /// Frames of silence played because a stream was not read in time, since start.
    pub underrun_frames: u64,
    /// No underrun in the last ten seconds.
    pub healthy: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceStatus {
    /// The output device the engine plays on; `null` when there is none.
    pub name: Option<String>,
    pub state: DeviceState,
    pub sample_rate: u32,
    /// Frames per callback, when the host says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_frames: Option<u32>,
    /// Mixer outputs that reach the device.
    pub channels: u32,
    /// Callback to output, from the host's timestamps, when it gives them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceState {
    Ok,
    /// Gone or silent; the engine is trying to reopen it.
    Lost,
    /// Will not come back without a restart.
    Failed,
    /// No device (offline rendering).
    Absent,
}

/// One output device the engine has opened (AUD-02), in `status.outputs`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputStatus {
    /// The device's name, as patch mappings and `list_devices` name it.
    pub name: String,
    pub state: OutputState,
    /// The primary device: opened at start, its clock is the show's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    pub sample_rate: u32,
    /// Mixer outputs that reach the device; 0 until its first open answers.
    pub channels: u32,
    /// Frames per callback of its stream (the last one while it is not playing), when the host
    /// says; absent until its first open answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_frames: Option<u32>,
    /// Callback to output, from the host's timestamps, when it gives them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
}

/// Where an open output device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputState {
    /// It plays.
    Up,
    /// Opening for a patch mapped to it (first open, or opening again after being closed).
    Opening,
    /// Gone or silent; the engine is trying to reopen it. Its patches are `device_missing`.
    Lost,
    /// Closed and opening again at once at another buffer size; its cues play on after the gap.
    Reconfiguring,
    /// Closed because no patch is mapped to it any more; it opens again when one is.
    Closed,
    /// Will not come back without a restart.
    Failed,
}

/// The templates, by name. Blank is built in and not listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateList {
    pub templates: Vec<TemplateEntry>,
    /// The template `new` copies; absent: Blank. It may name one that is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The Templates folder (empty: this engine has none).
    pub folder: String,
    /// Why the list is empty or short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// One template in the Templates folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateEntry {
    pub name: String,
    /// It can be opened; an invalid one can only be renamed or deleted.
    pub valid: bool,
}

/// One autosave file found by `scan_recovery`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryEntryInfo {
    pub workspace_id: WorkspaceId,
    /// Which show path the autosave is bound to; absent for a workspace that was never saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_hash: Option<String>,
    /// The workspace's name, when the file could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_name: Option<String>,
    /// Milliseconds since the Unix epoch (wall clock, UTC), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<i64>,
    /// Moved aside as not newer than its show file; it may still hold the newest work.
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub name: String,
    pub output_channels: u32,
    /// The system default device (what an unchosen engine opens at start).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// Frames per callback this device is asked for on this machine (`set_buffer_size`).
    pub buffer_frames: u32,
    /// Where the engine's output on this device is (AUD-02); absent when the engine has none
    /// open on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<OutputState>,
    /// The engine's primary device (opened at start; its clock is the show's).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

/// How a copy of media into the show folder ended (`media_copied`). Counts are of files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCopyReport {
    pub on_demand: bool,
    /// New files written into the show folder.
    pub copied: u64,
    /// Files the folder already held with the same content, used instead of a copy.
    pub reused: u64,
    /// Files already inside the show folder, left where they are (on demand).
    pub in_folder: u64,
    /// Cues whose file could not be copied (they keep their file), in cue-list order, at most
    /// [`MAX_COPY_FAILURES_LISTED`]; `failed_count` counts them all.
    pub failed: Vec<MediaCopyFailure>,
    pub failed_count: u64,
    /// The copy was stopped (the workspace went into Show Mode, or the engine gave up on a
    /// volume that stopped answering): nothing was retargeted.
    pub cancelled: bool,
}

/// Most failures a `media_copied` lists.
pub const MAX_COPY_FAILURES_LISTED: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCopyFailure {
    pub cue: CueId,
    /// The file as the cue holds it.
    pub file: String,
    pub reason: MediaCopyReason,
    /// The engine's words, for the log and a tooltip.
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaCopyReason {
    /// The file is not there.
    Missing,
    /// The file could not be read.
    Unreadable,
    /// The show folder's disk is full.
    DiskFull,
    /// The show folder cannot be written.
    ReadOnly,
    /// The file's volume, or the show folder's, stopped answering.
    NotResponding,
    /// The file's name cannot be used in the show folder.
    BadName,
    /// Anything else (`message` says what).
    Other,
}

/// A missing file that matched several; the operator picks (a `set_cue_property` command).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbiguousMatch {
    pub cue: CueId,
    pub candidates: Vec<String>,
}

/// The answer to `relink`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelinkReport {
    pub relinked: u64,
    pub ambiguous: Vec<AmbiguousMatch>,
    pub unmatched: Vec<CueId>,
    /// A scan limit (depth, folders, files or time) ended the search early, so files beyond
    /// it were not considered: `unmatched` may name cues whose file is in the folder.
    pub truncated: bool,
    /// Folders or entries the scan could not read, plus names that are not UTF-8.
    pub skipped: u64,
    /// A `preview`'s single matches, not applied. Empty when not a preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<RelinkMatch>,
    /// `matches` and `ambiguous` stopped at [`MAX_RELINK_LIST_BYTES`] of paths: the cues left
    /// out are in neither list (nor in `unmatched`) and are found again by the next search.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capped: bool,
    /// Stages whose mask file is missing, each with the files of its name the folder holds: a
    /// preview lists every one; a relink lists those it left (none found, or more than one).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<MaskMatch>,
}

/// A stage whose mask file is missing, and the files of that name a `relink` found, in the form
/// the show file would store them (none: not found; more than one: the operator picks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaskMatch {
    pub stage: crate::StageId,
    pub files: Vec<String>,
}

/// A missing file that matched exactly one file in a `relink` preview's folder. `file` is in the
/// form the show file would store it (relative to the show's folder when inside it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelinkMatch {
    pub cue: CueId,
    pub file: String,
}

/// Most bytes of paths a `relink` result lists (`matches` and `ambiguous` candidates together),
/// so a folder of many same-named files cannot make a reply larger than a frame.
pub const MAX_RELINK_LIST_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// English, for logs and a fallback; the UI localises from `code`.
    pub message: String,
    /// With `other_version`: the openLab version of the other computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            version: None,
        }
    }
}

impl From<&CommandError> for ErrorBody {
    fn from(error: &CommandError) -> Self {
        Self::new(ErrorCode::CommandRefused, error.to_string())
    }
}

/// Stable machine-readable reasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// `hello` named a version the engine does not speak.
    ProtocolVersionMismatch,
    /// `hello` carried the wrong token, or a message came before `hello`.
    BadToken,
    /// The frame could not be read (bad JSON, wrong types, missing fields).
    BadRequest,
    UnknownMessage,
    /// A command was refused; the workspace is unchanged.
    CommandRefused,
    /// A transport or request named a cue, list or file that does not exist.
    NotFound,
    /// A request needs a workspace and none is open (an app connection, a closed doc), or a
    /// save has no path yet.
    NoWorkspace,
    /// `close` would drop unsaved edits and did not say `discard_changes`.
    UnsavedChanges,
    /// `open` of a show file that is open already (the result names no doc: the app finds it
    /// by path in its `workspaces` list).
    AlreadyOpen,
    /// A file could not be read or written.
    Io,
    /// A template of that name is there already (`save_template` without `replace`,
    /// `rename_template`).
    AlreadyExists,
    /// A show file the engine could not load (damaged, unreadable as JSON, over a limit, or not
    /// a show file; one from a newer openLab is `ShowFileTooNew`); also a QLab workspace file
    /// that is damaged or over a limit.
    BadShowFile,
    /// A show file saved by a newer openLab than this one reads: not opened, and not damaged.
    ShowFileTooNew,
    /// `inspect_qlab` or `import_qlab` of a file that is not a QLab workspace.
    NotQlabWorkspace,
    /// A QLab workspace saved by QLab 4 or earlier.
    QlabTooOld,
    /// A QLab workspace that needs a QLab newer than openLab can read.
    QlabTooNew,
    Unsupported,
    Internal,
    /// Collaboration (NET-06), what a guest sent: only the show computer may do it, whatever
    /// the guest's rights.
    HostOnly,
    /// The guest has no View right, or the show is not shared; also an answer to `join_show`.
    NoAccess,
    /// The guest has no Edit right.
    NeedsEdit,
    /// The guest has no Control right.
    NeedsControl,
    /// The guest has the right, but the show is in Show Mode.
    ShowModeViewOnly,
    /// A start or a playhead move that took over a second to arrive.
    TooLate,
    /// What would start something had its turn after its `timing` said that nobody waits for it any
    /// more: it was not done.
    Overdue,
    /// `go_seen`: a GO was for that cue since it was seen to stand by; nothing starts.
    AlreadyStarted,
    /// `go_seen`: the cue seen to stand by cannot be gone to any more, or it is not known what
    /// came since; nothing starts.
    GoOutdated,
    /// The edit names a file that is not inside the show folder.
    FileOutsideShow,
    /// `join_show`: nothing at that address answers as a computer sharing a show. Of a joined
    /// show: the link is down, and what was asked was not sent.
    HostUnreachable,
    /// `join_show`: the code is wrong, used or expired.
    WrongCode,
    /// `join_show`: the show computer does not know this one, and no code was given.
    CodeNeeded,
    /// `join_show`: the show computer's operator turned this computer away.
    NotLetIn,
    /// `join_show`: the operator did not answer in time. That is no yes, and no no either.
    NobodyAnswered,
    /// `join_show`: `cancel_join` gave it up.
    Cancelled,
    /// `join_show`: too many wrong codes from here; wait and try again.
    JoinLocked,
    /// `join_show`: another computer than the one joined before answers at that address.
    HostChanged,
    /// `join_show`: the other computer has another openLab version (`version`).
    OtherVersion,
    /// The link to the show computer dropped before it answered: what was asked may have been
    /// done or not. It is not sent again.
    OutcomeUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

/// Save state and undo availability of the open workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentState {
    /// Where it is saved; `null` = never saved.
    pub path: Option<String>,
    /// Edits since the last save.
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// What the step the next undo applies is called (absent: it has no name, or there is
    /// none), for the client's Edit menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_name: Option<crate::StepName>,
    /// As `undo_name`, for the next redo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_name: Option<crate::StepName>,
    /// The workspace is in Show Mode (SM-01, SM-07; set with `set_show_mode`): kept by the
    /// engine while it runs, not saved in the show file, so a relaunched UI gets it back.
    /// Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_mode: bool,
    /// The workspace's live fade preview is on (`set_live_fade_preview`): kept by the engine
    /// while it runs, not saved. Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_fade_preview: bool,
    /// The workspace waits for one OSC message to capture its address (`set_osc_capture`):
    /// a number that tells this wait from the next. Kept by the engine while it runs, not
    /// saved. Absent: no wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_capture: Option<u64>,
    /// As `osc_capture`, for a MIDI voice message (`set_midi_capture`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_capture: Option<u64>,
    /// The workspace's always audition is on (`set_always_audition`): kept by the engine while it
    /// runs, not saved. Absent: `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_audition: bool,
    /// The network patches whose cues send nothing now, for a cue's mark: with one kind of network
    /// output off, those whose destination is known to be of that kind (a name not looked up yet is
    /// not known); with both off, all. Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_held_back: Vec<NetworkPatchId>,
}

/// An entity that was added, changed or moved. A group's upsert carries its whole subtree and
/// replaces the group's; do not also upsert its children.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Upsert {
    /// Place the cue at `index` among the cues of `parent` (`null`: the list's top level).
    Cue {
        list: CueListId,
        parent: Option<CueId>,
        index: u64,
        cue: Box<Cue>,
    },
    /// A list's name, number, timecode and own settings, cart grid and place among the lists; its cues arrive as
    /// `cue` upserts.
    CueList {
        id: CueListId,
        name: String,
        /// The list's number; absent: none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<String>,
        index: u64,
        /// Its timecode settings; absent: a new list's.
        #[serde(default, skip_serializing_if = "crate::TimecodeSync::is_default")]
        timecode: crate::TimecodeSync,
        /// A cart's grid; absent: a cue list (CL-04).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cart: Option<crate::CartGrid>,
        /// Its colour, notes, armed state, triggers and the rest of its own settings; absent: a
        /// new list's.
        #[serde(default, skip_serializing_if = "crate::ListSettings::is_default")]
        settings: Box<crate::ListSettings>,
    },
    Patch {
        index: u64,
        patch: OutputPatch,
    },
    NetworkPatch {
        index: u64,
        patch: NetworkPatch,
    },
    /// A MIDI output patch (CT-31).
    MidiPatch {
        index: u64,
        patch: crate::midi::MidiPatch,
    },
    /// An audio input patch (CT-02).
    InputPatch {
        index: u64,
        patch: crate::mic::InputPatch,
    },
    /// A video stage (VID-01), with its regions.
    Stage {
        index: u64,
        stage: crate::video::Stage,
    },
    /// A video output route (VID-01).
    Route {
        index: u64,
        route: crate::video::OutputRoute,
    },
    /// The workspace's name and settings.
    Settings {
        name: String,
        settings: Box<WorkspaceSettings>,
    },
}

/// An entity that is gone (with its children, for a cue).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delete {
    Cue { id: CueId },
    CueList { id: CueListId },
    Patch { id: PatchId },
    NetworkPatch { id: NetworkPatchId },
    MidiPatch { id: crate::model::MidiPatchId },
    InputPatch { id: crate::model::InputPatchId },
    Stage { id: crate::StageId },
    Route { id: crate::RouteId },
}

/// Everything about the open workspace and the running show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The model revision this snapshot is at; the next `model_changed` is above it.
    pub revision: u64,
    /// The `seq` of the last `runtime` message folded into this snapshot; the next is above it.
    pub runtime_seq: u64,
    pub document: DocumentState,
    pub workspace: Workspace,
    /// Cues that are not idle.
    pub cue_states: Vec<CueStateEntry>,
    /// Cues with static problems.
    pub problems: Vec<CueProblems>,
    /// Groups with a broken descendant.
    pub group_warnings: Vec<CueId>,
    pub playheads: Vec<PlayheadEntry>,
    /// The list a console's GO acts on; later changes come as `playhead` runtime changes with
    /// `active`. Absent: the first that is not a cart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_list: Option<CueListId>,
    pub previewing: Vec<CueId>,
    /// Those of `previewing` a panic is fading out (`preview` with `fading`). Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previews_fading: Vec<CueId>,
    /// Cues started since they were last reset (their rows show a second colour if they have
    /// one); later changes come as `played` runtime changes. Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub played: Vec<CueId>,
    /// Each Playlist group with a child it plays next; later changes come as `playlist_next`
    /// runtime changes. Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlist_next: Vec<PlaylistNextEntry>,
    /// As in `warnings`.
    pub warnings: Vec<WireWarning>,
    /// The media lengths of the audio cues whose file is probed and playable, by cue id;
    /// later changes come as `media_duration` runtime changes. Absent: none. Shared with who
    /// keeps them, so a snapshot of thousands of cues copies none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_durations: Vec<Arc<CueMediaDuration>>,
    /// What each group, and each child of a playlist, shows, by cue id; later changes come as
    /// `shown_times` runtime changes. Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown_times: Vec<CueShownTimes>,
    /// Cues running or previewing on the audition outputs; later changes come as `auditioning`
    /// runtime changes. Absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auditioning: Vec<CueId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueStateEntry {
    pub cue: CueId,
    pub state: WireCueState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<WireBrokenReason>,
    /// As in the `cue_state` runtime change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tailing: bool,
    /// As in the `cue_state` runtime change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfade: Option<WireCrossfade>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueProblems {
    pub cue: CueId,
    pub problems: Vec<WireProblem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistNextEntry {
    pub group: CueId,
    pub cue: CueId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayheadEntry {
    pub list: CueListId,
    pub cue: Option<CueId>,
    /// The number of the change that put it there.
    pub rev: u64,
}

/// Seconds. `remaining` is `null` when there is no end (an infinite loop, a cue waiting for a
/// feedback that has not come). `position` is where in the media file an audio cue's voice is
/// (slices, loops and devamps applied); absent for a cue without a voice.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressItem {
    pub cue: CueId,
    pub elapsed: f64,
    pub remaining: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
}

/// The levels of one output patch a Fade cue has moved ([`ServerMessage::Progress`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchLiveLevels {
    pub patch: PatchId,
    pub levels: Vec<PatchLiveLevel>,
}

/// One moved level of a patch, in dB (`-120`: silent); outputs 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum PatchLiveLevel {
    Master {
        db: f64,
    },
    Output {
        output: u32,
        db: f64,
    },
    Crosspoint {
        output: u32,
        device_output: u32,
        db: f64,
    },
    DeviceOutput {
        device_output: u32,
        db: f64,
    },
}

impl PatchLiveLevel {
    /// Level `param` of a patch at linear gain `gain`.
    pub fn of(param: crate::PatchParam, gain: f32) -> Self {
        let db = if gain.is_finite() && gain > 0.0 {
            (20.0 * f64::from(gain).log10()).clamp(crate::SILENCE_DB, crate::MAX_DB)
        } else {
            crate::SILENCE_DB
        };
        match param {
            crate::PatchParam::Master => Self::Master { db },
            crate::PatchParam::Output(output) => Self::Output { output, db },
            crate::PatchParam::Crosspoint {
                output,
                device_output,
            } => Self::Crosspoint {
                output,
                device_output,
                db,
            },
            crate::PatchParam::DeviceOutput(device_output) => {
                Self::DeviceOutput { device_output, db }
            }
        }
    }
}

/// A pre-wait or post-wait counting down, in seconds. A cue can have both an action item and a
/// post-wait at once.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitProgress {
    pub cue: CueId,
    pub wait: WireWait,
    pub elapsed: f64,
    pub remaining: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireWait {
    PreWait,
    PostWait,
}

/// Peak since the previous meters message: linear amplitude per channel, 0.0 silent, 1.0 full
/// scale (it can go above 1.0: that is a clip). Linear rather than dBFS so silence is a plain
/// 0 and the UI chooses its own scale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputMeter {
    pub patch: PatchId,
    /// One per cue output of the patch: the device output this machine maps it to.
    pub peaks: Vec<f32>,
    /// One per cue output of the patch: that cue output itself, as the cues send it after its
    /// level and mute in the patch, before the patch's crosspoints and device outputs (what the
    /// patch editor's rows meter). Absent from an engine that predates it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cue_outputs: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueMeter {
    pub cue: CueId,
    pub peaks: Vec<f32>,
}

impl ServerMessage {
    /// A refusal before `welcome`: sent, then the connection is closed.
    pub fn refusal(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
            protocol_version: PROTOCOL_VERSION,
        }
    }

    /// Makes a progress or meters message encodable: a time or peak that is negative, NaN or
    /// infinite becomes 0 (serde_json would write a non-finite number as `null`). A loop that
    /// overruns its end by a hair must not cost the UI a whole tick of progress.
    pub fn sanitise(&mut self) {
        let clean = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        match self {
            Self::Progress { items, waits, .. } => {
                for item in items {
                    item.elapsed = clean(item.elapsed);
                    item.remaining = item.remaining.map(clean);
                    item.position = item.position.map(clean);
                }
                for wait in waits {
                    wait.elapsed = clean(wait.elapsed);
                    wait.remaining = clean(wait.remaining);
                }
            }
            Self::Meters { outputs, cues } => {
                let peaks = outputs
                    .iter_mut()
                    .flat_map(|m| m.peaks.iter_mut().chain(m.cue_outputs.iter_mut()))
                    .chain(cues.iter_mut().flat_map(|m| m.peaks.iter_mut()));
                for peak in peaks {
                    *peak = clean(f64::from(*peak)) as f32;
                }
            }
            Self::LogEntry { entry, .. } => {
                entry.show_time = entry.show_time.filter(|t| t.is_finite());
            }
            Self::Status { status } => {
                status.cpu_percent = status.cpu_percent.map(clean);
                status.engine_load = status.engine_load.map(clean);
                status.device.latency_ms = status.device.latency_ms.map(clean);
                for o in &mut status.outputs {
                    o.latency_ms = o.latency_ms.map(clean);
                }
            }
            _ => {}
        }
    }

    /// The `type` string of this message.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Welcome { .. } => "welcome",
            Self::Snapshot { .. } => "snapshot",
            Self::ModelChanged { .. } => "model_changed",
            Self::Document { .. } => "document",
            Self::Runtime { .. } => "runtime",
            Self::Progress { .. } => "progress",
            Self::Meters { .. } => "meters",
            Self::Log { .. } => "log",
            Self::LogEntry { .. } => "log_entry",
            Self::Status { .. } => "status",
            Self::Warnings { .. } => "warnings",
            Self::Workspaces { .. } => "workspaces",
            Self::Closed { .. } => "closed",
            Self::VideoOutputs { .. } => "video_outputs",
            Self::MediaCopyProgress { .. } => "media_copy_progress",
            Self::MediaCopied { .. } => "media_copied",
            Self::OscCaptured { .. } => "osc_captured",
            Self::MidiCaptured { .. } => "midi_captured",
            Self::MidiDevices { .. } => "midi_devices",
            Self::InputDevices { .. } => "input_devices",
            Self::WaveformPartial { .. } => "waveform_partial",
            Self::Result { .. } => "result",
            Self::Error { .. } => "error",
            Self::Collaboration { .. } => "collaboration",
            Self::RemoteShow { .. } => "remote_show",
            Self::JoinWaiting { .. } => "join_waiting",
            Self::Selections { .. } => "selections",
        }
    }
}

/// Reads one text frame from the engine (the Rust client in tests, the fixtures). Total, like
/// [`decode_client`](super::decode_client).
pub fn decode_server(text: &str) -> Result<ServerMessage, ProtocolError> {
    decode(text, SERVER_TYPES, MAX_SERVER_FRAME_BYTES)
}

/// Compact JSON for the wire. Progress and meters are sanitised first
/// ([`ServerMessage::sanitise`]), so they never fail on a stray value.
pub fn encode_server(message: &ServerMessage) -> Result<String, ProtocolError> {
    match message {
        ServerMessage::Progress { .. }
        | ServerMessage::Meters { .. }
        | ServerMessage::LogEntry { .. }
        | ServerMessage::Status { .. } => {
            let mut clean = message.clone();
            clean.sanitise();
            encode(&clean, MAX_SERVER_FRAME_BYTES)
        }
        _ => encode(message, MAX_SERVER_FRAME_BYTES),
    }
}

/// The golden-fixture form: pretty, with a trailing newline. Sanitised like the wire form.
pub fn encode_server_pretty(message: &ServerMessage) -> Result<String, ProtocolError> {
    let mut clean = message.clone();
    clean.sanitise();
    encode_pretty(&clean)
}
