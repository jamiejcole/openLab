// SPDX-License-Identifier: GPL-3.0-or-later

//! Client -> engine messages.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{
    DocId, MAX_CLIENT_FRAME_BYTES, MAX_HELLO_FRAME_BYTES, ProtocolError, RequestId, decode, encode,
    encode_pretty, non_negative,
};
use crate::command::Command;
use crate::cue::{FadeSpec, Modifiers};
use crate::cue_engine::ScrubOf;
use crate::media_path::{PathStyle, is_absolute, to_portable};
use crate::model::{
    CueId, CueListId, MAX_PANIC_DURATION, PatchId, RegionId, RouteId, StageId, WorkspaceId,
};
use crate::settings::PatchMapping;

/// Longest `coalesce` key of a `command`, bytes.
pub const MAX_COALESCE_KEY: usize = 128;

/// Test support: the most bytes one `midi_play` plays into a virtual MIDI input.
#[cfg(feature = "test-support")]
pub const MAX_MIDI_PLAY_BYTES: usize = 4096;

/// Longest key name of a `hotkey` message, bytes (key names are short: `"a"`, `"f5"`, `"space"`).
pub const MAX_HOTKEY_KEY: usize = 64;

/// Every `type` a client may send.
pub const CLIENT_TYPES: &[&str] = &[
    "hello",
    "command",
    "transport",
    "undo",
    "redo",
    "request",
    "close",
    "panic",
    "hotkey",
    "goodbye",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// First message on a connection. Any `protocol_version` decodes (the engine, not the codec,
    /// refuses a mismatch with `error { code: protocol_version_mismatch }`), so an old client
    /// can still be told why it is refused.
    Hello {
        protocol_version: u32,
        /// From `engine.json`.
        token: String,
        /// Shown in logs, e.g. "openLab for macOS 0.0.1".
        client_name: String,
        /// The open workspace this connection is bound to (`opened.doc`, or a `doc` of the
        /// `workspaces` list): its snapshot comes in `welcome` and everything sent acts on it.
        /// Absent: the app connection, which sees the list of open workspaces and may send only
        /// the app-scope messages (docs/protocol.md section 2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<DocId>,
        /// The client's process id. On an app connection that ends without `goodbye`, the
        /// engine relaunches the app only once this process is gone: an app
        /// that is alive but reconnecting slowly is not launched again. Absent: relaunch after
        /// the delay as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// A model edit. `command` is core's [`Command`], with its own wire format.
    ///
    /// `coalesce` joins this edit to the previous one in a single undo step when both carry the
    /// same key and nothing else happened between (a fader drag sends many edits, one gesture).
    /// A fresh key per gesture; at most [`MAX_COALESCE_KEY`] bytes (longer is refused).
    Command {
        id: RequestId,
        command: Box<Command>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coalesce: Option<String>,
    },
    Transport {
        id: RequestId,
        action: TransportAction,
    },
    Undo {
        id: RequestId,
    },
    Redo {
        id: RequestId,
    },
    Request {
        id: RequestId,
        request: Request,
    },
    /// Close a workspace: `doc`, or the one this connection is bound to when absent. Refused
    /// with `unsaved_changes` while it has unsaved edits unless `discard_changes`. Its cues
    /// stop at once; its connections get `closed` and are closed.
    Close {
        id: RequestId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        doc: Option<DocId>,
        #[serde(default, skip_serializing_if = "is_false")]
        discard_changes: bool,
    },
    /// The app-scope Panic (Esc): every open workspace panics, as a `panic` transport in each
    /// would (twice within the fade: a hard stop). On any connection.
    Panic {
        id: RequestId,
    },
    /// A hotkey went down or up (app-scope, on any connection): it triggers the cues with this
    /// hotkey in every open workspace, in front or not. `down` starts them (a second trigger on
    /// an active one), `up` is the release (`trigger_released`) for each.
    Hotkey {
        id: RequestId,
        key: String,
        #[serde(default)]
        modifiers: Modifiers,
        #[serde(default)]
        phase: HotkeyPhase,
    },
    /// Closing politely. `shutdown` also asks the engine to quit (the app is closing); without it
    /// the engine keeps running for a reconnect.
    Goodbye {
        #[serde(default)]
        shutdown: bool,
    },
}

/// When an app sent a `transport` action or a `hotkey`, and until when it waits for the answer; then its
/// operator is told that there was none. Sent beside the message's own fields, as `timing`. What would
/// start something is not carried out after `until_ms`, or it would play beside what the operator has
/// pressed since.
///
/// Milliseconds on the computer's steady clock, which its programs share and which counts while it
/// sleeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timing {
    pub sent_ms: u64,
    pub until_ms: u64,
}

