// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue engine's states, problems, warnings and changes as they appear on the wire. They
//! mirror the engine's own types (which are not `Serialize`, so the protocol can stay stable
//! while the engine changes), with times in seconds and ids as the model's.

use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::cue::MediaRef;
use crate::cue_engine::{
    Action, AuditionLimit, BrokenReason, CueEngine, CueProblem, CueState, EngineWarning,
    GoIgnoredReason, PreviewIgnoredReason, SampleTime,
};
use crate::effects::Medium;
use crate::model::{CueId, CueListId, EffectId, NetworkPatchId, PatchId, StageId};
use crate::settings::PatchResolution;

/// The most a reason, device name or font name in a cue's problem takes as JSON (escapes
/// counted, quotes not): longer text is cut ([`cut_text`]), so what a snapshot says about each
/// cue is bounded (`MAX_WORKSPACE_WEIGHT`).
pub const MAX_PROBLEM_TEXT: usize = 256;

/// As [`MAX_PROBLEM_TEXT`], for a notice's message and device name ([`WireWarning::notice`]).
pub const MAX_NOTICE_TEXT: usize = 1024;

/// The most sound tracks of a movie a Video cue's lengths list ([`CueMediaDuration`]).
pub const MAX_AUDIO_TRACKS: usize = 16;

/// What `c` takes in a JSON string.
fn escaped_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// `text` as sent: whole when it takes at most `limit` bytes as JSON (escapes counted, quotes
/// not), else its longest start that does with an ellipsis after it.
pub fn cut_text(text: &str, limit: usize) -> String {
    cut_string(text.to_owned(), limit)
}

/// [`cut_text`] of text already owned (kept as it is when it fits).
fn cut_string(mut text: String, limit: usize) -> String {
    let whole = text
        .chars()
        .fold(0usize, |n, c| n.saturating_add(escaped_len(c)));
    if whole <= limit {
        return text;
    }
    const MORE: char = '\u{2026}';
    let room = limit.saturating_sub(MORE.len_utf8());
    let mut used = 0usize;
    let mut end = 0;
    for (at, c) in text.char_indices() {
        used = used.saturating_add(escaped_len(c));
        if used > room {
            break;
        }
        end = at + c.len_utf8();
    }
    // `end` follows a character, so this always cuts.
    if text.is_char_boundary(end) {
        text.truncate(end);
    }
    text.push(MORE);
    text
}

fn problem_text(text: &str) -> String {
    cut_text(text, MAX_PROBLEM_TEXT)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireCueState {
    Idle,
    Loaded,
    PreWaiting,
    Running,
    Paused,
    PostWaiting,
    Fading,
    Stopping,
    Broken,
}

impl From<CueState> for WireCueState {
    fn from(state: CueState) -> Self {
        match state {
            CueState::Idle => Self::Idle,
            CueState::Loaded => Self::Loaded,
            CueState::PreWaiting => Self::PreWaiting,
            CueState::Running => Self::Running,
            CueState::Paused => Self::Paused,
            CueState::PostWaiting => Self::PostWaiting,
            CueState::Fading => Self::Fading,
            CueState::Stopping => Self::Stopping,
            CueState::Broken => Self::Broken,
        }
    }
}

/// Why a cue broke while it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireBrokenReason {
    VoiceRejected,
    StreamFailed,
    DeviceLost,
    DecodeFailed,
}

impl From<BrokenReason> for WireBrokenReason {
    fn from(reason: BrokenReason) -> Self {
        match reason {
            BrokenReason::VoiceRejected => Self::VoiceRejected,
            BrokenReason::StreamFailed => Self::StreamFailed,
            BrokenReason::DeviceLost => Self::DeviceLost,
            BrokenReason::DecodeFailed => Self::DecodeFailed,
        }
    }
}

/// Where a patch can play now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireResolution {
    Mapped {
        device: String,
        channels: Vec<u32>,
    },
    Unmapped,
    DeviceMissing {
        device: String,
        /// Why a listed device does not play the patch (it cannot run at the show's rate, its
        /// open failed, too many devices are open); absent while it is not listed or still
        /// opening.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ChannelsMissing {
        device: String,
        needed: u32,
        available: u32,
    },
    OutputCountMismatch {
        mapped: u64,
        outputs: u64,
    },
}

impl WireResolution {
    /// `resolution` as sent, with the reason a listed device cannot play when there is one.
    pub fn with_reason(resolution: &PatchResolution, reason: Option<&String>) -> Self {
        let mut wire = Self::from(resolution);
        if let Self::DeviceMissing { reason: r, .. } = &mut wire {
            *r = reason.cloned();
        }
        wire
    }
}

impl From<&PatchResolution> for WireResolution {
    fn from(resolution: &PatchResolution) -> Self {
        match resolution {
            PatchResolution::Mapped { device, channels } => Self::Mapped {
                device: device.clone(),
                channels: channels.clone(),
            },
            PatchResolution::Unmapped => Self::Unmapped,
            PatchResolution::DeviceMissing { device } => Self::DeviceMissing {
                device: device.clone(),
                reason: None,
            },
            PatchResolution::ChannelsMissing {
                device,
                needed,
                available,
            } => Self::ChannelsMissing {
                device: device.clone(),
                needed: *needed,
                available: *available,
            },
            PatchResolution::OutputCountMismatch { mapped, outputs } => Self::OutputCountMismatch {
                mapped: *mapped as u64,
                outputs: *outputs as u64,
            },
        }
    }
}

/// A static problem that makes a cue broken (CUE-06). The UI localises from the variant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireProblem {
    NoTarget,
    TargetMissing {
        target: CueId,
    },
    TargetSelf,
    TargetWrongKind {
        target: CueId,
    },
    NothingToFade,
    /// A Fade cue has an effect ticked, or a number of one, that its target does not have:
    /// `effect` is its id, in the lists of effects of their sound or (`list`) their picture.
    /// Absent: sound.
    EffectMissing {
        #[serde(default, skip_serializing_if = "Medium::is_sound")]
        list: Medium,
        effect: EffectId,
    },
    PathTooShort,
    NoMedia,
    MediaMissing {
        media: MediaRef,
    },
    MediaUnsupported {
        media: MediaRef,
        reason: String,
    },
    PatchMissing {
        patch: PatchId,
    },
    DeviceUnavailable {
        patch: PatchId,
        resolution: WireResolution,
    },
    NetworkPatchMissing {
        patch: NetworkPatchId,
    },
    NetworkHostInvalid {
        patch: NetworkPatchId,
        reason: String,
    },
    NetworkMessageInvalid {
        reason: String,
    },
    /// The message of a Network cue on a text or hex patch cannot be sent.
    NetworkTextInvalid {
        problem: crate::NetworkTextProblem,
    },
    /// A MIDI cue with no MIDI patch.
    MidiPatchUnset,
    /// A MIDI cue's patch is not in the workspace.
    MidiPatchMissing {
        patch: crate::model::MidiPatchId,
    },
    /// A MIDI cue's patch has no device (`device` absent) or its device is not connected.
    MidiDeviceMissing {
        patch: crate::model::MidiPatchId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
    /// A MIDI cue's SysEx message cannot be sent.
    MidiSysexInvalid {
        problem: crate::midi::SysExProblem,
    },
    SlicesUnplayable {
        reason: String,
    },
    /// Every slice inside the cue's trims is skipped: no part of its file plays.
    NothingPlays,
    /// The cue is set to continue right inside a Timeline group, where nothing follows it. It
    /// still plays.
    ContinueInTimeline,
    ShorterThanCrossfade,
    StartedBroken,
    /// A Text cue's font is not on this machine.
    MissingFont {
        font: String,
    },
    /// A Text cue's picture would be beyond what a stage plays.
    InvalidSize,
    /// A Video cue whose stage is "none".
    NoStage,
    /// A Video cue's stage is not in the workspace.
    StageMissing {
        stage: StageId,
    },
    /// A Video cue whose file has sound has its output patch set to "none".
    NoPatch,
    /// A Timecode cue with no output channel chosen (channel 0).
    NoChannel,
    /// A Timecode cue's output channel is beyond its patch's outputs.
    ChannelMissing {
        patch: PatchId,
        channel: u16,
    },
    /// A Mic cue with no audio input patch.
    NoInputPatch,
    /// A Mic cue's input patch is not in the workspace.
    InputPatchMissing {
        patch: crate::model::InputPatchId,
    },
    /// A Mic cue's input patch cannot be read now (`resolution` is never `available`).
    InputUnavailable {
        patch: crate::model::InputPatchId,
        resolution: crate::mic::InputResolution,
    },
    /// A Mic cue takes input channels its input patch's device does not have.
    InputChannelsMissing {
        patch: crate::model::InputPatchId,
        needed: u16,
        available: u16,
    },
    /// A Target cue with no new target set.
    NoNewTarget,
    /// A Target cue's new target is not in the workspace.
    NewTargetMissing {
        target: CueId,
    },
    /// A Target cue's new target is one its target cannot act on, or its target itself.
    NewTargetWrongKind {
        target: CueId,
    },
    /// A Target cue's new target has no number.
    NewTargetUnnumbered {
        target: CueId,
    },
}