/// What the operator does at the transport. Each maps to one cue-engine `Input`
/// (the mapping is in `control/transport.rs`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TransportAction {
    Go {
        list: CueListId,
        /// On the audition outputs (`settings.audition`), beside the show. Absent: in the show.
        #[serde(default, skip_serializing_if = "is_false")]
        audition: bool,
    },
    /// `over`: the seconds its fade takes, in place of the workspace's panic duration, 0 (stop at
    /// once) to [`MAX_PANIC_DURATION`]. Absent: that duration.
    Panic {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        over: Option<f64>,
    },
    /// GO from `cue` in one step (OSC `/go "3"`): the playhead moves to it, then GO. Nothing is
    /// started if `cue` is not a playhead position of `list` (`not_in_list` warning).
    GoFrom {
        list: CueListId,
        cue: CueId,
        /// On the audition outputs (`settings.audition`), beside the show. Absent: in the show.
        #[serde(default, skip_serializing_if = "is_false")]
        audition: bool,
    },
    /// An operator's GO on what they saw standing by, which other people may have changed since:
    /// that cue starts wherever the playhead is by now, and nothing does if a GO was for it since
    /// (`already_started`) or nobody can say what was meant (`go_outdated`).
    GoSeen {
        list: CueListId,
        /// The cue their screen showed; `null`: none.
        cue: Option<CueId>,
        /// The number of the playhead change that put it there.
        rev: u64,
        /// How many of the transport actions and cue hotkeys they sent this workspace just before
        /// are not answered yet, or not on their screen: the GO is for what those left standing
        /// by. Absent: 0.
        #[serde(default, skip_serializing_if = "is_zero")]
        pending: u32,
        /// On the audition outputs (`settings.audition`), beside the show. Absent: in the show.
        #[serde(default, skip_serializing_if = "is_false")]
        audition: bool,
    },
    /// Stops every cue and preview at once (`Input::StopAll`).
    StopAll,
    /// As `stop_all`, and what the cues' effects still sound is cut too, also of cues that ended
    /// before (`Input::HardStopAll`); after `stop_all` it dies away. `hard_stop` is the same to
    /// `stop` for one cue.
    HardStopAll,
    /// The cue's own panic: it and what is in it fade out over the workspace's `panic_duration`
    /// (0: at once), as a cue's `panic` second trigger. Not a workspace panic.
    PanicCue {
        cue: CueId,
    },
    PauseAll,
    ResumeAll,
    /// Reset All (`Input::ResetAll`): every cue stops at once and is reset, and each list's
    /// playhead goes back to its first cue.
    ResetAll,
    /// `cue: null` puts the playhead past the end.
    SetPlayhead {
        list: CueListId,
        cue: Option<CueId>,
    },
    SetPlayheadByNumber {
        list: CueListId,
        number: String,
    },
    PlayheadNext {
        list: CueListId,
    },
    PlayheadPrevious {
        list: CueListId,
    },
    /// The playhead one cue sequence down: where a GO on its cue would put it (QLab 5 manual
    /// p. 103: a sequence is a cue and the cues its auto-continue and auto-follow chain starts).
    PlayheadNextSequence {
        list: CueListId,
    },
    /// The playhead on the first cue of the sequence before its cue's.
    PlayheadPreviousSequence {
        list: CueListId,
    },
    /// Starts the cue without moving the playhead.
    Start {
        cue: CueId,
        /// On the audition outputs (`settings.audition`), beside the show. Absent: in the show.
        #[serde(default, skip_serializing_if = "is_false")]
        audition: bool,
    },
    /// Stops the cue, fading out if `fade_out` has a duration.
    Stop {
        cue: CueId,
        #[serde(default)]
        fade_out: Option<FadeSpec>,
    },
    /// Stops the cue at once, whatever it is doing.
    HardStop {
        cue: CueId,
    },
    Pause {
        cue: CueId,
    },
    Resume {
        cue: CueId,
    },
    /// Loads the cue so it starts `at` seconds into its timeline (0: a plain load); a negative
    /// `at` counts back from its end.
    Load {
        cue: CueId,
        at: f64,
    },
    /// Moves an Audio cue's playback to `position` seconds from the start of its media file
    /// (a click in its waveform): an idle or loaded cue loads there, a playing or previewing
    /// one jumps there and plays on, a paused one moves there and stays paused.
    Seek {
        cue: CueId,
        position: f64,
    },
    /// Moves a cue that runs or is paused to `to` seconds of what its row among the active cues
    /// counts, as `of` says which count that is: from its start, `to` past the end being the
    /// end. Sent once, as the pointer that dragged the row's line lets go. A cue with no such
    /// count now is left as it is, without an error: it may have ended a moment before.
    Scrub {
        cue: CueId,
        to: f64,
        of: ScrubOf,
    },
    Reset {
        cue: CueId,
    },
    /// Revert Fade Action on a Fade cue: the levels its last run changed on targets still playing
    /// go back to what they were before it, except those changed since (`Input::RevertFade`).
    RevertFade {
        cue: CueId,
    },
    /// Starts the next child of a playlist group that is playing one (paused too), with its
    /// crossfade, as the second trigger "play next" does. Anything else is left alone.
    PlaylistNext {
        cue: CueId,
    },
    /// The same with the child before it.
    PlaylistPrevious {
        cue: CueId,
    },
    /// Makes `child` the cue the playlist group `cue` is on: it starts at once, with the
    /// crossfade, also in a playlist that does not run.
    PlaylistGo {
        cue: CueId,
        child: CueId,
    },
    /// The hotkey or MIDI key that triggered the cue went up (second trigger on release).
    TriggerReleased {
        cue: CueId,
    },
    /// Starts a cue list or cart itself, as its triggers do (QLab 5 manual p. 134): a list gets
    /// a GO, a cart has its cues loaded; its armed state and second-trigger option apply. The
    /// active list stays the active one.
    StartList {
        list: CueListId,
    },
    /// The hotkey or MIDI key that started the list went up (second trigger on release).
    ListTriggerReleased {
        list: CueListId,
    },
    /// Plays a cue outside the show: no pre-wait, no continue, the playhead stays.
    Preview {
        cue: CueId,
        /// On the audition outputs (`settings.audition`), beside the show. Absent: in the show.
        #[serde(default, skip_serializing_if = "is_false")]
        audition: bool,
    },
    /// End the cue's preview; `null` ends every preview.
    StopPreview {
        #[serde(default)]
        cue: Option<CueId>,
    },
    /// Several per-cue actions in one message, carried out in order at one scheduling time, so
    /// cues started together start on the same sample (Start/Stop/Pause/Reset Selected, NFR-21).
    /// 1 to [`MAX_BATCH_ACTIONS`] items, each one [`TransportAction::batch_cue`] accepts, no cue
    /// named twice; anything else refuses the whole frame (`bad_request`).
    Batch {
        actions: Vec<TransportAction>,
    },
}

/// Most actions one `batch` carries: far above any real selection, and every item fits well
/// inside [`MAX_CLIENT_FRAME_BYTES`] at this count.
pub const MAX_BATCH_ACTIONS: usize = 4096;

impl TransportAction {
    /// A panic over the workspace's own duration.
    pub const PANIC: Self = Self::Panic { over: None };

    /// The cue a `batch` item acts on, or `None` for an action a batch may not carry (list,
    /// workspace and release actions, a `stop_preview` of every preview, a nested batch).
    pub fn batch_cue(&self) -> Option<CueId> {
        match self {
            Self::Start { cue, .. }
            | Self::Stop { cue, .. }
            | Self::HardStop { cue }
            | Self::PanicCue { cue }
            | Self::Pause { cue }
            | Self::Resume { cue }
            | Self::Load { cue, .. }
            | Self::Seek { cue, .. }
            | Self::Reset { cue }
            | Self::Preview { cue, .. }
            | Self::StopPreview { cue: Some(cue) } => Some(*cue),
            Self::Go { .. }
            | Self::Panic { .. }
            | Self::GoFrom { .. }
            | Self::GoSeen { .. }
            | Self::StopAll
            | Self::HardStopAll
            | Self::PauseAll
            | Self::ResumeAll
            | Self::ResetAll
            | Self::SetPlayhead { .. }
            | Self::SetPlayheadByNumber { .. }
            | Self::PlayheadNext { .. }
            | Self::PlayheadPrevious { .. }
            | Self::PlayheadNextSequence { .. }
            | Self::PlayheadPreviousSequence { .. }
            | Self::TriggerReleased { .. }
            | Self::StartList { .. }
            | Self::ListTriggerReleased { .. }
            | Self::RevertFade { .. }
            | Self::PlaylistNext { .. }
            | Self::PlaylistPrevious { .. }
            | Self::PlaylistGo { .. }
            | Self::Scrub { .. }
            | Self::StopPreview { cue: None }
            | Self::Batch { .. } => None,
        }
    }

    /// Whether the action, or an item of a batch, asks for the audition outputs. One the engine
    /// cannot audition must not start in the show instead.
    pub fn auditions(&self) -> bool {
        match self {
            Self::Go { audition, .. }
            | Self::GoFrom { audition, .. }
            | Self::GoSeen { audition, .. }
            | Self::Start { audition, .. }
            | Self::Preview { audition, .. } => *audition,
            // A batch in a batch is refused by `validate`, so this goes one deep.
            Self::Batch { actions } => actions.iter().any(|a| {
                matches!(
                    a,
                    Self::Start { audition: true, .. } | Self::Preview { audition: true, .. }
                )
            }),
            _ => false,
        }
    }

    /// What serde cannot check: numbers in range, and a batch's shape.
    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            // A negative time counts back from the cue's end (the Load to Time tool).
            Self::Load { at, .. } if !at.is_finite() => Err(ProtocolError::NonFinite {
                field: "transport.load.at",
            }),
            Self::Load { .. } => Ok(()),
            Self::Panic { over: Some(over) } => {
                non_negative("transport.panic.over", *over)?;
                if *over > MAX_PANIC_DURATION {
                    return Err(ProtocolError::OutOfRange {
                        field: "transport.panic.over",
                    });
                }
                Ok(())
            }
            Self::Seek { position, .. } => non_negative("transport.seek.position", *position),
            Self::Scrub { to, .. } => non_negative("transport.scrub.to", *to),
            Self::Stop {
                fade_out: Some(fade),
                ..
            } => non_negative("transport.stop.fade_out.duration", fade.duration),
            Self::Batch { actions } => {
                if actions.is_empty() || actions.len() > MAX_BATCH_ACTIONS {
                    return Err(ProtocolError::OutOfRange {
                        field: "transport.batch.actions",
                    });
                }
                let mut seen = HashSet::with_capacity(actions.len());
                for action in actions {
                    let Some(cue) = action.batch_cue() else {
                        return Err(ProtocolError::OutOfRange {
                            field: "transport.batch.actions.type",
                        });
                    };
                    if !seen.insert(cue) {
                        return Err(ProtocolError::OutOfRange {
                            field: "transport.batch.actions.cue",
                        });
                    }
                    action.validate()?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// The network output overrides, each kind on its own: `external` is every other device (broadcast
/// and multicast addresses too), `local` this computer (loopback or an address of its own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkOutputOverrides {
    #[serde(default)]
    pub external_disabled: bool,
    #[serde(default)]
    pub local_disabled: bool,
}

impl NetworkOutputOverrides {
    /// Nothing is sent, wherever it goes.
    pub fn is_all(self) -> bool {
        self.external_disabled && self.local_disabled
    }

    /// What a request with `network_disabled` and `network` makes of these.
    pub fn asked(self, network_disabled: bool, network: Option<Self>) -> Self {
        let both = |off| Self {
            external_disabled: off,
            local_disabled: off,
        };
        match network {
            _ if network_disabled => both(true),
            Some(kinds) => kinds,
            None if self.is_all() => both(false),
            None => self,
        }
    }
}

/// Document and device requests. The reply is a `result` with the same id; `snapshot` also
/// sends a fresh `snapshot` message first (a `workspaces` message on the app connection).
///
/// `new`, `open` and `open_recovery` open another workspace beside the ones open, which keep
/// playing; the `result` carries `opened { doc }`, and a connection bound to that doc gets its
/// snapshot. They are app-scope: any connection may send them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// A new workspace: a copy of the default template, or a blank one.
    New {},
    /// The templates saved on this machine (`templates`). App-scope.
    ListTemplates,
    /// Saves this workspace as the template `name`; with `replace` false an existing one is
    /// refused (`already_exists`). The workspace itself is not touched.
    SaveTemplate {
        name: String,
        replace: bool,
    },
    /// Opens a new workspace copied from the template `name` (absent: blank), as `new` does
    /// (`opened { doc }`). App-scope.
    NewFromTemplate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Renames a template; never replaces another. App-scope.
    RenameTemplate {
        name: String,
        new_name: String,
    },
    /// Deletes a template. App-scope.
    DeleteTemplate {
        name: String,
    },
    /// Chooses the template `new` copies (absent: blank). App-scope.
    SetDefaultTemplate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Open {
        path: String,
        /// What to do about an autosave newer than the show file. Absent: nothing is opened and
        /// the `result` carries a `recovery_offer`; send the request again with a choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery: Option<RecoveryChoice>,
        /// Where its lists stood by in an engine that is gone. Absent: each at its first cue.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        standby: Option<Box<Standby>>,
    },
    /// Open an autosave listed by `scan_recovery`, unsaved: bound to its show file when the
    /// autosave names one and that file still holds this workspace (as `open` with `restore`),
    /// else untitled, so saving it has to choose a path (`save_as`).
    OpenRecovery {
        workspace_id: WorkspaceId,
        /// Which file when several autosaves share the workspace id (a duplicated show):
        /// the `path_hash` of the listed entry. Absent: any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_hash: Option<String>,
        /// Likewise, the entry's `modified_ms` (a stale file moved aside has its own time).
        /// Absent: the newest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modified_ms: Option<i64>,
        /// As in `open`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        standby: Option<Box<Standby>>,
    },
    /// List the autosave files, for a show that cannot be opened.
    ScanRecovery,
    /// Reads the QLab 5 workspace file at `path` (absolute) and answers `qlab_report`: what
    /// cannot be converted, what changes, and the QLab audio patches and video outputs for
    /// the device step. Nothing is opened and the file is never written. App-scope.
    InspectQlab {
        path: String,
    },
    /// Opens a new, unsaved workspace converted from the QLab 5 workspace file at `path`
    /// (absolute), as `new` does (`opened { doc }`). `cues`: what becomes of each unsupported
    /// cue `qlab_report` listed; `other_cues` (absent: placeholder) of those `cues` does not
    /// name. `audio_patches`: where
    /// each QLab audio patch plays on this machine (one not listed is mapped as any new
    /// workspace's patch is; listed without a mapping, it is left unmapped). `video_outputs`:
    /// the display each QLab video output is shown on (one not listed has none). The file is
    /// never written. App-scope.
    ImportQlab {
        path: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cues: Vec<crate::QlabCueChoice>,
        #[serde(default, skip_serializing_if = "crate::QlabCueAction::is_placeholder")]
        other_cues: crate::QlabCueAction,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        audio_patches: Vec<crate::QlabPatchChoice>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        video_outputs: Vec<crate::QlabOutputChoice>,
    },
    /// Delete one autosave file listed by `scan_recovery` (same selector as `open_recovery`):
    /// the operator will not restore it. Nothing else is touched. Refused for the current
    /// autosave of an open workspace.
    DiscardRecovery {
        workspace_id: WorkspaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modified_ms: Option<i64>,
    },
    Save,
    SaveAs {
        path: String,
    },
    /// Relink missing media with files found in `folder` (WS-03; an absolute path, searched on
    /// the document worker within core's scan limits).
    Relink {
        folder: String,
        /// Walk and report only: nothing is changed, and the result lists each match
        /// (`matches`) for the operator to accept or reject.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preview: bool,
    },
    ListDevices,
    /// Chooses the primary output device the engine opens at its **next start** (its clock is the
    /// show's; the engine does not switch it while running; the app restarts it). `device` must be a name
    /// `list_devices` gives; null or absent goes back to the system default. Kept in the
    /// machine settings, not a show file. Answers `ok` with no data, `not_found` (no such
    /// device) or `io` (the settings cannot be kept); nothing changes on a refusal. App-scope.
    SetOutputDevice {
        #[serde(default)]
        device: Option<String>,
    },
    /// The app preferences this machine keeps (QLab 5, Preferences, General): answers
    /// `preferences`. App-scope.
    Preferences,
    /// Changes the app preferences named (each absent one is left as it is), in the machine
    /// settings: `autosave_interval` whole seconds 5 to 600, `log_level` 0 to 3,
    /// `duplicate_osc_ms` 0 to 1000. Answers `preferences`; `bad_request` naming the range of a
    /// value outside it, `io` when the choice cannot be kept; nothing changes on a refusal.
    /// App-scope.
    SetPreferences {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        autosave_interval: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log_level: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duplicate_osc_ms: Option<u32>,
    },
    /// The OSC port the workspace this connection is bound to listens on, whether it is open and
    /// why not: answers `osc` (`port`, `open`, `error`). A workspace on the app-wide port 53000
    /// reports that port, open while the app-wide listener is. Doc-scope. The port itself is the
    /// workspace's `osc_port` setting.
    OscState,
    /// While `on`, the stage on the display with the menu bar stands back: under every app's
    /// windows (over the desktop), so a question the app asks there can be seen; nothing stops
    /// or fades. The app sets it for as long as an alert, sheet or panel of its own is up. Reset
    /// when the last app connection ends. Answers `ok`. App-scope.
    SetStandBack {
        on: bool,
    },
    /// Sets the buffer size, in frames per callback, of output device `device` on this machine
    /// (AUD-21): 16 to 1024 (the default is 512). `device` must be a name `list_devices` gives.
    /// Kept in the machine settings. A device the engine plays on reopens at once at that size
    /// (a size it cannot do falls back to the nearest it can, with a `warn` log); the other
    /// devices are untouched. Answers `ok` with no data, `bad_request` (size out of range),
    /// `not_found` (no such device) or `io` (the settings cannot be kept); nothing changes on a
    /// refusal. App-scope.
    SetBufferSize {
        device: String,
        frames: u32,
    },
    /// Switches output overrides (PB-10) for the whole engine, every open workspace: not saved
    /// in any show file and gone when the engine restarts, as QLab's Overrides are. The
    /// `status` message reports them. Answers `ok` with no data.
    SetOutputOverrides {
        /// Network output, to other devices and to this computer: Network cues still run,
        /// complete and continue, but send nothing. True means both kinds off whatever `network`
        /// says.
        network_disabled: bool,
        /// Each kind on its own. Absent (a client that knows one switch): `network_disabled` true
        /// turns both off, and false turns them on only if both are off, so that a client that
        /// sends back what `status` told it leaves one kind's switch as it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<NetworkOutputOverrides>,
        /// Timecode cues still run and keep their clock, but send no LTC. Absent: off.
        #[serde(default)]
        timecode_disabled: bool,
        /// MIDI input and output, each kind on its own (QLab's Override Controls): an input
        /// kind off is not acted on (triggers, controls, MSC); an output kind off sends nothing,
        /// the cue still runs. Absent: all off.
        #[serde(default, skip_serializing_if = "crate::midi::MidiOverrides::is_off")]
        midi: crate::midi::MidiOverrides,
    },
    /// The timecode input override (QLab's Override Controls, manual p. 162), for the whole
    /// engine: while `disabled`, incoming LTC and MTC start, pause and stop nothing; lists go on
    /// reading and reporting what arrives. Not saved, gone when the engine restarts. A request of
    /// its own, so that it and [`Self::SetOutputOverrides`] never change one another. The
    /// `status` message reports it. Answers `ok`. App-scope.
    SetTimecodeInputOverride {
        disabled: bool,
    },
    /// The network input overrides (QLab's Override Controls), for the whole engine: while one is
    /// `disabled`, OSC and plain text from that kind of sender act on nothing but a stop of
    /// everything and the overrides themselves. `external` is every other device, `local` this
    /// computer (loopback or an address of its own). Never the app's link nor a guest. Not saved,
    /// gone when the engine restarts. The `status` message reports them. Answers `ok`. App-scope.
    SetNetworkInputOverrides {
        external_disabled: bool,
        local_disabled: bool,
    },
    /// The MIDI input and output devices this machine lists (TRG-02, CT-31): answers
    /// `midi_devices`. App-scope.
    ListMidiDevices,
    /// The audio input devices this machine lists and the microphone access (CT-02): answers
    /// `input_devices`. App-scope.
    ListInputDevices,
    /// Copies every file the connection's workspace's cues target that is not inside its show
    /// folder into the folder's `audio` or `video` folder, and points those cues at the copies
    /// as one undo step when every file is done (WS-04; QLab 5's on-demand copy). Runs off the
    /// control thread; `media_copy_progress` and `media_copied` report it. Answers `ok` as soon
    /// as it starts, or `command_refused` for a show never saved, in Show Mode, or with this
    /// command already running or waiting. Workspace-bound.
    CopyMedia,
    /// Puts the connection's workspace in Show Mode or back in Edit Mode (SM-01). The engine
    /// keeps it (not in the show file) so it survives a UI restart, reports it in `document`,
    /// and prevents system and display sleep while any open workspace is in Show Mode (SM-07).
    /// Answers `ok` with no data. Workspace-bound.
    SetShowMode {
        on: bool,
    },
    /// Turns the connection's workspace's live fade preview on or off: while it is on, an edit
    /// of a Fade cue is at once heard (levels) and seen (picture values) on its target when the
    /// target is playing (QLab 5 manual p. 151). The engine keeps it per open workspace, off at
    /// open, not saved in the show file and no undo step; it reports it in `document`.
    /// Answers `ok` with no data. Workspace-bound.
    SetLiveFadePreview {
        on: bool,
    },
    /// Turns the connection's workspace's always audition on or off (PB-09): while it is on, the
    /// app's GO and Preview audition; cue hotkeys, cart tiles and OSC and MIDI starts stay in the
    /// show. The engine keeps it per open workspace, off at open, not saved in the show file and
    /// no undo step, and reports it in `document.always_audition`. Allowed in Show Mode. Answers
    /// `ok` with no data. Workspace-bound.
    SetAlwaysAudition {
        on: bool,
    },
    /// Opens (`open`) or closes the audition windows of the connection's workspace: one per stage
    /// whose pictures were auditioned in a window (`settings.audition.video`) since it was opened,
    /// or for every stage if none was; one already open comes to the front. It starts the
    /// auditions' stage host if it is not up. Closing them stops no cue. Reported per stage in
    /// `video_outputs` (`audition_window`), not saved. Answers `ok` with no data; `unsupported` to
    /// open them where there is no video output. Workspace-bound.
    SetAuditionWindows {
        open: bool,
        /// Opens those of every stage, auditioned on or not (OSC's `/auditionMonitors`). Absent:
        /// `false`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        every: bool,
    },
    /// Starts (`on`) or ends a wait for the next OSC message that reaches the connection's
    /// workspace (Workspace Settings, Controls, OSC, Capture): its address goes to the
    /// workspace's connections as `osc_captured` and the wait ends; that message does nothing
    /// else in the workspace. A new wait replaces one under way. Runtime only (no undo step,
    /// not saved); reported in `document.osc_capture`. Answers `ok` with no data.
    /// Workspace-bound.
    SetOscCapture {
        on: bool,
    },
    /// Starts (`on`) or ends a wait for the next MIDI voice message on any channel, from any
    /// input device (a cue's MIDI trigger, a workspace MIDI control: Capture):
    /// it goes to the workspace's connections as `midi_captured` and the wait ends; that message
    /// does nothing else in the workspace. Refused (`command_refused`) in Show Mode. Runtime
    /// only; reported in `document.midi_capture`. Answers `ok` with no data. Workspace-bound.
    SetMidiCapture {
        on: bool,
    },
    /// Sets (`mapping`) or clears (`mapping` null or absent) where the connection's workspace's
    /// `patch` plays on this machine (WS-07). Stored in the machine settings under this
    /// workspace's id, not in the show file. The device must be one `list_devices` names, there
    /// must be one channel per output of the patch, each below the device's channel count.
    /// Answers `ok` with no data, or `not_found` (patch or device unknown) / `bad_request`
    /// (wrong channel count, channel out of range); nothing changes on a refusal. A clear is
    /// stored as an explicit "unmapped" so the default mapping does not map the patch again.
    /// Workspace-bound.
    SetPatchMapping {
        patch: PatchId,
        #[serde(default)]
        mapping: Option<PatchMapping>,
    },
    /// As [`Request::SetPatchMapping`] for a mapping brought from another machine (a settings
    /// import or a dropped patch file): a device this machine does not list is accepted, and the
    /// patch is then `device_missing` (unavailable) until it is plugged in, never moved to
    /// another device. A device that is listed is checked as `set_patch_mapping` checks it; the
    /// patch must have 1 to its output count channels either way. A `system` mapping is checked
    /// as `set_patch_mapping` checks it. Workspace-bound.
    StorePatchMapping {
        patch: PatchId,
        mapping: PatchMapping,
    },
    /// Where each of the connection's workspace's patches plays on this machine (WS-07), for a
    /// patch editor: answers `patch_mappings`. Workspace-bound.
    ListPatchMappings,
    /// The displays this machine can show output routes on (VID-01), as the stage host lists
    /// them: answers `displays`. Empty until the stage host, which starts with the engine's
    /// control loop, has listed them. App-scope.
    ListDisplays,
    /// Where each of the connection's workspace's output routes is shown on this machine, and
    /// its stages' black and monitors (VID-01): answers `route_displays`. Workspace-bound.
    ListRouteDisplays,
    /// Shows the connection's workspace's output `route` on `display` (an id `list_displays`
    /// names) on this machine, or on no display (absent or null); kept in machine settings under
    /// the workspace id and route id, not in the show file, and not an undo step. Answers `ok`,
    /// or `not_found` (route or display unknown); nothing changes on a refusal. Workspace-bound.
    SetRouteDisplay {
        route: RouteId,
        #[serde(default)]
        display: Option<String>,
        /// The part of `display` to use, as a splitter's output (a display cut into columns and
        /// rows); absent: the whole display. Refused as `bad_request` when it is not a part of a
        /// display (a split into fewer than two or more than four a side, or no such part).
        #[serde(default)]
        partial: Option<crate::video::Partial>,
    },
    /// As [`Request::SetRouteDisplay`] for a choice brought from another machine (a settings
    /// import): the display need not be one this machine lists. It is kept as given, so the route
    /// is `display_missing` (shown on nothing, naming that display) until it is plugged in, never
    /// moved to another display. `choice` is checked as `set_route_display` checks a stored one
    /// (text, sizes, part). Answers `ok`, `not_found` (route), `bad_request` or `io`.
    /// Workspace-bound.
    StoreRouteDisplay {
        route: RouteId,
        choice: crate::settings::DisplayChoice,
    },
    /// Opens (`open`) or closes the monitor window of the connection's workspace's `stage`: a
    /// live copy of the stage, scaled to fit a resizable window, drawn by the stage host whether
    /// or not the stage is shown on a display. Opening one already open brings it to the front.
    /// Not saved anywhere; closed when the stage goes, the workspace closes or the last app
    /// connection ends. Answers `ok`, or `not_found` (stage unknown). Workspace-bound.
    SetStageMonitor {
        stage: StageId,
        open: bool,
    },
    /// Shows (`show`) or hides the alignment guides of the connection's workspace's output
    /// `routes` (at most `MAX_ROUTES`): each route's display draws, over everything on it, an
    /// outline, centre lines, marks and the route's name in its guide colour. A view aid, never
    /// saved and not an undo step; hidden when the route goes or the workspace closes. Answers
    /// `ok`, `not_found` (a route unknown: none changes) or `bad_request` (too many).
    /// Workspace-bound.
    SetRouteGuides {
        routes: Vec<RouteId>,
        show: bool,
    },
    /// Shows (`show`) or hides the test grid of `regions` of `stage` (at most `MAX_REGIONS`): a
    /// view aid like the alignment guides, never saved and not an undo step; each region's grid
    /// is drawn over its place on its route's display and on the stage editor's canvas, and goes
    /// when the region or the workspace goes. Answers `ok`, `not_found` (the stage, or a region
    /// not of it: none changes) or `bad_request` (too many). Workspace-bound.
    SetRegionGrids {
        stage: StageId,
        regions: Vec<RegionId>,
        show: bool,
    },
    /// Sets the shade of `stage`'s grids, on its canvas and displays: `dark` (white lines) or
    /// `light` (black lines). A view aid, not saved. Answers `ok` or `not_found`. Workspace-bound.
    SetGridShade {
        stage: StageId,
        shade: crate::stage_link::GridShade,
    },
    /// Whether `stage`'s edge blends are drawn while any of its grids shows (`blends`, the
    /// default) or turned off then, so the grids line up with hard edges. A view aid like the
    /// grids, not saved. Answers `ok` or `not_found`. Workspace-bound.
    SetGridBlends {
        stage: StageId,
        blends: bool,
    },
    /// How long the sequence that starts at `cue` lasts: its pre-waits and actions through its
    /// auto-continue and auto-follow chain, as a run would time them (what the `load` transport
    /// action's negative time counts back from), for the Load to Time bar's slider. Answers
    /// `sequence_span`. Workspace-bound.
    SequenceSpan {
        cue: CueId,
    },
    /// One report of every broken cue, missing file, unmapped device and unreachable target
    /// (SM-06), from the engine's current state.
    PreshowCheck,
    /// The newest show-log entries the engine holds in memory (DX-02), for a log window opened
    /// after the fact. `max` absent: all of them (at most 1000).
    LogTail {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },
    /// The media files in the show's folder and its subfolders that a cue of `kind` plays, for a
    /// guest (NET-06) to choose one from: answers `show_files`. Its own app is refused
    /// (`unsupported`): it opens the system's file dialog. Workspace-bound.
    ListShowFiles {
        kind: crate::ShowFileKind,
    },
    /// The small picture of a Video cue's file, for a guest (NET-06), which has no such file: a
    /// still, or a movie's first frame. Answers `cue_still` with the piece of its pixels that
    /// begins at byte `from`; the next is asked for once that is there. Its own app is refused
    /// (`unsupported`): it reads the file. Workspace-bound.
    CueStill {
        cue: CueId,
        /// The still the asker has: if it is the cue's, the answer says so without pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        have: Option<String>,
        /// A multiple of [`crate::STILL_PIECE_BYTES`].
        from: u32,
    },
    /// Send the full state again (after a `revision` or `seq` gap).
    Snapshot,
    /// The waveform of an Audio cue's file (AUD-14): min/max peaks of each file channel over file
    /// seconds `start..end` (`end` clamped to the file) in `buckets` equal parts, 1 to
    /// [`MAX_WAVEFORM_BUCKETS`]. Read on a probe worker the first time and kept, so a later
    /// zoom answers at once. Workspace-bound.
    Waveform {
        cue: CueId,
        start: f64,
        end: f64,
        buckets: u32,
    },
    /// Test support only (docs/protocol.md "Test support"): with `--virtual-device stepped`,
    /// waits for the engine's background work (media probes, device jobs, file reads), then
    /// moves device time on by `frames` (at most [`MAX_ADVANCE_FRAMES`]; 0 only waits),
    /// rendering them into a discarded buffer block by block with a control tick after each.
    /// Answers `ok` with no data once done. A build without the `test-support` feature has no
    /// such request (it answers `bad_request`). App-scope.
    #[cfg(feature = "test-support")]
    Advance {
        frames: u64,
    },
    /// Test support only: a virtual output device goes away (the host reports it lost and it
    /// leaves the device list), as an unplugged interface does. `device`: its id as
    /// `list_devices` gives it; absent, the first. App-scope.
    #[cfg(feature = "test-support")]
    LoseDevice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
    /// Test support only: a virtual output device is in the list (back, or plugged in for the
    /// first time); the engine opens it as it would a device plugged in. `device` as for
    /// `LoseDevice`. App-scope.
    #[cfg(feature = "test-support")]
    RestoreDevice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
    /// Test support only: a virtual output device's stream reports `count` dropouts (xruns, 1 to
    /// [`MAX_DROP_OUTS`]) as a host does, at its next block (stepped: the next `advance`).
    /// `device` as for `LoseDevice`. App-scope.
    #[cfg(feature = "test-support")]
    DropOut {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
        count: u32,
    },
    /// Test support only: the device list marks `device` (a virtual device's id) as the system's
    /// output, as the operator changing the computer's sound output does. App-scope.
    #[cfg(feature = "test-support")]
    SetDefaultDevice {
        device: String,
    },
    /// Test support only: a virtual MIDI device named `name` is plugged in (`output` false: an
    /// input), as a device a system lists. Answers `ok` once the engine's MIDI list has it.
    /// An engine started with `--virtual-device` only. App-scope.
    #[cfg(feature = "test-support")]
    MidiPlug {
        name: String,
        output: bool,
    },
    /// Test support only: the virtual MIDI devices named `name` (input and output) are
    /// unplugged. Answers `ok` once the engine's MIDI list has lost them. App-scope.
    #[cfg(feature = "test-support")]
    MidiUnplug {
        name: String,
    },
    /// Test support only: `bytes` (one packet, 1 to [`MAX_MIDI_PLAY_BYTES`]) arrive from the
    /// open virtual MIDI input `device`. Answers `ok` once the engine has acted on them, or
    /// `not_found` when no input of that name is open. App-scope.
    #[cfg(feature = "test-support")]
    MidiPlay {
        device: String,
        bytes: Vec<u8>,
    },
    /// Test support only: a virtual audio input device named `name` with `channels` inputs (1
    /// to [`crate::MAX_INPUT_CHANNEL`]) is plugged in (again); while it is open each `advance`
    /// feeds every one of its inputs a steady signal at [`VIRTUAL_INPUT_LEVEL`]. Answers `ok`
    /// once the engine's input list has it. An engine started with `--virtual-device` only.
    /// App-scope.
    #[cfg(feature = "test-support")]
    InputPlug {
        name: String,
        channels: u16,
    },
    /// Test support only: the virtual audio input `name` is unplugged (an open stream reports
    /// it lost). Answers `ok` once the engine's input list has lost it. App-scope.
    #[cfg(feature = "test-support")]
    InputUnplug {
        name: String,
    },
    /// Test support only: the microphone access the virtual inputs report from now on.
    /// Answers `ok` once the engine has read it. App-scope.
    #[cfg(feature = "test-support")]
    InputAccess {
        access: crate::MicrophoneAccess,
    },
    /// Test support only: channel `channel` (1-based) of the virtual audio input `name` (one
    /// plugged by `input_plug`) carries `code` from now on in place of the steady level: LTC
    /// moving on with device time at each `advance`, a whole day of labels looped. `code`
    /// absent: the channel carries the steady level again. Answers `ok` at once, or `not_found`
    /// when no such input is plugged or it has fewer channels. App-scope.
    #[cfg(feature = "test-support")]
    InputLtc {
        name: String,
        channel: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<InputLtcCode>,
    },
    /// Test support only: what the virtual MIDI outputs were sent since the last `midi_sent`,
    /// once every send handed to the MIDI thread is done: answers `midi_sent`. App-scope.
    #[cfg(feature = "test-support")]
    MidiSent,
    /// Test support only: the stage host draws its test card for `frame` on the connection's
    /// workspace's `stage` (docs/protocol.md section 5). Answers `ok` once sent. Workspace-bound.
    #[cfg(feature = "test-support")]
    StageTestCard {
        stage: StageId,
        frame: u16,
    },
    /// Test support only: reads `stage`'s picture back from the stage host at `points`
    /// (fractions of the stage from the top left, 1 to 64): answers `stage_probe`.
    /// Workspace-bound.
    #[cfg(feature = "test-support")]
    StageProbe {
        stage: StageId,
        points: Vec<[f32; 2]>,
    },
    /// Test support only: reads what `display` shows (every stage shown on it, stacked) at
    /// `points`: answers `stage_probe`. App-scope.
    #[cfg(feature = "test-support")]
    DisplayProbe {
        display: String,
        points: Vec<[f32; 2]>,
    },
    /// Test support only: reads what `stage`'s monitor window shows at a content size of
    /// `width` x `height` pixels at `points` (fractions of the window from the top left):
    /// answers `stage_probe`, with no colours when the stage host has no monitor window open
    /// for it. Workspace-bound.
    #[cfg(feature = "test-support")]
    MonitorProbe {
        stage: StageId,
        width: u32,
        height: u32,
        points: Vec<[f32; 2]>,
    },
    // Collaboration (NET-06). None is ever taken from a guest.
    /// Who may join the connection's workspace from another computer: answers `collaboration`.
    /// Workspace-bound.
    Collaboration,
    /// Shares the connection's workspace with other computers, or stops: everyone joined to it is
    /// let go at once. Kept on this machine for this workspace at this file, never in the show
    /// file. Answers `ok`, or `io` when it cannot be kept (nothing changes). Workspace-bound.
    SetSharing {
        on: bool,
    },
    /// Changes what the computer `key` may do in the shows shared here, at once also when it is
    /// joined: only the rights named, which is one at least. Edit and Control need View, named or had
    /// (else `bad_request` and nothing changes); without View it is let go and cannot join, but stays
    /// known. Answers `ok`, `not_found` (no such computer) or `io`. App-scope.
    SetGuestRights {
        key: crate::CollabKey,
        rights: crate::RightsChange,
    },
    /// Forgets the computer `key`: it is let go and needs a new code to join again. Answers
    /// `ok`, `not_found` or `io`. App-scope.
    ForgetGuest {
        key: crate::CollabKey,
    },
    /// The cues selected in the connection's window, for the other computers on the show to see
    /// (`selections`); each replaces the last, and none is `[]`. At most
    /// [`MAX_SHOWN_SELECTION`](super::MAX_SHOWN_SELECTION), none twice (else `bad_request`). It
    /// is no part of the show: not saved, no undo step, forgotten with the connection. Answers
    /// `ok`. Workspace-bound.
    SetSelection {
        cues: Vec<CueId>,
    },
    /// Whether a computer that is new here and gave the right code still waits until it is let in
    /// (`answer_guest`), or is let in at once to watch. On until switched off. Those that wait
    /// already go on waiting. Kept on this machine, for every show shared here. Answers `ok` or
    /// `io`. App-scope.
    SetAskFirst {
        on: bool,
    },
    /// Lets the computer `key` in, one of `collaboration`'s `asking`, with `rights`; `null`:
    /// turns it away, and nothing of it is kept. It needs View (else `bad_request`). Answers
    /// `ok`, `not_found` (it is not waiting any more), `io` or `command_refused` (it could not
    /// be kept; it still waits). App-scope.
    AnswerGuest {
        key: crate::CollabKey,
        #[serde(default)]
        rights: Option<crate::CollabRights>,
    },
    /// Joins a show shared by the computer at `address` ([`crate::CollabAddress`]). `code`: that
    /// computer's join code, needed the first time only. `workspace`: which of its shows, when
    /// it shares several. `found`: the entry of `find_shows` it was chosen by, which says both
    /// which show and which computer is meant: one joined before is known by its key, wherever
    /// it is now. Answers `opened { doc }`, or `shared_shows` when `workspace` has to say which.
    /// While the show computer's operator is asked, `join_waiting` says so; the answer comes
    /// once they have answered. App-scope.
    JoinShow {
        address: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<crate::CollabCode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        found: Option<crate::ShowTag>,
    },
    /// What may be done from this computer in the show of another one the connection is bound to: at
    /// most what that computer gave, and View always (else `bad_request`). More than was given is
    /// taken as what was given. It holds for every connection to that show until it is left, and what
    /// it leaves out is refused by the engine here (`needs_edit`, `needs_control`); the show computer
    /// is told nothing of it. `remote_show` says what is in force. Answers `ok`, or `bad_request` on
    /// a show of this computer. Workspace-bound.
    SetRemoteRights {
        rights: crate::CollabRights,
    },
    /// Gives up the `join_show` with the id `join`, asked on this connection: it is answered
    /// `cancelled`, unless its show was opened already. Answers `ok` in any case. App-scope.
    CancelJoin {
        join: RequestId,
    },
    /// The computers whose shows this one has joined, the latest first: answers `hosts`.
    /// App-scope.
    ListHosts,
    /// Forgets the computer `key` in that list. Answers `ok`, `not_found` or `io`. App-scope.
    ForgetHost {
        key: crate::CollabKey,
    },
    /// The shows other computers announce on the local network: answers `found_shows` at once
    /// with what is known by now. The engine looks for them for as long as this keeps being
    /// asked, every second or so, and stops a few seconds after the last time. `again`: the
    /// user wants to know now, so the network is asked at once. App-scope.
    FindShows {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        again: bool,
    },
}

/// Most frames one `advance` may move device time by: ten minutes at 192 kHz.
#[cfg(feature = "test-support")]
pub const MAX_ADVANCE_FRAMES: u64 = 192_000 * 600;

/// The steady sample value a virtual input plugged by `input_plug` delivers on every channel
/// (about -12 dBFS).
#[cfg(feature = "test-support")]
pub const VIRTUAL_INPUT_LEVEL: f32 = 0.25;

/// The LTC an `input_ltc` request plays on a virtual input's channel: at `rate` from the label
/// `start_frame` (a frame index at that rate, as a Timecode cue's), its peak `level` (0 to 1).
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InputLtcCode {
    pub rate: crate::TimecodeRate,
    pub start_frame: u32,
    pub level: f32,
}

/// Most dropouts one `drop_out` may report.
#[cfg(feature = "test-support")]
pub const MAX_DROP_OUTS: u32 = 10_000;

/// Most buckets one `waveform` request may ask for: more than any screen is wide.
pub const MAX_WAVEFORM_BUCKETS: u32 = 8192;

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Whether a `hotkey` message is the key going down or coming up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyPhase {
    #[default]
    Down,
    Up,
}

/// Where a workspace's lists stood by, for the engine that opens it after the one it was open in is gone:
/// they stand there from the start, before any GO. What the workspace no longer has is passed over: a
/// list whose cue is gone stands at its first cue, as in any show just opened.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standby {
    /// At most [`MAX_STANDBY_LISTS`]; a list not named stands at its first cue.
    pub playheads: Vec<StandbyHead>,
    /// The list a console's GO acts on, whatever became of its cue. Absent: the main list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_list: Option<CueListId>,
    /// When the engine that is gone was last heard from (UTC, ms since 1970): cues whose time of day
    /// came since did not start, and the operator is told. Absent: nobody is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heard_ms: Option<i64>,
}