impl WireProblem {
    /// Whether the cue plays in spite of it ([`CueProblem::lets_play`]).
    pub fn lets_play(&self) -> bool {
        matches!(self, Self::ContinueInTimeline)
    }
}

impl From<&CueProblem> for WireProblem {
    fn from(problem: &CueProblem) -> Self {
        match problem {
            CueProblem::NoTarget => Self::NoTarget,
            CueProblem::TargetMissing { target } => Self::TargetMissing { target: *target },
            CueProblem::TargetSelf => Self::TargetSelf,
            CueProblem::TargetWrongKind { target } => Self::TargetWrongKind { target: *target },
            CueProblem::NoNewTarget => Self::NoNewTarget,
            CueProblem::NewTargetMissing { target } => Self::NewTargetMissing { target: *target },
            CueProblem::NewTargetWrongKind { target } => {
                Self::NewTargetWrongKind { target: *target }
            }
            CueProblem::NewTargetUnnumbered { target } => {
                Self::NewTargetUnnumbered { target: *target }
            }
            CueProblem::NothingToFade => Self::NothingToFade,
            CueProblem::EffectMissing { list, effect } => Self::EffectMissing {
                list: *list,
                effect: *effect,
            },
            CueProblem::PathTooShort => Self::PathTooShort,
            CueProblem::NoMedia => Self::NoMedia,
            CueProblem::MediaMissing { media } => Self::MediaMissing {
                media: media.clone(),
            },
            CueProblem::MediaUnsupported { media, reason } => Self::MediaUnsupported {
                media: media.clone(),
                reason: problem_text(reason),
            },
            CueProblem::NoPatch => Self::NoPatch,
            CueProblem::NoChannel => Self::NoChannel,
            CueProblem::ChannelMissing { patch, channel } => Self::ChannelMissing {
                patch: *patch,
                channel: *channel,
            },
            CueProblem::PatchMissing { patch } => Self::PatchMissing { patch: *patch },
            CueProblem::DeviceUnavailable { patch, resolution } => Self::DeviceUnavailable {
                patch: *patch,
                resolution: problem_resolution(resolution),
            },
            CueProblem::NetworkPatchMissing { patch } => {
                Self::NetworkPatchMissing { patch: *patch }
            }
            CueProblem::NetworkHostInvalid { patch, reason } => Self::NetworkHostInvalid {
                patch: *patch,
                reason: problem_text(reason),
            },
            CueProblem::NetworkMessageInvalid { reason } => Self::NetworkMessageInvalid {
                reason: problem_text(reason),
            },
            CueProblem::NetworkTextInvalid { problem } => {
                Self::NetworkTextInvalid { problem: *problem }
            }
            CueProblem::MidiPatchUnset => Self::MidiPatchUnset,
            CueProblem::MidiPatchMissing { patch } => Self::MidiPatchMissing { patch: *patch },
            CueProblem::MidiDeviceMissing { patch, device } => Self::MidiDeviceMissing {
                patch: *patch,
                device: device.as_deref().map(problem_text),
            },
            CueProblem::MidiSysexInvalid { problem } => {
                Self::MidiSysexInvalid { problem: *problem }
            }
            CueProblem::SlicesUnplayable { reason } => Self::SlicesUnplayable {
                reason: problem_text(reason),
            },
            CueProblem::NothingPlays => Self::NothingPlays,
            CueProblem::ContinueInTimeline => Self::ContinueInTimeline,
            CueProblem::ShorterThanCrossfade => Self::ShorterThanCrossfade,
            CueProblem::StartedBroken => Self::StartedBroken,
            CueProblem::MissingFont { font } => Self::MissingFont {
                font: problem_text(font),
            },
            CueProblem::InvalidSize => Self::InvalidSize,
            CueProblem::NoStage => Self::NoStage,
            CueProblem::StageMissing { stage } => Self::StageMissing { stage: *stage },
            CueProblem::NoInputPatch => Self::NoInputPatch,
            CueProblem::InputPatchMissing { patch } => Self::InputPatchMissing { patch: *patch },
            CueProblem::InputUnavailable { patch, resolution } => Self::InputUnavailable {
                patch: *patch,
                resolution: input_resolution(resolution),
            },
            CueProblem::InputChannelsMissing {
                patch,
                needed,
                available,
            } => Self::InputChannelsMissing {
                patch: *patch,
                needed: *needed,
                available: *available,
            },
        }
    }
}

/// A patch's resolution as a cue's problem says it: its device name cut ([`MAX_PROBLEM_TEXT`]).
/// A patch that plays (`mapped`) is never a problem, so its channel list is never sent here.
/// An input patch's resolution as sent, its device name and reason cut to the problem length.
fn input_resolution(resolution: &crate::mic::InputResolution) -> crate::mic::InputResolution {
    use crate::mic::InputResolution as R;
    match resolution {
        R::Available { device, channels } => R::Available {
            device: problem_text(device),
            channels: *channels,
        },
        R::NoDevice => R::NoDevice,
        R::DeviceMissing { device } => R::DeviceMissing {
            device: problem_text(device),
        },
        R::PermissionDenied { device } => R::PermissionDenied {
            device: problem_text(device),
        },
        R::Unusable { device, reason } => R::Unusable {
            device: problem_text(device),
            reason: problem_text(reason),
        },
    }
}

fn problem_resolution(resolution: &PatchResolution) -> WireResolution {
    let mut wire = WireResolution::from(resolution);
    if let WireResolution::Mapped { device, .. }
    | WireResolution::DeviceMissing { device, .. }
    | WireResolution::ChannelsMissing { device, .. } = &mut wire
    {
        *device = problem_text(device);
    }
    wire
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireGoIgnored {
    DoubleGo,
    NoCue,
    UnknownList,
    ChainLimit,
}

impl From<GoIgnoredReason> for WireGoIgnored {
    fn from(reason: GoIgnoredReason) -> Self {
        match reason {
            GoIgnoredReason::DoubleGo => Self::DoubleGo,
            GoIgnoredReason::NoCue => Self::NoCue,
            GoIgnoredReason::UnknownList => Self::UnknownList,
            GoIgnoredReason::ChainLimit => Self::ChainLimit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirePreviewIgnored {
    NotAudio,
    AlreadyPreviewing,
    Disarmed,
    NothingToPreview,
}

impl From<PreviewIgnoredReason> for WirePreviewIgnored {
    fn from(reason: PreviewIgnoredReason) -> Self {
        match reason {
            PreviewIgnoredReason::NotAudio => Self::NotAudio,
            PreviewIgnoredReason::AlreadyPreviewing => Self::AlreadyPreviewing,
            PreviewIgnoredReason::Disarmed => Self::Disarmed,
            PreviewIgnoredReason::NothingToPreview => Self::NothingToPreview,
        }
    }
}

/// Something the operator should hear about; never stops the show. Mirrors the cue engine's
/// `EngineWarning` and adds what only the binary knows (`notice`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireWarning {
    UnknownList {
        list: CueListId,
    },
    UnknownCue {
        cue: CueId,
    },
    NotInList {
        list: CueListId,
        cue: CueId,
    },
    NumberNotFound {
        list: CueListId,
        number: String,
    },
    CueBroken {
        cue: CueId,
    },
    TriggerIgnored {
        cue: CueId,
        state: WireCueState,
    },
    LoadIgnored {
        cue: CueId,
    },
    /// `late_ms` milliseconds after its deadline, rounded down.
    LateStart {
        cue: CueId,
        late_ms: u64,
    },
    ChainLimit {
        cue: CueId,
        limit: u64,
    },
    NoTarget {
        cue: CueId,
    },
    TargetMissing {
        cue: CueId,
        target: CueId,
    },
    TargetWrongKind {
        cue: CueId,
        target: CueId,
    },
    TargetNotRunning {
        cue: CueId,
        target: CueId,
    },
    PreviewIgnored {
        cue: CueId,
        reason: WirePreviewIgnored,
    },
    PreviewFailed {
        cue: CueId,
        reason: WireBrokenReason,
    },
    DevampIgnored {
        cue: CueId,
    },
    GoIgnored {
        list: CueListId,
        reason: WireGoIgnored,
    },
    /// From the binary: file repairs on load, damaged media, a failed autosave, device problems.
    /// `code` is a stable snake_case key the UI can localise; `message` is English for logs.
    Notice {
        code: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cue: Option<CueId>,
        /// The audio device a device notice is about, by the name the system gives it: lets a
        /// client list one entry per device and name it in its own words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
        /// The output patch a patch notice is about (a patch's device missing or unusable, no
        /// device, too few channels, routing past the device, no mixer patch), so a client can
        /// name it and the pre-show check can leave out a patch no cue uses.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<PatchId>,
        /// How often it happened, for a notice about something that repeats (an output
        /// device's dropouts so far, a cue's underruns since its previous notice).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u64>,
    },
}

impl WireWarning {
    /// A notice from the binary, about `cue` when given; its message is cut to
    /// [`MAX_NOTICE_TEXT`], so the notices a snapshot lists are bounded.
    pub fn notice(code: &str, message: String, cue: Option<CueId>) -> Self {
        Self::Notice {
            code: code.to_owned(),
            message: cut_string(message, MAX_NOTICE_TEXT),
            cue,
            device: None,
            patch: None,
            count: None,
        }
    }

    /// A notice about the audio device named `device`, its name cut as the message is.
    pub fn device_notice(code: &str, message: String, device: &str) -> Self {
        let mut notice = Self::notice(code, message, None);
        if let Self::Notice { device: d, .. } = &mut notice {
            *d = Some(cut_text(device, MAX_NOTICE_TEXT));
        }
        notice
    }

    /// `rate` is the device sample rate, to turn a late start in samples into time.
    pub fn from_engine(warning: &EngineWarning, rate: NonZeroU32) -> Self {
        match warning {
            EngineWarning::UnknownList { list } => Self::UnknownList { list: *list },
            EngineWarning::UnknownCue { cue } => Self::UnknownCue { cue: *cue },
            EngineWarning::NotInList { list, cue } => Self::NotInList {
                list: *list,
                cue: *cue,
            },
            EngineWarning::NumberNotFound { list, number } => Self::NumberNotFound {
                list: *list,
                number: number.clone(),
            },
            EngineWarning::CueBroken { cue } => Self::CueBroken { cue: *cue },
            EngineWarning::TriggerIgnored { cue, state } => Self::TriggerIgnored {
                cue: *cue,
                state: (*state).into(),
            },
            EngineWarning::LoadIgnored { cue } => Self::LoadIgnored { cue: *cue },
            EngineWarning::LateStart { cue, late_by } => Self::LateStart {
                cue: *cue,
                late_ms: millis(*late_by, rate),
            },
            EngineWarning::ChainLimit { cue, limit } => Self::ChainLimit {
                cue: *cue,
                limit: *limit as u64,
            },
            EngineWarning::NoTarget { cue } => Self::NoTarget { cue: *cue },
            EngineWarning::TargetMissing { cue, target } => Self::TargetMissing {
                cue: *cue,
                target: *target,
            },
            EngineWarning::TargetWrongKind { cue, target } => Self::TargetWrongKind {
                cue: *cue,
                target: *target,
            },
            EngineWarning::TargetNotRunning { cue, target } => Self::TargetNotRunning {
                cue: *cue,
                target: *target,
            },
            EngineWarning::PreviewIgnored { cue, reason } => Self::PreviewIgnored {
                cue: *cue,
                reason: (*reason).into(),
            },
            EngineWarning::PreviewFailed { cue, reason } => Self::PreviewFailed {
                cue: *cue,
                reason: (*reason).into(),
            },
            EngineWarning::DevampIgnored { cue } => Self::DevampIgnored { cue: *cue },
            EngineWarning::AuditionInShow { cue, by } => Self::notice(
                "audition_in_show",
                match by {
                    None => "not auditioned: it is playing in the show",
                    Some(_) => "an auditioned cue left it as it is: it is playing in the show",
                }
                .to_owned(),
                Some(*cue),
            ),
            EngineWarning::AuditionOutputUnusable { cue, problem } => {
                let mut notice = Self::notice(
                    "audition_output_unusable",
                    format!("not auditioned, and not sent to the show's output: {problem}"),
                    Some(*cue),
                );
                if let (
                    Self::Notice { patch, .. },
                    CueProblem::PatchMissing { patch: on }
                    | CueProblem::DeviceUnavailable { patch: on, .. }
                    | CueProblem::ChannelMissing { patch: on, .. },
                ) = (&mut notice, problem)
                {
                    *patch = Some(*on);
                }
                notice
            }
            EngineWarning::AuditionFailed { cue, reason } => Self::notice(
                "audition_failed",
                match reason {
                    BrokenReason::VoiceRejected => "its audition ended: its sound could not start",
                    BrokenReason::StreamFailed => "its audition ended: its file could not be read",
                    BrokenReason::DeviceLost => "its audition ended: its audio device was lost",
                    BrokenReason::DecodeFailed => {
                        "its audition ended: its picture could not be shown"
                    }
                }
                .to_owned(),
                Some(*cue),
            ),
            EngineWarning::AuditionRefused { cue, why } => Self::notice(
                match why {
                    AuditionLimit::Card => "audition_overloaded",
                    AuditionLimit::Window | AuditionLimit::Room => "audition_failed",
                },
                match why {
                    AuditionLimit::Card => {
                        "its audition was ended: the graphics card cannot keep up with the show \
                         and its picture beside it"
                    }
                    AuditionLimit::Window => {
                        "not auditioned: its window cannot be opened, as the video output for \
                         auditions is not running"
                    }
                    AuditionLimit::Room => {
                        "not auditioned: too many cues are being auditioned at once"
                    }
                }
                .to_owned(),
                Some(*cue),
            ),
        }
    }
}

fn millis(samples: SampleTime, rate: NonZeroU32) -> u64 {
    // u128 so a huge sample count cannot overflow the multiplication.
    u64::try_from(u128::from(samples) * 1000 / u128::from(rate.get())).unwrap_or(u64::MAX)
}

/// Whose action moved a playhead, as the computer that is told knows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mover {
    /// Somebody at this computer; at the show computer its consoles too.
    You,
    /// Another person, by their number in [`PersonSelection::person`](super::PersonSelection).
    Person(u64),
}

/// The side of a playlist's crossfade a cue is marked with. The arriving cue only plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireCrossfade {
    Out,
}

/// One change to what the operator sees of the running show, event-driven. Carried by
/// `runtime { seq, changes }`; applied in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeChange {
    /// `reason` is set when `state` is `broken` because of a run-time failure (not for static
    /// problems, which come as `problems`), and `device_lost` when `state` is `paused` because
    /// the cue's output device was lost while it played (nothing to resume).
    CueState {
        cue: CueId,
        state: WireCueState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<WireBrokenReason>,
        /// The cue's effects still sound after it ended (a reverb dying away), whatever its state
        /// is now. Absent: false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tailing: bool,
        /// `out`: the cue is falling in its playlist's crossfade, whatever its state. Absent: it
        /// is not.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crossfade: Option<WireCrossfade>,
    },
    /// The cue's full list of static problems; empty when it has none.
    Problems {
        cue: CueId,
        problems: Vec<WireProblem>,
    },
    /// A group gained or lost a descendant with static problems: why the group shows as broken
    /// (QLab 5), although it has no problems of its own and still starts.
    GroupWarning {
        group: CueId,
        warning: bool,
    },
    /// The standing-by cue of a list; `null` = past the end or an empty list.
    Playhead {
        list: CueListId,
        cue: Option<CueId>,
        /// The number of this change: higher than any before it in the workspace. A GO has one
        /// also where it leaves the playhead (`go_seen`).
        rev: u64,
        /// The operator moved it (or a GoTo cue of the list the operator is on), so this is now
        /// the active list, the one a console's GO acts on. Absent: `false`, the active list
        /// stays the one it was.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        active: bool,
        /// Whose action moved it, a GO included (NET-06): an operator may not have seen another
        /// person's move. Absent: nobody's (an edit, a GoTo cue or timecode in its own time).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Mover>,
    },
    /// The cue started or stopped being previewed. `fading` (absent: false): a panic is fading it
    /// out, so it still sounds and can be previewed afresh.
    Preview {
        cue: CueId,
        active: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fading: bool,
    },
    /// The cue was started for the first time since it was last reset (`played` true), or a
    /// reset (of the cue, a group around it, or Reset All) undid that: while played, a cue
    /// with a second colour shows it.
    Played {
        cue: CueId,
        played: bool,
    },
    /// The child a Playlist group plays next changed (`cue`; `null`: none), which the cue list
    /// marks on the group's box.
    PlaylistNext {
        group: CueId,
        cue: Option<CueId>,
    },
    /// Double-GO protection began (`active` true: a GO now is ignored) or ended.
    GoProtection {
        active: bool,
    },
    Warning {
        warning: WireWarning,
    },
    /// An audio cue's media lengths changed (a probe answered, the file went missing or was
    /// relinked, its trims or slices were edited, the cue went away): all fields absent = not
    /// known now.
    MediaDuration(CueMediaDuration),
    /// What a group or a playlist's child shows changed (an edit, undo or redo, a file's
    /// length arriving, a cue found broken or armed); not sent for what stayed as it was.
    ShownTimes(CueShownTimes),
    /// What a cue list following incoming timecode reads now (TRG-04; the Timecode Status
    /// window, QLab 5 manual p. 167): sent when it starts or stops following, as its state or
    /// problem changes, and at each new frame it reads while the code runs.
    TimecodeInput(TimecodeInputStatus),
    /// The cue started or stopped running or previewing on the audition outputs (PB-09). Its
    /// state and preview come as `cue_state` and `preview` as for any cue; this says it is not
    /// in the show.
    Auditioning {
        cue: CueId,
        active: bool,
    },
}