/// Where a list stood ([`Standby`]). `cue` `None`: past the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandbyHead {
    pub list: CueListId,
    pub cue: Option<CueId>,
}

/// Most lists a [`Standby`] names: far above any real show, and well inside
/// [`MAX_CLIENT_FRAME_BYTES`].
pub const MAX_STANDBY_LISTS: usize = 4096;

/// The operator's answer to a recovery offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryChoice {
    /// Open the autosave (unsaved changes included). The workspace is dirty until saved.
    Restore,
    /// Open the show file as saved. The autosave stays where it is and is offered again next
    /// time, until a save, or the next autosave, replaces it.
    Ignore,
}

/// Longest `relink` folder path accepted, in bytes (the longest real path on any platform
/// openLab runs on is far shorter).
pub const MAX_FOLDER_BYTES: usize = 4096;

impl ClientMessage {
    /// The id its result will have; `None`: it gets none (`hello`, `goodbye`).
    pub fn request_id(&self) -> Option<RequestId> {
        match self {
            Self::Transport { id, .. }
            | Self::Command { id, .. }
            | Self::Undo { id }
            | Self::Redo { id }
            | Self::Request { id, .. }
            | Self::Close { id, .. }
            | Self::Panic { id }
            | Self::Hotkey { id, .. } => Some(*id),
            Self::Hello { .. } | Self::Goodbye { .. } => None,
        }
    }