/// A cue list's incoming timecode, as the apps show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimecodeInputStatus {
    pub list: CueListId,
    pub state: TimecodeInputState,
    /// The frame now, an index at the list's format's labels; absent while waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u32>,
    /// Seconds of freewheel left; absent unless freewheeling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freewheel_left: Option<f64>,
    /// The labels the stream says it has, when it says (MTC's rate bits; LTC's drop-frame
    /// flag and frame length); absent: not known. Another than the list's is a mismatch:
    /// the list still follows its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_seen: Option<crate::TimecodeFormat>,
    /// Why no code locks now; absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<TimecodeInputProblem>,
}

/// What a following list is doing with its code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimecodeInputState {
    /// It no longer follows (sync off, no source, the list gone): the last message for it.
    Off,
    /// No code, or not locked yet ("not synced").
    Waiting,
    Running,
    /// The code dropped out; the list rides through for `freewheel_left`.
    Freewheel,
}

/// Why a following list reads no code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimecodeInputProblem {
    /// Its input patch, audio device or MIDI device is not there or cannot be read.
    SourceMissing,
    /// The input carries sound but no frame of code reads (noise, another signal).
    Unreadable,
    /// The code runs backwards.
    Backwards,
}

/// What an audio cue's file gives it to play, in seconds rounded down to the millisecond
/// (the cue list's Duration column, CL-02). Derived from the media probe and the cue's
/// trims, never saved. Each field is absent when it is not known: the file is not probed yet,
/// is missing or cannot be played (then all three), or its trims and slices cannot be played
/// (`trimmed` and `duration`). QLab 5 counts a cue's duration as the time its action takes
/// (manual pp. 94-95, 124), so `duration` counts every slice's plays and is absent when a slice
/// loops until devamped; `trimmed` is one pass from the in to the out point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueMediaDuration {
    pub cue: CueId,
    /// The whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<f64>,
    /// From the start trim to the end trim, each slice once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trimmed: Option<f64>,
    /// The cue's action: `trimmed` with every slice's play count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// How many channels the probed file has (1 to [`crate::MAX_CHANNELS`]): the rows of the
    /// routing matrix (AUD-06). Absent with the lengths: not probed, missing or unplayable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    /// A Video cue's file as its probe read it: a video's codec, pixel size, frame rate and
    /// length, or a still's format and pixel size (`video_probe::ProbeReport`, only `video` or
    /// `still`). Absent for an Audio cue, and with the lengths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<crate::video_probe::ProbeReport>,
    /// An Audio cue's file as its probe read it: codec, channels and sample rate. Absent for a
    /// Video cue, with the lengths, and when the probe did not read the codec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_file: Option<AudioFileFormat>,
    /// The audio tracks of a Video cue's movie, in file order (VID-06). Empty (absent) for a
    /// movie without sound, a still and an Audio cue: the cue then has no sound, no levels to
    /// show and no need of an output patch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<AudioTrackFormat>,
    /// Which of `audio_tracks` the cue plays, from 0: its stored `audio_track`, or 0 when the
    /// file has no such track (a `audio_track_missing` warning says so). `channels` is that
    /// track's. Absent with `audio_tracks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_track: Option<u32>,
}

/// What the cue list shows for a group, and for the child of a playlist, in seconds rounded
/// down to the millisecond. Worked out by the engine for display, never saved; playback does
/// not go by it. Both absent: the cue has nothing of its own to show any more (a group's cell
/// is then blank, and a cue's Post-Wait is its own).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueShownTimes {
    pub cue: CueId,
    /// A group's length. Absent: it has none (start first, random; its cell is blank). Zero:
    /// it is empty, or a playlist holds a child whose length is unknown or endless.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    /// Of a playlist's child only, shown for its Post-Wait, which is not edited there: the time
    /// from its start to the next child's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_wait: Option<f64>,
}

/// An Audio cue's file as its probe read it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFileFormat {
    /// The codec's short name: `pcm`, `pcm_float`, `flac`, `alac`, `aac`, `mp1`, `mp2`, `mp3`,
    /// `vorbis`, `opus` or `other`.
    pub codec: String,
    pub channels: u16,
    pub sample_rate: u32,
}

/// One audio track of a movie as its probe read it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrackFormat {
    /// The four-character code of its sample format (`mp4a`: AAC; `lpcm`, `sowt`, `twos`,
    /// `in24`, `fl32`: PCM; `alac`), at most 4 characters of printable ASCII.
    pub codec: String,
    pub channels: u16,
    pub sample_rate: u32,
}