    /// Checks what serde cannot: numbers that must be finite and in range, paths not empty.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Transport { action, .. } => action.validate(),
            Self::Request {
                request:
                    Request::Open { path, .. }
                    | Request::SaveAs { path }
                    | Request::InspectQlab { path }
                    | Request::ImportQlab { path, .. }
                    | Request::Relink { folder: path, .. },
                ..
            } if path.is_empty() => Err(ProtocolError::OutOfRange {
                field: "request.path",
            }),
            Self::Request {
                request:
                    Request::Open {
                        standby: Some(standby),
                        ..
                    }
                    | Request::OpenRecovery {
                        standby: Some(standby),
                        ..
                    },
                ..
            } if standby.playheads.len() > MAX_STANDBY_LISTS => Err(ProtocolError::OutOfRange {
                field: "request.standby.playheads",
            }),
            Self::Request {
                request: Request::Relink { folder, .. },
                ..
            } if folder.len() > MAX_FOLDER_BYTES => Err(ProtocolError::OutOfRange {
                field: "request.folder",
            }),
            Self::Request {
                request:
                    Request::Open { path, .. }
                    | Request::SaveAs { path }
                    | Request::InspectQlab { path }
                    | Request::ImportQlab { path, .. }
                    | Request::Relink { folder: path, .. },
                ..
            } if !is_absolute(&to_portable(path, PathStyle::host())) => {
                Err(ProtocolError::NotAbsolute {
                    field: "request.path",
                })
            }
            Self::Request {
                request:
                    Request::Waveform {
                        start,
                        end,
                        buckets,
                        ..
                    },
                ..
            } => {
                non_negative("request.start", *start)?;
                non_negative("request.end", *end)?;
                if end <= start {
                    return Err(ProtocolError::OutOfRange {
                        field: "request.end",
                    });
                }
                if !(1..=MAX_WAVEFORM_BUCKETS).contains(buckets) {
                    return Err(ProtocolError::OutOfRange {
                        field: "request.buckets",
                    });
                }
                Ok(())
            }
            Self::Request {
                request:
                    Request::SetRouteDisplay {
                        display: Some(display),
                        ..
                    },
                ..
            } if display.is_empty()
                || display.len() > crate::stage_link::MAX_TEXT_BYTES
                || display.chars().any(char::is_control) =>
            {
                Err(ProtocolError::OutOfRange {
                    field: "request.display",
                })
            }
            Self::Request {
                request: Request::SetSelection { cues },
                ..
            } if cues.len() > super::MAX_SHOWN_SELECTION
                || cues.iter().collect::<std::collections::HashSet<_>>().len() != cues.len() =>
            {
                Err(ProtocolError::OutOfRange {
                    field: "request.cues",
                })
            }
            Self::Request {
                request: Request::CueStill { have, from, .. },
                ..
            } if have.as_deref().is_some_and(|id| !crate::is_still_id(id))
                || *from as usize >= crate::MAX_STILL_BYTES
                || !(*from as usize).is_multiple_of(crate::STILL_PIECE_BYTES) =>
            {
                Err(ProtocolError::OutOfRange {
                    field: "request.from",
                })
            }
            Self::Request {
                request: Request::JoinShow { address, .. },
                ..
            } if crate::CollabAddress::parse(address).is_none() => Err(ProtocolError::OutOfRange {
                field: "request.address",
            }),
            Self::Request {
                request: Request::SetGuestRights { rights, .. },
                ..
            } if !rights.is_possible() => Err(ProtocolError::OutOfRange {
                field: "request.rights",
            }),
            Self::Request {
                request:
                    Request::AnswerGuest {
                        rights: Some(rights),
                        ..
                    },
                ..
            } if !rights.view => Err(ProtocolError::OutOfRange {
                field: "request.rights",
            }),
            Self::Request {
                request: Request::SetRemoteRights { rights },
                ..
            } if !rights.view => Err(ProtocolError::OutOfRange {
                field: "request.rights",
            }),
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::MonitorProbe { width, height, .. },
                ..
            } if !crate::video::side_ok(*width) || !crate::video::side_ok(*height) => {
                Err(ProtocolError::OutOfRange {
                    field: "request.width",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request:
                    Request::StageProbe { points, .. }
                    | Request::DisplayProbe { points, .. }
                    | Request::MonitorProbe { points, .. },
                ..
            } if points.is_empty()
                || points.len() > crate::stage_link::MAX_PROBE_POINTS
                || points
                    .iter()
                    .flatten()
                    .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)) =>
            {
                Err(ProtocolError::OutOfRange {
                    field: "request.points",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::MidiPlug { name, .. } | Request::MidiUnplug { name },
                ..
            } if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) => {
                Err(ProtocolError::OutOfRange {
                    field: "request.name",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request:
                    Request::InputPlug { name, .. }
                    | Request::InputUnplug { name }
                    | Request::InputLtc { name, .. },
                ..
            } if name.is_empty() || name.len() > 255 || name.chars().any(char::is_control) => {
                Err(ProtocolError::OutOfRange {
                    field: "request.name",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::InputPlug { channels, .. },
                ..
            } if *channels == 0 || *channels > crate::MAX_INPUT_CHANNEL => {
                Err(ProtocolError::OutOfRange {
                    field: "request.channels",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::MidiPlay { device, .. },
                ..
            } if device.is_empty()
                || device.len() > 255
                || device.chars().any(char::is_control) =>
            {
                Err(ProtocolError::OutOfRange {
                    field: "request.device",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::MidiPlay { bytes, .. },
                ..
            } if bytes.is_empty() || bytes.len() > MAX_MIDI_PLAY_BYTES => {
                Err(ProtocolError::OutOfRange {
                    field: "request.bytes",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::InputLtc { channel, .. },
                ..
            } if *channel == 0 || *channel > crate::MAX_INPUT_CHANNEL => {
                Err(ProtocolError::OutOfRange {
                    field: "request.channel",
                })
            }
            #[cfg(feature = "test-support")]
            Self::Request {
                request:
                    Request::InputLtc {
                        code: Some(code), ..
                    },
                ..
            } if code.start_frame > code.rate.max_frame() => Err(ProtocolError::OutOfRange {
                field: "request.code.start_frame",
            }),
            #[cfg(feature = "test-support")]
            Self::Request {
                request:
                    Request::InputLtc {
                        code: Some(code), ..
                    },
                ..
            } if !(0.0..=1.0).contains(&code.level) => Err(ProtocolError::OutOfRange {
                field: "request.code.level",
            }),
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::Advance { frames },
                ..
            } if *frames > MAX_ADVANCE_FRAMES => Err(ProtocolError::OutOfRange {
                field: "request.frames",
            }),
            #[cfg(feature = "test-support")]
            Self::Request {
                request: Request::DropOut { count, .. },
                ..
            } if !(1..=MAX_DROP_OUTS).contains(count) => Err(ProtocolError::OutOfRange {
                field: "request.count",
            }),
            Self::Hotkey { key, .. } if key.is_empty() || key.len() > MAX_HOTKEY_KEY => {
                Err(ProtocolError::OutOfRange {
                    field: "hotkey.key",
                })
            }
            _ => Ok(()),
        }
    }

    /// The `type` string of this message.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "hello",
            Self::Command { .. } => "command",
            Self::Transport { .. } => "transport",
            Self::Undo { .. } => "undo",
            Self::Redo { .. } => "redo",
            Self::Request { .. } => "request",
            Self::Close { .. } => "close",
            Self::Panic { .. } => "panic",
            Self::Hotkey { .. } => "hotkey",
            Self::Goodbye { .. } => "goodbye",
        }
    }
}

/// Reads one text frame from a client. Total: any input gives a message or an error, never a
/// panic. Unknown fields are ignored; an unknown `type` is [`ProtocolError::UnknownType`].
pub fn decode_client(text: &str) -> Result<ClientMessage, ProtocolError> {
    let message: ClientMessage = decode(text, CLIENT_TYPES, MAX_CLIENT_FRAME_BYTES)?;
    message.validate()?;
    Ok(message)
}

/// As [`decode_client`], with the `timing` of a `transport` action or a `hotkey`; absent: it is carried out
/// whenever its turn comes.
pub fn decode_client_timed(text: &str) -> Result<(ClientMessage, Option<Timing>), ProtocolError> {
    #[derive(Deserialize)]
    struct Timed {
        #[serde(default)]
        timing: Option<Timing>,
    }
    let message = decode_client(text)?;
    if !has_timing(&message) {
        return Ok((message, None));
    }
    let timed: Timed =
        serde_json::from_str(text).map_err(|e| ProtocolError::Malformed(e.to_string()))?;
    Ok((message, timed.timing))
}

fn has_timing(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::Transport { .. } | ClientMessage::Hotkey { .. }
    )
}

/// The request id of a frame [`decode_client`] refused, if it still has a string `type` and a
/// `u64` `id`. Only those two fields are read (the rest is skipped), so a hostile frame costs no
/// more than a decode.
pub fn request_id_of_frame(text: &str) -> Option<RequestId> {
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "type")]
        kind: Option<String>,
        id: Option<u64>,
    }
    let envelope: Envelope = serde_json::from_str(text).ok()?;
    envelope.kind?;
    envelope.id.map(RequestId)
}

/// Reads the first frame of a connection, before the token has been checked: at most
/// [`MAX_HELLO_FRAME_BYTES`], and it must be a `hello`. Anything else is refused as a bad token
/// by the server (the error here says why).
pub fn decode_hello(text: &str) -> Result<ClientMessage, ProtocolError> {
    let message: ClientMessage = decode(text, CLIENT_TYPES, MAX_HELLO_FRAME_BYTES)?;
    match message {
        ClientMessage::Hello { .. } => Ok(message),
        other => Err(ProtocolError::UnknownType(other.type_name().to_owned())),
    }
}

/// Compact JSON for the wire (what the client sends).
pub fn encode_client(message: &ClientMessage) -> Result<String, ProtocolError> {
    message.validate()?;
    encode(message, MAX_CLIENT_FRAME_BYTES)
}

#[derive(Serialize)]
struct Timed<'a> {
    #[serde(flatten)]
    message: &'a ClientMessage,
    timing: Timing,
}

/// As [`encode_client`], with the `timing` if `message` is one that has it.
pub fn encode_client_timed(
    message: &ClientMessage,
    timing: Option<Timing>,
) -> Result<String, ProtocolError> {
    let Some(timing) = timing.filter(|_| has_timing(message)) else {
        return encode_client(message);
    };
    message.validate()?;
    encode(&Timed { message, timing }, MAX_CLIENT_FRAME_BYTES)
}

/// The golden-fixture form of [`encode_client_timed`].
pub fn encode_client_timed_pretty(
    message: &ClientMessage,
    timing: Timing,
) -> Result<String, ProtocolError> {
    message.validate()?;
    encode_pretty(&Timed { message, timing })
}

/// The golden-fixture form: pretty, with a trailing newline.
pub fn encode_client_pretty(message: &ClientMessage) -> Result<String, ProtocolError> {
    message.validate()?;
    encode_pretty(message)
}