/// The side of its playlist's crossfade `cue` is marked with.
fn out_of(engine: &CueEngine, cue: CueId) -> Option<WireCrossfade> {
    (engine.is_crossfading_out(cue)).then_some(WireCrossfade::Out)
}

impl RuntimeChange {
    /// The change an engine action stands for, or `None` for actions that are for the mixer
    /// (voices, ramps) or the model (`SetArmed`). Call it after `handle` with the engine that
    /// returned the actions: a `StateChanged` takes its `reason` from
    /// `CueEngine::state_reason`, which is `None` for a cue broken by static problems (those
    /// come as `problems`) and for a cue that has been reset since.
    pub fn from_action(action: &Action, engine: &CueEngine) -> Option<Self> {
        let rate = engine.config().sample_rate();
        Some(match action {
            // One state is drawn for a cue, its audition's or the show's; each change is told as
            // the one that is drawn, which may repeat it.
            Action::StateChanged { cue, state, .. }
            | Action::AuditionStateChanged { cue, state, .. } => {
                let audition = matches!(action, Action::AuditionStateChanged { .. });
                let state = if audition == engine.shows_audition(*cue) {
                    *state
                } else {
                    engine.shown_state(*cue)
                };
                Self::CueState {
                    cue: *cue,
                    state: state.into(),
                    reason: engine.state_reason(*cue, state).map(Into::into),
                    tailing: engine.is_tailing(*cue),
                    crossfade: out_of(engine, *cue),
                }
            }
            // Sent with the state the cue has, which has not changed.
            Action::TailChanged { cue, tailing, .. } => {
                let state = engine.shown_state(*cue);
                Self::CueState {
                    cue: *cue,
                    state: state.into(),
                    reason: engine.state_reason(*cue, state).map(Into::into),
                    tailing: *tailing,
                    crossfade: out_of(engine, *cue),
                }
            }
            Action::CrossfadeChanged { cue, .. } => {
                let state = engine.shown_state(*cue);
                Self::CueState {
                    cue: *cue,
                    state: state.into(),
                    reason: engine.state_reason(*cue, state).map(Into::into),
                    tailing: engine.is_tailing(*cue),
                    crossfade: out_of(engine, *cue),
                }
            }
            Action::PlayheadChanged { list, cue, rev } => Self::Playhead {
                list: *list,
                cue: *cue,
                rev: *rev,
                active: false,
                by: None,
            },
            Action::GoIgnored { list, reason } => Self::Warning {
                warning: WireWarning::GoIgnored {
                    list: *list,
                    reason: (*reason).into(),
                },
            },
            Action::PreviewChanged { cue, active, .. } => Self::Preview {
                cue: *cue,
                active: *active,
                fading: false,
            },
            Action::PreviewFading { cue, .. } => Self::Preview {
                cue: *cue,
                active: true,
                fading: true,
            },
            Action::ProblemsChanged { cue, problems } => Self::Problems {
                cue: *cue,
                problems: problems.iter().map(WireProblem::from).collect(),
            },
            Action::GroupWarningChanged { group, warning } => Self::GroupWarning {
                group: *group,
                warning: *warning,
            },
            Action::GoProtection { active } => Self::GoProtection { active: *active },
            Action::PlayedChanged { cue, played } => Self::Played {
                cue: *cue,
                played: *played,
            },
            Action::PlaylistNextChanged { group, next } => Self::PlaylistNext {
                group: *group,
                cue: *next,
            },
            Action::AuditionChanged { cue, active, .. } => Self::Auditioning {
                cue: *cue,
                active: *active,
            },
            Action::Warning(warning) => Self::Warning {
                warning: WireWarning::from_engine(warning, rate),
            },
            Action::Went { .. }
            | Action::LoadVoice { .. }
            | Action::LoadVoiceAt { .. }
            | Action::SeekVoice { .. }
            | Action::RelocateVoice { .. }
            | Action::SetSpeed { .. }
            | Action::UnloadVoice { .. }
            | Action::StartVoice { .. }
            | Action::StopVoice { .. }
            | Action::PauseVoice { .. }
            | Action::ResumeVoice { .. }
            | Action::Ramp { .. }
            | Action::PatchRamp { .. }
            | Action::Picture { .. }
            | Action::SetEffects { .. }
            | Action::SwitchEffect { .. }
            | Action::DevampVoice { .. }
            | Action::DuckVoice { .. }
            | Action::CrossVoice { .. }
            | Action::SetArmed { .. }
            | Action::SetListArmed { .. }
            | Action::PreviewStart { .. }
            | Action::PreviewStop { .. }
            | Action::Audition { .. }
            | Action::SendNetwork { .. }
            | Action::SendMidi { .. } => return None,
        })
    }
}
