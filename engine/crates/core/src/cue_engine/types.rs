// SPDX-License-Identifier: GPL-3.0-or-later

//! What goes into and comes out of the cue engine.

use std::num::NonZeroU32;

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::audition::AuditionOutputs;
use crate::cue::{FadeCurve, FadeSpec, MediaRef};
use crate::effects::Medium;
use crate::fade_curve::RampCurve;
use crate::mic::InputResolution;
use crate::model::{CueId, CueListId, NetworkPatchId, PatchId, StageId};
use crate::settings::PatchResolution;

use super::level::LevelParam;
use super::time::SampleTime;

/// Highest device rate the engine accepts (the mixer's limit).
pub const MAX_SAMPLE_RATE: u32 = 384_000;

/// Engine settings that come from the machine, not the show file. Built with [`EngineConfig::new`],
/// which checks them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineConfig {
    pub(super) sample_rate: NonZeroU32,
    pub(super) lookahead: SampleTime,
    pub(super) seed: u64,
    pub(super) heads_from: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EngineConfigError {
    #[error("sample rate {0} Hz is outside 1 to {MAX_SAMPLE_RATE} Hz")]
    SampleRate(u32),
    #[error("lookahead of {lookahead} samples is longer than one second ({max} samples)")]
    Lookahead {
        lookahead: SampleTime,
        max: SampleTime,
    },
}

impl EngineConfig {
    /// `sample_rate` is the audio device rate (1 to [`MAX_SAMPLE_RATE`] Hz); every show time is
    /// converted at it.
    ///
    /// `lookahead` is how far ahead of `now` a call commits deadlines: those in
    /// `now .. now + lookahead` (end excluded; lookahead 0 = only `now` and earlier). So their
    /// commands carry their exact sample even though the control loop wakes with jitter. The
    /// control loop sets it to one block (the mixer must never hold voice starts beyond the next
    /// block) and calls [`Input::Tick`] when [`CueEngine::is_due`](super::CueEngine::is_due). At
    /// most one second of samples.
    ///
    /// `seed` seeds the engine's random choices (random groups, shuffled playlists), so the same
    /// seed and inputs always give the same show. Tests pass a fixed seed; the engine binary
    /// passes fresh entropy each run.
    pub fn new(
        sample_rate: u32,
        lookahead: SampleTime,
        seed: u64,
    ) -> Result<Self, EngineConfigError> {
        let rate = NonZeroU32::new(sample_rate)
            .filter(|r| r.get() <= MAX_SAMPLE_RATE)
            .ok_or(EngineConfigError::SampleRate(sample_rate))?;
        let max = SampleTime::from(sample_rate);
        if lookahead > max {
            return Err(EngineConfigError::Lookahead { lookahead, max });
        }
        Ok(Self {
            sample_rate: rate,
            lookahead,
            seed,
            heads_from: 0,
        })
    }

    /// Changes of playheads are numbered from above `rev` on. An engine made later is given a
    /// higher one than any before it came to, so that what somebody saw of an earlier one says
    /// nothing to it.
    pub fn with_heads_from(self, rev: u64) -> Self {
        Self {
            heads_from: rev,
            ..self
        }
    }

    pub fn sample_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    pub fn lookahead(&self) -> SampleTime {
        self.lookahead
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// The last sample a call at `now` commits deadlines on.
    pub(super) fn horizon(&self, now: SampleTime) -> SampleTime {
        now.saturating_add(self.lookahead.saturating_sub(1))
    }
}

/// Identifies one voice segment of a cue's run: from load or start until it stops or pauses, and
/// again from each resume (which gets a fresh id). Unique for the engine's lifetime, so it can be
/// used as the mixer's voice id. Feedback carries it back, and feedback whose id is no longer
/// current (an earlier run, or the segment before a resume) is ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunId(pub u64);

/// What the time a cue is scrubbed to counts: what its row in the list of active cues does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrubOf {
    /// Its action, from its start to an end that is known.
    Action,
    /// The pass under way of a slice that plays until devamped.
    Pass,
    /// Its post-wait, once its action is over.
    PostWait,
}

/// What the position of an [`Action::SeekVoice`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekOf {
    /// The media file, in frames at the device rate.
    File,
    /// The action, as it is shown to count.
    Action,
    /// The pass under way of the slice the voice loops in until devamped. The binary goes by
    /// `SeekOf::Action` if it is in none by then.
    Pass,
}

/// Something that happened: an operator command, a timer tick or feedback from the audio side.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// Nothing new; carry out the deadlines that are due.
    Tick,
    /// GO on a cue list (PB-01).
    Go {
        list: CueListId,
    },
    /// Start a cue directly, without moving any playhead (CUE-05).
    Start {
        cue: CueId,
    },
    /// GO whose cue, and all it starts, plays as an audition (PB-09): on the workspace's audition
    /// outputs, beside the show. The playhead and double-GO protection go as for [`Self::Go`].
    AuditionGo {
        list: CueListId,
    },
    /// [`Self::GoFrom`] as an audition.
    AuditionGoFrom {
        list: CueListId,
        cue: CueId,
    },
    /// Start a cue, and all it starts, as an audition. No other input starts one: a hotkey, MIDI,
    /// timecode or the clock start in the show.
    AuditionStart {
        cue: CueId,
    },
    /// [`Self::Preview`] on the audition outputs.
    AuditionPreview {
        cue: CueId,
    },
    /// The input, for the show alone: a Stop, Pause or Resume that is not the operator's own hand
    /// (incoming timecode's) leaves the cue's audition be.
    InShow(Box<Input>),
    /// The hotkey or MIDI key that triggers `cue` was released (the binary sends it on key-up).
    /// Acts as a second trigger if the cue has `second_trigger_on_release` set and is active;
    /// otherwise it is ignored without a warning.
    TriggerReleased {
        cue: CueId,
    },
    /// Start a cue list or cart itself, by its trigger or name (`list_start.rs`): a GO on a list,
    /// a load of a cart's cues, with the options the list keeps beside its triggers.
    /// `room`: the most cues a cart may load now (`MAX_CART_LOADS` for all open shows
    /// together, which only the binary can count).
    StartList {
        list: CueListId,
        room: usize,
    },
    /// The starts from here to `EventEnds` come of one incoming event (`event.rs`).
    EventBegins,
    EventEnds,
    /// The hotkey or MIDI key that triggers the list was released.
    ListTriggerReleased {
        list: CueListId,
    },
    /// Stop a cue. With a fade of non-zero length a playing audio cue fades out first; without,
    /// it stops at once and its effects ring until they have died away (a cue that is fading out
    /// already is cut).
    Stop {
        cue: CueId,
        fade_out: Option<FadeSpec>,
    },
    /// Stop a cue and everything in it at once, their effects with them: also what they still
    /// sound of runs that have ended.
    HardStop {
        cue: CueId,
    },
    /// Several stops, pauses or panics of a cue at one moment, in order (Stop Selected).
    Each {
        inputs: Vec<Input>,
    },
    Pause {
        cue: CueId,
    },
    Resume {
        cue: CueId,
    },
    /// Load a cue so it is ready to start at `time` seconds into its timeline (pre-wait, then
    /// action). `time` 0 is a plain load.
    Load {
        cue: CueId,
        time: f64,
    },
    /// Move an Audio cue's playback to `position` seconds from the start of its media file (a
    /// click in its waveform): an idle or loaded cue is loaded there (GO plays from there); a
    /// playing or previewing one jumps there and plays on; a paused one moves there and stays
    /// paused; one in its pre-wait starts its action there at once. The binary keeps the point
    /// inside the trims and plans the slices from it, so a point past a loop is reachable.
    /// For a Video cue `position` is seconds into its action (the binary has mapped the file's
    /// time through the cue's plan), and the same states apply: loaded there past its pre-wait,
    /// moved there playing or paused, its action started there from a pre-wait.
    Seek {
        cue: CueId,
        position: f64,
    },
    /// Move a cue that runs or is paused to `to` seconds of what its row counts ([`ScrubOf`]): the
    /// sound, picture, fade, wait or messages go on from there, or stay paused there; past the
    /// end is the end, where the cue ends as it does at its own. A running timeline or playlist
    /// moves its children to where they are at that time. Nothing else is started or sent, and
    /// what has no such count now (idle, loaded, waiting to start, stopping, no longer in its
    /// loop) is left as it is, without a word.
    Scrub {
        cue: CueId,
        to: f64,
        of: ScrubOf,
    },
    /// Return a cue to idle, clearing a runtime failure.
    Reset {
        cue: CueId,
    },
    /// Move a playing playlist group on to its next child, or back (`back`), as its second
    /// trigger "play next" or "play previous" does.
    PlaylistSkip {
        cue: CueId,
        back: bool,
    },
    /// Make `child` the cue the playlist group `cue` is on: it starts at once, also in a playlist
    /// that does not run.
    PlaylistGo {
        cue: CueId,
        child: CueId,
    },
    PlayheadNext {
        list: CueListId,
    },
    PlayheadPrevious {
        list: CueListId,
    },
    /// Move the playhead one cue sequence down (`down`) or up (`CueEngine::sequence_step`).
    PlayheadSequence {
        list: CueListId,
        down: bool,
    },
    /// Put the playhead on a cue of the list (at any depth); `None` moves it past the end.
    SetPlayhead {
        list: CueListId,
        cue: Option<CueId>,
    },
    /// Put the playhead on the cue of the list with this number (at any depth).
    SetPlayheadByNumber {
        list: CueListId,
        number: String,
    },
    /// The operator goes to the list: GO acts on it from here on. Its playhead stays where it is.
    GoToList {
        list: CueListId,
    },
    /// Feedback: the run's voice ended by itself (or its fade-out stop finished) at sample `at`.
    /// Of a voice with effects this is the end of its own sound, not of what they still sound.
    ActionEnded {
        cue: CueId,
        run: RunId,
        at: SampleTime,
    },
    /// Feedback, after `ActionEnded` or a `StopVoice` that lets it ring: the voice has nothing
    /// more to play from sample `at` on, and its effects still sound. The cue shows it from now
    /// on. Not sent for a paused voice. Nothing waits for it.
    TailBegan {
        cue: CueId,
        run: RunId,
        at: SampleTime,
    },
    /// Feedback: the effects of the ended run have died away, or its voice is gone for another
    /// reason (also when no `TailBegan` was sent for it). Lost, the tail is cut after
    /// [`TAIL_LIMIT_SECONDS`](super::TAIL_LIMIT_SECONDS).
    TailEnded {
        cue: CueId,
        run: RunId,
        at: SampleTime,
    },
    /// Feedback: the run's voice or stream failed.
    ActionFailed {
        cue: CueId,
        run: RunId,
        reason: BrokenReason,
    },
    /// Feedback: the run's voice or stream failed before it produced any audio (the stream
    /// could not be opened or primed, its file was gone, the mixer refused the voice's first
    /// start). As `ActionFailed`, but the cue was only skipped, like a cue with static problems
    /// (QLab 5, checks P5/G2): its auto-follow still fires and its group still auto-follows.
    /// A failure after the voice has played audio is `ActionFailed`.
    StartFailed {
        cue: CueId,
        run: RunId,
        reason: BrokenReason,
    },
    /// Feedback: the binary did not start or load this run of an audition: skipped as for
    /// `StartFailed`, `why` told in place of a failure. Ignored for a run of the show.
    AuditionRefused {
        cue: CueId,
        run: RunId,
        why: AuditionLimit,
    },
    /// From the binary, when it starts (or devamps) a voice whose end it knows in advance: the
    /// run's action is `frames` samples long, counted from the action's start (a load-to-time
    /// offset included), so it ends when the voice's position reaches `frames`. The engine
    /// then owns the end as a deadline on that exact sample (shifted by pause/resume, gone with
    /// a stop or a failure), so a continue or playlist move comes on the end sample itself, not
    /// when the mixer's report arrives. The voice's `ActionEnded` still counts if it comes
    /// first (an earlier end); after the deadline it is stale. A later `ActionLength` (after a
    /// devamp, or an end time edited while it plays) replaces the earlier one; the binary never
    /// sends one shorter than where the voice is then, so the end is never dated in the past.
    ActionLength {
        cue: CueId,
        run: RunId,
        frames: SampleTime,
    },
    /// From the binary: the nominal action length of Audio and Video cues in samples (an Audio
    /// cue's plan from the top, as `ActionLength` would give it at a start with no offset; a
    /// movie's length or a still's duration), `None` when it is not known (not probed, no
    /// playable plan, a still shown until stopped) or the cue loops forever. Sent for every
    /// such cue whose length changed (edit, probe answer, a newly opened workspace), and `None` for a cue
    /// that went away. The core cannot plan audio, so it uses these for a playlist that halts on
    /// a broken child (timing its auto-follow, QLab check Q2), for a playlist's or random
    /// group's nominal span at a load to time, and for a Load cue's negative time (counted back
    /// from the target's end).
    CueLengths {
        lengths: Vec<(CueId, Option<SampleTime>)>,
    },
    /// From the binary: one pass of each Audio cue's trimmed range in samples (every slice
    /// once), `None` when not known or for a cue that went away. A Load cue's negative time
    /// counts back from it when the cue loops forever (no `CueLengths` entry), as QLab 5 counts
    /// back from one pass. Sent like `CueLengths`.
    CuePassLengths {
        lengths: Vec<(CueId, Option<SampleTime>)>,
    },
    /// From the binary: Audio cues whose trims, slice markers and play counts cannot be played
    /// with their probed file (`Some(why)`, e.g. a looping slice too short) or can again
    /// (`None`), each sent when it changes (an edit, a probe answer, a cue gone). The core cannot
    /// plan audio; a cue told `Some` has the problem [`SliceProblem::problem`] gives while it
    /// has a file and no media problem.
    SliceProblems {
        cues: Vec<(CueId, Option<SliceProblem>)>,
    },
    /// Feedback (`DevampScheduled`): the devamp sent for this run's voice was accepted; the voice
    /// leaves its loop on sample `at`.
    DevampScheduled {
        cue: CueId,
        run: RunId,
        at: SampleTime,
    },
    /// Feedback (`DevampIgnored`): the devamp sent for this run's voice cannot be carried out
    /// (no loop to leave); playback is unchanged.
    DevampIgnored {
        cue: CueId,
        run: RunId,
    },
    /// From the binary: the patch of the run's voice now plays on another output device (its
    /// device was changed, or the cue was put on a patch on another device). A playing run's
    /// voice moves there at once, in step (`RelocateVoice`); a paused one moves and stays
    /// paused. A stale run, a preview, or a run stopping with a fade (it ends where it is) is
    /// left alone.
    DeviceMoved {
        cue: CueId,
        run: RunId,
    },
    /// From the binary: the slice markers or play counts of the cue were edited while the run's
    /// voice plays, and its sound follows the new plan from where it is. The voice is replaced
    /// in step as for `DeviceMoved` (`RelocateVoice`, a fresh run; the replacing voice tells
    /// its new length, none when it now loops until devamped); the same runs are left alone.
    PlanEdited {
        cue: CueId,
        run: RunId,
    },
    /// From the binary: a voice waiting to take over the run (a move, or a resume of a moved
    /// voice) now plays a plan edited since the run's length was told (`ActionLength`), so that
    /// length no longer holds. It is forgotten, paused or not; the voice tells the new one when
    /// it starts (none while it loops until devamped). Ignored as `ActionLength` is.
    ActionLengthUnknown {
        cue: CueId,
        run: RunId,
    },
    /// Preview (audition) an audio cue from its start, outside the show (CUE-05): no pre-wait,
    /// continue, playhead or show state is involved.
    Preview {
        cue: CueId,
    },
    /// End the cue's preview (`None`: every preview).
    StopPreview {
        cue: Option<CueId>,
    },
    /// Panic (PB-03): every cue fades out over the workspace's `panic_duration` and stops; a
    /// second Panic during that fade stops everything at once. `over`: over that many seconds
    /// instead, for this panic alone (0: at once).
    Panic {
        over: Option<f64>,
    },
    /// GO from a given cue (OSC `/go "3"`): the list's playhead moves to `cue`, then GO. One input,
    /// so nothing starts if the cue is not on the list's playhead positions (a stale client
    /// cannot fire the old playhead cue): the engine warns `NotInList` and does nothing else.
    GoFrom {
        list: CueListId,
        cue: CueId,
    },
    /// Stop All: every cue of every list, at every depth, and every preview, stops at once (no
    /// fades, nothing pending fires). Unlike Panic it starts no fade and leaves no panic window.
    /// The show cues' effects ring until they have died away.
    StopAll,
    /// Stop All that silences the effects too, and what still rings.
    HardStopAll,
    /// One cue's own panic, as its `panic` second trigger: the cue and everything in it fade out
    /// over `panic_duration` (0: stop at once). Other cues and the workspace panic are untouched.
    PanicCue {
        cue: CueId,
    },
    /// A `PanicCue` item of a batch after its first one: as `PanicCue`, but a cue fading out
    /// in a panic only because an earlier item of the batch panicked it (an ancestor, or its
    /// children) takes this as a first press, not a second (PB-03).
    PanicCueInBatch {
        cue: CueId,
    },
    /// Pause every active cue (PB-04).
    PauseAll,
    /// Resume every paused cue (PB-04).
    ResumeAll,
    /// Revert Fade Action (QLab 5 manual pp. 152, 204-205): the levels Fade cue `cue`'s last run
    /// changed on targets still playing go back to what they were before it, except those changed
    /// since by anything else. A Fade still running is stopped first. Anything else, or a Fade that
    /// has not run, changes nothing. Runtime only, never in the model.
    RevertFade {
        cue: CueId,
    },
    /// Live values of a cue, by what they are of, levels in dB (`live_values.rs`): heard at once if it
    /// plays, from its start if it is loaded or in its pre-wait, and gone with its run. One at rest takes
    /// none. No edit: the model keeps what it has.
    SetLive {
        cue: CueId,
        values: Vec<(LevelParam, f64)>,
    },
    /// Reset All (QLab's sidebar reset): every cue and preview stops at once as in Stop All,
    /// every cue is reset (broken at run time cleared, loaded unloaded), random groups forget
    /// their cycles and each list's playhead goes back to its first cue: the workspace as it
    /// was just opened. Arm/Disarm changes and edits are kept (they are the model's).
    ResetAll,
    /// Availability of a media file, from the binary's probe (M3). Every Audio and Video cue whose
    /// `media` is this reference uses it. Damaged-but-playable media is `Available` (its warnings are
    /// the binary's to show).
    MediaStatus {
        media: MediaRef,
        status: MediaStatus,
    },
    /// Which Video cues' files have sound (an audio track that plays), from the binary's probe:
    /// `true` makes the cues on that file need their output patch, as an Audio cue does;
    /// `false` (or never told) leaves them without a patch problem whatever patches there are.
    MediaSound {
        media: Vec<(MediaRef, bool)>,
    },
    /// Which fonts Text cues name are on this machine, from the stage host's check: each
    /// `(font, missing)` replaces what was known of that font. A font never reported is taken
    /// as there (a machine with no stage host cannot draw text at all).
    FontStatus {
        fonts: Vec<(String, bool)>,
    },
    /// The names of the MIDI output devices on this machine now (every one, each time it
    /// changes). Until the first report every device is taken as there.
    MidiOutputs {
        devices: Vec<String>,
    },
    /// What an audio input patch reads now (CT-02): its device open with how many inputs, or
    /// why it cannot be read. Each report replaces what was known of that patch; a patch never
    /// reported is taken as there.
    InputStatus {
        patch: crate::model::InputPatchId,
        resolution: crate::mic::InputResolution,
    },
    /// Where an output patch can play now (`resolve_patch` against the devices present, M1-C).
    /// Every resolution but `Mapped` breaks the Audio cues on that patch.
    PatchStatus {
        patch: PatchId,
        resolution: PatchResolution,
    },
    /// Many `MediaStatus` and `PatchStatus` reports at once (workspace open, a rescan, a drive
    /// that went away): one call, each affected cue recomputed once.
    Availability {
        media: Vec<(MediaRef, MediaStatus)>,
        patches: Vec<(PatchId, PatchResolution)>,
    },
    /// The output device went away (as QLab 5). The binary has already failed the audio
    /// runs with `ActionFailed { device_lost }`; this hard-stops every other active run (memo,
    /// Wait, control, Fade and group cues, and runs broken earlier), so no pre-wait, post-wait,
    /// auto-continue or auto-follow set before the loss fires after the device returns. Loaded
    /// and settled-broken cues keep their state.
    DeviceLost,
}

/// What the binary knows about a media file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaStatus {
    /// Not probed (yet), or forgotten: the engine assumes it plays.
    Unknown,
    /// Probed and playable (possibly with damage warnings).
    Available,
    /// Not found on disk.
    Missing,
    /// Found but cannot be played; `reason` is the probe's message.
    Unsupported { reason: String },
    /// A file Audio and Video cues both play, when the two differ: each kind is probed as such,
    /// and what one can play the other may not. Never nested.
    ByKind {
        audio: Box<MediaStatus>,
        video: Box<MediaStatus>,
    },
}

impl MediaStatus {
    /// What the file is to an Audio cue.
    pub fn for_audio(&self) -> &Self {
        match self {
            Self::ByKind { audio, .. } => audio,
            other => other,
        }
    }

    /// What the file is to a Video cue.
    pub fn for_video(&self) -> &Self {
        match self {
            Self::ByKind { video, .. } => video,
            other => other,
        }
    }
}

/// What is wrong with a cue, found without running it (CUE-06, NFR-07). A cue may have several.
/// It does not run while it has one, but for those that let it play ([`CueProblem::lets_play`]).
/// `Display` gives an English sentence for logs; the UI localises from the variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CueProblem {
    /// A targeting cue with no target set.
    NoTarget,
    /// The target is not in the workspace.
    TargetMissing {
        target: CueId,
    },
    /// The cue targets itself.
    TargetSelf,
    /// The target is a kind this cue cannot act on (a Fade needs an Audio or Group cue, a Devamp
    /// an Audio cue or a playlist group).
    TargetWrongKind {
        target: CueId,
    },
    /// A Target cue with no new target set (QLab 5 manual p. 686).
    NoNewTarget,
    /// A Target cue's new target is not in the workspace.
    NewTargetMissing {
        target: CueId,
    },
    /// A Target cue's new target is one its target cannot act on, or its target itself.
    NewTargetWrongKind {
        target: CueId,
    },
    /// A Target cue's new target has no number (it is named by its number).
    NewTargetUnnumbered {
        target: CueId,
    },
    /// A Fade cue that sets no level to fade (QLab: "No parameters set to fade").
    NothingToFade,
    /// A Fade cue has an effect ticked, or a number of one, that its target does not have (any
    /// more): `effect` is the first such one, by its id in `list` of the target and the Fade.
    EffectMissing {
        list: Medium,
        effect: crate::model::EffectId,
    },
    /// A Fade cue in Path mode whose path has fewer than two points (VID-05).
    PathTooShort,
    /// An Audio or Video cue with no media file.
    NoMedia,
    /// A Text cue's font is not on this machine (QLab 5 manual p. 223): it keeps its name and
    /// draws nothing until the font is installed or another is chosen.
    MissingFont {
        font: String,
    },
    /// A Text cue's picture would be beyond what a stage plays (QLab 5 manual p. 224).
    InvalidSize,
    /// A Video cue whose stage is "none" (QLab 5 manual p. 209: a Video cue must have a stage).
    NoStage,
    /// A Video cue's stage is not in the workspace.
    StageMissing {
        stage: StageId,
    },
    MediaMissing {
        media: MediaRef,
    },
    MediaUnsupported {
        media: MediaRef,
        reason: String,
    },
    /// A Video cue whose file has sound has its output patch set to "none".
    NoPatch,
    /// An Audio cue's patch (or the patch of a Video cue with sound) is not in the workspace.
    PatchMissing {
        patch: PatchId,
    },
    /// A Timecode cue with no output chosen (output 0).
    NoChannel,
    /// A Timecode cue's output is beyond the outputs of its patch.
    ChannelMissing {
        patch: PatchId,
        channel: u16,
    },
    /// An Audio cue's patch has no device to play on (`resolution` is never `Mapped`).
    DeviceUnavailable {
        patch: PatchId,
        resolution: PatchResolution,
    },
    /// A Network cue's destination is not in the workspace.
    NetworkPatchMissing {
        patch: NetworkPatchId,
    },
    /// A Network cue's destination host or port cannot be addressed (`reason` says why).
    NetworkHostInvalid {
        patch: NetworkPatchId,
        reason: String,
    },
    /// A Network cue's OSC message is malformed or too large to send.
    NetworkMessageInvalid {
        reason: String,
    },
    /// The message of a Network cue on a text or hex patch cannot be sent (QLab 5 manual p. 371).
    NetworkTextInvalid {
        problem: crate::NetworkTextProblem,
    },
    /// A MIDI cue with no MIDI patch (QLab 5 manual p. 374, "No MIDI patch").
    MidiPatchUnset,
    /// A MIDI cue's patch is not in the workspace.
    MidiPatchMissing {
        patch: crate::model::MidiPatchId,
    },
    /// A MIDI cue's patch has no device chosen, or its device is not on this machine now
    /// (manual p. 374, "Incomplete MIDI patch"); `device` is the name it keeps (`None`: none
    /// chosen). Clears by itself when the device appears.
    MidiDeviceMissing {
        patch: crate::model::MidiPatchId,
        device: Option<String>,
    },
    /// A Mic cue with no audio input patch (QLab 5 manual p. 188).
    NoInputPatch,
    /// A Mic cue's input patch is not in the workspace.
    InputPatchMissing {
        patch: crate::model::InputPatchId,
    },
    /// A Mic cue's input patch cannot be read now (manual p. 188): no device chosen, its device
    /// not connected, no microphone access, or the device cannot be opened (`resolution` is
    /// never `Available`). Clears by itself when the binary reports it readable.
    InputUnavailable {
        patch: crate::model::InputPatchId,
        resolution: crate::mic::InputResolution,
    },
    /// A Mic cue takes input channels its input patch's device does not have (manual p. 188).
    InputChannelsMissing {
        patch: crate::model::InputPatchId,
        needed: u16,
        available: u16,
    },
    /// A MIDI cue's SysEx message cannot be sent (manual p. 375).
    MidiSysexInvalid {
        problem: crate::midi::SysExProblem,
    },
    /// An Audio cue's trims, slice markers and play counts cannot be played with its file (a
    /// looping slice too short, markers that do not fit): `Input::SliceProblems`. `reason` is
    /// English, for the log.
    SlicesUnplayable {
        reason: String,
    },
    /// Every slice of an Audio or Video cue's file inside its trims is skipped, so no part of
    /// the file plays (QLab 5 manual pp. 184-185: at least one slice needs a count above zero).
    NothingPlays,
    /// A cue right inside a Timeline group is set to continue (QLab 5 manual p. 144). All the
    /// group's cues start together, so nothing follows this one. It still plays
    /// ([`Self::lets_play`]).
    ContinueInTimeline,
    /// A child of a playlist whose crossfade takes longer than the cue lasts.
    ShorterThanCrossfade,
    /// It was triggered while it had problems, which have been fixed since; the run it started
    /// (its timing, without its action) has not ended yet. Gone when that run ends.
    StartedBroken,
}

impl CueProblem {
    /// Whether the cue plays in spite of it: a mistake to put right that takes nothing from what
    /// the cue does. It is shown as every problem is, and starts as a cue with none.
    pub fn lets_play(&self) -> bool {
        matches!(self, Self::ContinueInTimeline)
    }
}

/// Why the binary could not plan a cue's slices against its probed file
/// ([`Input::SliceProblems`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SliceProblem {
    /// Every slice inside the trims is skipped.
    NothingPlays,
    /// The trims, markers and counts do not fit the file. `reason` is English, for the log.
    Unplayable { reason: String },
}

impl SliceProblem {
    /// The cue problem this is shown as.
    pub fn problem(&self) -> CueProblem {
        match self {
            Self::NothingPlays => CueProblem::NothingPlays,
            Self::Unplayable { reason } => CueProblem::SlicesUnplayable {
                reason: reason.clone(),
            },
        }
    }
}

impl fmt::Display for CueProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTarget => write!(f, "no target set"),
            Self::TargetMissing { target } => write!(f, "target {target} does not exist"),
            Self::TargetSelf => write!(f, "targets itself"),
            Self::TargetWrongKind { target } => {
                write!(f, "target {target} is the wrong kind of cue")
            }
            Self::NoNewTarget => write!(f, "no new target set"),
            Self::NewTargetMissing { target } => write!(f, "new target {target} does not exist"),
            Self::NewTargetWrongKind { target } => {
                write!(f, "its target cannot act on new target {target}")
            }
            Self::NewTargetUnnumbered { target } => {
                write!(f, "new target {target} has no number")
            }
            Self::NothingToFade => {
                write!(f, "no levels, rate, effects or picture values set to fade")
            }
            Self::EffectMissing { list, effect } => {
                let of = match list {
                    Medium::Sound => "",
                    Medium::Picture => "picture ",
                };
                write!(
                    f,
                    "its target does not have {of}effect {}, which it fades",
                    effect.0
                )
            }
            Self::PathTooShort => write!(f, "its path needs at least two points"),
            Self::NoMedia => write!(f, "no media file"),
            Self::MissingFont { font } => write!(f, "missing font {font}"),
            Self::InvalidSize => write!(f, "invalid size"),
            Self::NoStage => write!(f, "no stage"),
            Self::StageMissing { stage } => write!(f, "stage {} does not exist", stage.0),
            Self::MediaMissing { media } => write!(f, "media file {} not found", media.as_str()),
            Self::MediaUnsupported { media, reason } => {
                write!(
                    f,
                    "media file {} cannot be played: {reason}",
                    media.as_str()
                )
            }
            Self::NoPatch => write!(f, "its file has sound and no output patch is set"),
            Self::PatchMissing { patch } => write!(f, "patch {patch} does not exist"),
            Self::NoChannel => write!(f, "no output channel is set"),
            Self::ChannelMissing { patch, channel } => {
                write!(f, "patch {patch} has no output {channel}")
            }
            Self::DeviceUnavailable { patch, resolution } => match resolution {
                PatchResolution::Unmapped => {
                    write!(f, "patch {patch} is not mapped to a device on this machine")
                }
                PatchResolution::DeviceMissing { device } => {
                    write!(
                        f,
                        "audio device \"{device}\" of patch {patch} is not present"
                    )
                }
                PatchResolution::ChannelsMissing {
                    device,
                    needed,
                    available,
                } => write!(
                    f,
                    "audio device \"{device}\" has {available} outputs; patch {patch} needs {needed}"
                ),
                PatchResolution::OutputCountMismatch { mapped, outputs } => write!(
                    f,
                    "patch {patch} has {outputs} outputs but its mapping lists {mapped}"
                ),
                PatchResolution::Mapped { .. } => write!(f, "patch {patch} is available"),
            },
            Self::StartedBroken => write!(
                f,
                "was broken when it was triggered; fixed since, it runs normally next time"
            ),
            Self::NetworkPatchMissing { patch } => {
                write!(f, "network patch {patch} does not exist")
            }
            Self::NetworkHostInvalid { patch, reason } => {
                write!(f, "network patch {patch}: {reason}")
            }
            Self::NetworkMessageInvalid { reason } => write!(f, "{reason}"),
            Self::NetworkTextInvalid { problem } => write!(f, "{problem}"),
            Self::MidiPatchUnset => write!(f, "it has no MIDI patch"),
            Self::MidiPatchMissing { patch } => write!(f, "MIDI patch {patch} does not exist"),
            Self::MidiDeviceMissing {
                patch,
                device: Some(device),
            } => write!(
                f,
                "MIDI patch {patch}: MIDI device \"{device}\" is not connected"
            ),
            Self::MidiDeviceMissing {
                patch,
                device: None,
            } => write!(f, "MIDI patch {patch} has no MIDI device chosen"),
            Self::MidiSysexInvalid { problem } => write!(f, "{problem}"),
            Self::NoInputPatch => write!(f, "it has no audio input patch"),
            Self::InputPatchMissing { patch } => write!(f, "input patch {patch} does not exist"),
            Self::InputUnavailable { patch, resolution } => match resolution {
                InputResolution::NoDevice => {
                    write!(f, "input patch {patch} has no input device")
                }
                InputResolution::DeviceMissing { device } => write!(
                    f,
                    "input device \"{device}\" of input patch {patch} is not connected"
                ),
                InputResolution::PermissionDenied { .. } => {
                    write!(f, "openLab has no microphone access")
                }
                InputResolution::Unusable { device, reason } => write!(
                    f,
                    "input device \"{device}\" of input patch {patch} cannot be used: {reason}"
                ),
                InputResolution::Available { .. } => {
                    write!(f, "input patch {patch} is available")
                }
            },
            Self::InputChannelsMissing {
                patch,
                needed,
                available,
            } => write!(
                f,
                "input patch {patch} has {available} input channels; the cue needs {needed}"
            ),
            Self::SlicesUnplayable { reason } => {
                write!(f, "its slices cannot be played: {reason}")
            }
            Self::NothingPlays => write!(f, "every slice is skipped, so no part of its file plays"),
            Self::ShorterThanCrossfade => {
                write!(f, "it is shorter than its playlist's crossfade")
            }
            Self::ContinueInTimeline => write!(
                f,
                "is set to continue inside a Timeline group, where nothing follows it"
            ),
        }
    }
}

/// The single state reported for a cue (CUE-04).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueState {
    Idle,
    Loaded,
    PreWaiting,
    Running,
    Paused,
    /// The action is complete; the post-wait is still counting down to the next cue.
    PostWaiting,
    /// Its action is under way and a running Fade cue is moving its levels.
    Fading,
    /// Fading out before it stops.
    Stopping,
    /// It broke while it ran, or it has static problems (`CueProblem`) and no runtime.
    Broken,
}

impl CueState {
    /// Whether the cue is doing anything (pre-waiting through stopping).
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Idle | Self::Loaded | Self::Broken)
    }
}

/// Why a cue broke while it ran (feedback). Problems found without running it are
/// [`CueProblem`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokenReason {
    /// The mixer refused the voice.
    VoiceRejected,
    /// The disk stream could not continue or could not be prepared.
    StreamFailed,
    /// The output device went away.
    DeviceLost,
    /// A Video cue's picture could not be decoded or drawn (a file damaged past its probe, a
    /// decoder that gave up): only that cue stops.
    DecodeFailed,
}

/// A fade-out applied by a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopFade {
    pub frames: SampleTime,
    pub curve: FadeCurve,
}

/// Which of the two gains of a playlist's crossfade an [`Action::CrossVoice`] moves. They multiply:
/// a cue can rise and fall at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrossSide {
    /// Up over the crossfade from the cue's start.
    Rise,
    /// Down over the crossfade before the cue's end, or as it is left for another.
    Fall,
}

/// Where an [`Action::CrossVoice`] takes its gain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrossTo {
    Silence,
    Full,
    /// Where it is on the action's sample, held there: a rise cut short.
    Here,
}

/// What the engine binary must do. Voice actions concern audio cues only; `offset` is in
/// device samples from the start of the cue's action (the trim in point is the binary's job).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// An operator's GO on `list` started (or resumed) `cue`, among the auditions if `audition`. Not
    /// told of a GO that started nothing, nor of a cue or trigger that starts what stands by there.
    /// Comes before what it did.
    Went {
        list: CueListId,
        cue: CueId,
        audition: bool,
    },
    /// Send the Network cue's message to its destination, on sample `at` (it is not sample
    /// accurate: the binary sends when the action enters the lookahead window, or at once if it
    /// is late, and never from the audio thread). Only a cue that is armed and has no problems
    /// sends; an OSC message passed [`check_message`](crate::check_message). `message` has the
    /// form the run started with, whatever the patch's type is by the time it goes out.
    SendNetwork {
        cue: CueId,
        at: SampleTime,
        destination: NetworkPatchId,
        message: crate::NetworkMessage,
    },
    /// Send the MIDI cue's message (`bytes`, one whole message) through MIDI patch `patch`, on
    /// sample `at` (MIDI is sent as OSC is: when the action enters the lookahead window, or at
    /// once if it is late, never from the audio thread). Only a cue that is armed and has no
    /// problems sends.
    SendMidi {
        cue: CueId,
        at: SampleTime,
        patch: crate::model::MidiPatchId,
        bytes: Vec<u8>,
    },
    /// Prepare the run's stream so it can start at `offset`.
    LoadVoice {
        cue: CueId,
        run: RunId,
        offset: SampleTime,
    },
    /// Prepare the run's stream so its action starts at `position`, a frame of the cue's media
    /// file at the device rate (its slices planned from there, loops included); the binary
    /// keeps it inside the trims. A `StartVoice` with offset 0 for the run starts it there.
    LoadVoiceAt {
        cue: CueId,
        run: RunId,
        position: SampleTime,
    },
    /// Move the voice of run `from` to `position` (a file frame at the device rate, as for
    /// `LoadVoiceAt`) from sample `at`: the voice continues as `run`, a fresh id, and feedback
    /// for `from` is stale from now on. A playing voice crossfades into the new position once
    /// its stream is ready; a paused one moves and stays paused (a `ResumeVoice` with
    /// `paused: run` plays it); a voice not playing yet starts there. Previews too. For a Video
    /// cue's run `position` is samples into the action instead (its picture follows its plan
    /// from there; its sound, if it has any, goes on from the same point of the same plan).
    /// What `position` counts is `of`; for all but a file frame, the run stands at `position`
    /// samples into its action from `at` on, and its length is told from there.
    SeekVoice {
        cue: CueId,
        run: RunId,
        from: RunId,
        at: SampleTime,
        position: SampleTime,
        of: SeekOf,
    },
    /// Move the voice of run `from` to its patch's current output device from sample `at`,
    /// `position` samples into the action (where the run is on `at`): it continues as `run`, a
    /// fresh id, and feedback for `from` is stale from now on. Levels, ducks and a pending
    /// devamp follow as separate actions for `run`. A paused voice moves and stays paused.
    RelocateVoice {
        cue: CueId,
        run: RunId,
        from: RunId,
        at: SampleTime,
        position: SampleTime,
    },
    /// The run's cue was edited to play its file at another rate, or to keep its pitch or not
    /// (AUD-13): its voice, and a Video cue's picture with it, goes on so from sample `at` or as
    /// soon after it as its sound can be made ready, playing or paused. `rate` is `None` when
    /// only the pitch was switched: the rate a Fade cue has it at stays.
    SetSpeed {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        rate: Option<f64>,
        keep_pitch: bool,
    },
    /// Release a loaded run that never started. A stop of everything that takes back a start not
    /// yet given out sends it whether the run was loaded or not: one never heard of is ignored.
    UnloadVoice {
        cue: CueId,
        run: RunId,
    },
    /// Start the run's voice on sample `at`, `offset` samples into the action.
    StartVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        offset: SampleTime,
    },
    /// Stop the run's voice on sample `at` (never before its start), optionally fading out.
    /// `ring` (only without a fade): it plays nothing more of its own from `at`, and its effects
    /// sound on until they have died away. Otherwise it is silent on `at` or at the fade's end,
    /// effects included. Also sent for a run that has ended and whose effects may still sound
    /// (`ring` false); the voice may be gone by then.
    StopVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        fade: Option<StopFade>,
        ring: bool,
    },
    /// Pause the run's voice on sample `at`; it is then `offset` samples into the action.
    PauseVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        offset: SampleTime,
    },
    /// Resume the run's voice on sample `at` from `offset` samples into the action.
    ResumeVoice {
        cue: CueId,
        /// The resumed segment's id; feedback from now on must carry it.
        run: RunId,
        /// The id the voice had when it was paused.
        paused: RunId,
        at: SampleTime,
        offset: SampleTime,
    },
    /// The cue's reported state changed; `at` is the sample the change belongs to.
    StateChanged {
        cue: CueId,
        state: CueState,
        at: SampleTime,
    },
    /// The cue's effects began or ceased to sound after it ended (`CueEngine::is_tailing`). Not a
    /// state: the cue is idle, or whatever it has been started to since.
    TailChanged {
        cue: CueId,
        tailing: bool,
        at: SampleTime,
    },
    /// The cue began to fall in its playlist's crossfade, or comes back as its end has moved away
    /// (`CueEngine::is_crossfading_out`). Not told as the cue ends: its state is.
    CrossfadeChanged {
        cue: CueId,
        out: bool,
        at: SampleTime,
    },
    /// The list's standing-by cue (CL-06) changed, or a GO was made that left it; `None` = past
    /// the end or an empty list. `rev` counts these, over all lists of the workspace.
    PlayheadChanged {
        list: CueListId,
        cue: Option<CueId>,
        rev: u64,
    },
    GoIgnored {
        list: CueListId,
        reason: GoIgnoredReason,
    },
    /// Double-GO protection began (`active`) or ended: a GO inside it is ignored.
    GoProtection {
        active: bool,
    },
    /// Ramp one gain of the run's voice to `gain` (linear amplitude, as the mixer's `Ramp`) over
    /// `frames` samples from sample `at`, with `curve`. The mixer starts the ramp from the value
    /// the gain has on `at`, so an interrupted ramp continues smoothly. `frames` 0 sets the gain
    /// (de-zippered, or at once on the voice's start sample or on a resume from silence). A value
    /// of an effect of the cue's sound or of its picture (`LevelParam::Effect`, whose `kind` says
    /// which) goes the same way in its own unit, always within its range; a switch changes at once.
    Ramp {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        param: LevelParam,
        gain: f32,
        frames: SampleTime,
        curve: RampCurve,
    },
    /// Move one level of output patch `patch` (a Fade cue aimed at it) to `gain` (linear) over
    /// `frames` samples from sample `at` with `curve`, from where it is on `at`; every cue
    /// playing through the patch is heard at it. `None`: the patch's saved level again (a Reset,
    /// an edit of that level). `frames` 0 is the de-zipper. Runtime only: the model's patch is
    /// not changed.
    PatchRamp {
        patch: crate::model::PatchId,
        at: SampleTime,
        param: super::PatchParam,
        gain: Option<f32>,
        frames: SampleTime,
        curve: RampCurve,
    },
    /// Move one value of the run's picture (a Video cue's, VID-05) from `from` on `at` to `to`
    /// over `frames` samples with `curve` (0 frames: `to` from `at`), or along `path` (then `to`
    /// is its end); a `Rotation` value is the angle of `turn`, the picture's orientation being
    /// `turn`'s base turned by it. Sent instead of a `Ramp` for a picture value with a turn or a
    /// path; the binary keeps it as the value's ramp.
    Picture {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        param: crate::video_geometry::PictureParam,
        from: f32,
        to: f32,
        frames: SampleTime,
        curve: RampCurve,
        turn: Option<crate::video_geometry::Turn>,
        path: Option<crate::fade_path::PathRamp>,
    },
    /// Set the duck gain of the run's voice (the mixer's separate per-voice `Duck` stage, which
    /// multiplies the rest of its gains) to `gain` (linear) with a ramp of `frames` samples from
    /// sample `at`, even in dB; `frames` 0 is the de-zipper, or at once on the voice's start
    /// sample. `cap` (linear) is the most the voice's master times a boost may come to (the
    /// mixer's `DuckCap`, moved over the same `frames`): the workspace maximum. "Duck or boost others"
    /// (`others.rs`): 1.0 is no duck.
    DuckVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        gain: f32,
        frames: SampleTime,
        cap: f32,
    },
    /// Move one of the two gains a playlist's crossfade has on the run's voice or picture (`side`,
    /// both full until the first of these) to `to`, from where it is on sample `at`, over `frames`
    /// along `curve`, even in amplitude; `frames` 0 is the de-zipper, or at once on the voice's
    /// start sample. They multiply all else there is: no level, fade, duck or stop is touched.
    ///
    /// For a run that has started, or on its start sample after its `StartVoice`. From then on the
    /// binary keeps both gains with the run: they stand still in a pause and go on with every
    /// voice that takes the run over, so nothing is sent again for a resume, a seek, a move or a
    /// change of rate or slices. A voice that starts late joins them where the clock is.
    CrossVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        side: CrossSide,
        to: CrossTo,
        frames: SampleTime,
        curve: RampCurve,
    },
    /// The effects of the run's cue were edited while it plays: one was added, removed or moved.
    /// Its sound or its picture (`list`) goes through `effects` in that order from sample `at`
    /// (without a gap, those that stay keeping what they sound if they can), at the values given
    /// there, whatever `Ramp`s of that list's effects went before; `Ramp`s that follow put those
    /// a Fade cue holds or moves where they are. An effect openLab does not have is passed over.
    SetEffects {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        list: Medium,
        effects: crate::effects::Effects,
    },
    /// Take effect `effect`, of kind `kind`, of the run's sound or picture in or out on sample
    /// `at` (its tick in the cue was changed); its values stay.
    SwitchEffect {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        effect: crate::model::EffectId,
        kind: crate::effects::EffectKind,
        on: bool,
    },
    /// Leave the run's voice's current loop at the end of the play under way when the command
    /// applies on sample `at` (the mixer's `Devamp`); `stop` ends the voice there. The audio side
    /// answers with [`Input::DevampScheduled`] or [`Input::DevampIgnored`].
    DevampVoice {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        stop: bool,
    },
    /// An Arm/Disarm cue changed whether `cue` is armed. The binary applies it to the model as a
    /// runtime change (not an undo step); the engine honours it at once, and until the model
    /// shows it.
    SetArmed {
        cue: CueId,
        armed: bool,
    },
    /// The same for a cue list or cart an Arm or Disarm cue is aimed at.
    SetListArmed {
        list: CueListId,
        armed: bool,
    },
    /// Start the preview voice of `cue` on sample `at`, from the start of the cue's action, on the
    /// cue's own patch (an audition's comes in [`Self::Audition`]). The binary tags feedback with
    /// `run`: `Input::ActionEnded` / `ActionFailed` for it end the preview. A preview's `run`
    /// never equals a show run's.
    PreviewStart {
        cue: CueId,
        run: RunId,
        at: SampleTime,
    },
    /// An audition's (PB-09): `action`, a voice action or a picture's, is for a run or preview
    /// that plays on `outputs` as they were when it began, never on the cue's own outputs unless a
    /// row there says `unchanged`. They say where the voice goes for an action that makes one
    /// (`LoadVoice`, `LoadVoiceAt`, `StartVoice`, `PreviewStart`, `SeekVoice`, `RelocateVoice`); any
    /// other acts on the voice its run has. The run ids are apart from the show's
    /// ([`is_audition_run`](super::is_audition_run)); feedback carries them back as for any run.
    /// A binary that cannot send it there must drop it.
    Audition {
        outputs: AuditionOutputs,
        action: Box<Action>,
    },
    /// The cue started or stopped running or previewing as an audition
    /// ([`CueEngine::is_auditioning`](super::CueEngine::is_auditioning)).
    AuditionChanged {
        cue: CueId,
        active: bool,
        at: SampleTime,
    },
    /// The state of the cue's audition changed
    /// ([`CueEngine::audition_state`](super::CueEngine::audition_state)). `StateChanged` is the
    /// show's alone, whatever auditions.
    AuditionStateChanged {
        cue: CueId,
        state: CueState,
        at: SampleTime,
    },
    /// Stop the preview voice on sample `at` (never before its start), fading out if `fade`.
    PreviewStop {
        cue: CueId,
        run: RunId,
        at: SampleTime,
        fade: Option<StopFade>,
    },
    /// The cue started or stopped being previewed (a preview is not a cue state: the cue's own
    /// state is untouched). Also sent when the preview ends by itself or fails.
    PreviewChanged {
        cue: CueId,
        active: bool,
        at: SampleTime,
    },
    /// A panic began to fade the cue's preview out: it can be previewed afresh, and is told as over
    /// (`PreviewChanged`) once it is silent.
    PreviewFading {
        cue: CueId,
        at: SampleTime,
    },
    /// The cue's static problems changed (CUE-06): `problems` is the full new list, empty when
    /// it is no longer broken. A cue that has problems and no runtime reports `broken`.
    ProblemsChanged {
        cue: CueId,
        problems: Vec<CueProblem>,
    },
    /// A group gained or lost a descendant (any depth) shown with static problems: `warning`
    /// is the new `CueEngine::has_broken_descendant`. It is why the group shows as broken (QLab 5;
    /// a group with no runtime reports the state `broken` meanwhile) although it has no problems
    /// of its own and still starts. Also sent, with `false`, once for a deleted group that had
    /// one.
    GroupWarningChanged {
        group: CueId,
        warning: bool,
    },
    /// The cue was started for the first time since it was last reset (`played` true), or a
    /// reset made it unplayed again: a row with a second colour shows it while played.
    PlayedChanged {
        cue: CueId,
        played: bool,
    },
    /// The child a Playlist group plays next changed (`CueEngine::next_in_playlist`): the
    /// cue list marks it on the group's box. `None`: no child is next (also sent once for a
    /// group that had one and was deleted or left Playlist mode).
    PlaylistNextChanged {
        group: CueId,
        next: Option<CueId>,
    },
    Warning(EngineWarning),
}

/// A playhead that was put somewhere (`CueEngine::heads_put_since`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadPut {
    pub list: CueListId,
    pub cue: Option<CueId>,
    /// The number of its last change.
    pub rev: u64,
    /// A GO was made on it.
    pub went: bool,
}

/// What becomes of a GO by somebody who says what they saw stand by (`CueEngine::head_seen`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadSeen {
    /// It stands by, or nothing does and they saw that: a plain GO.
    StandsBy,
    /// Somebody moved the playhead: a GO from that cue.
    Elsewhere(CueId),
    /// A GO was for that cue since: nothing starts.
    Started,
    /// It cannot be gone to, or too much came since: nothing starts.
    Outdated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoIgnoredReason {
    /// Within `min_go_interval` of the previous accepted GO (PB-02).
    DoubleGo,
    /// The playhead is past the end of the list, or the list is empty.
    NoCue,
    UnknownList,
    /// The cue is one of a trigger cycle that is being cut at this moment, so it could not be
    /// started: nothing happened (no start, no playhead move, no double-GO interval) and the
    /// operator can press GO again.
    ChainLimit,
}

/// Why a preview did not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewIgnoredReason {
    /// Only Audio, Video and Text cues and groups can be previewed.
    NotAudio,
    /// The cue is being previewed already.
    AlreadyPreviewing,
    /// The cue is disarmed: a disarmed cue cannot be previewed (QLab check V2).
    Disarmed,
    /// A group with no such cue that can be previewed (armed, without problems, not being
    /// previewed already) inside it.
    NothingToPreview,
}

impl Input {
    /// A panic over the workspace's own duration.
    pub const PANIC: Self = Self::Panic { over: None };

    /// The run whose voice this is feedback about.
    pub fn run(&self) -> Option<RunId> {
        match self {
            Self::ActionEnded { run, .. }
            | Self::TailBegan { run, .. }
            | Self::TailEnded { run, .. }
            | Self::ActionFailed { run, .. }
            | Self::StartFailed { run, .. }
            | Self::AuditionRefused { run, .. }
            | Self::ActionLength { run, .. }
            | Self::ActionLengthUnknown { run, .. }
            | Self::DevampScheduled { run, .. }
            | Self::DevampIgnored { run, .. }
            | Self::DeviceMoved { run, .. }
            | Self::PlanEdited { run, .. } => Some(*run),
            _ => None,
        }
    }
}

/// Why the binary cannot carry out an audition (`Input::AuditionRefused`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionLimit {
    /// The window for its picture cannot be opened: the auditions' video output does not run.
    Window,
    /// As many cues are auditioned as can be: what the show may need is not theirs to take.
    Room,
    /// The graphics card cannot keep up with the show and its picture beside it: the audition is
    /// over, and nothing it would have started follows.
    Card,
}

/// Things the operator or the log should hear about. Nothing here stops the show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineWarning {
    UnknownList {
        list: CueListId,
    },
    /// An operation named a cue the workspace does not have.
    UnknownCue {
        cue: CueId,
    },
    /// The playhead can only stand on a cue of its own list.
    NotInList {
        list: CueListId,
        cue: CueId,
    },
    NumberNotFound {
        list: CueListId,
        number: String,
    },
    /// A broken cue was asked to start or load. A cue broken at run time stays broken until
    /// reset and its start does nothing; one with static problems stays broken until they are
    /// fixed, and its start keeps its timing (its auto-continue fires).
    CueBroken {
        cue: CueId,
    },
    /// Start/GO/continue on a cue that is already active (pre-waiting, running, post-waiting,
    /// fading or stopping) did nothing; `state` is the state it was in. Its second-trigger option
    /// is `nothing`, or it is `play_next`/`play_previous` and the playlist was not playing a
    /// child it could move on from (not in its action, stopping or devamped).
    TriggerIgnored {
        cue: CueId,
        state: CueState,
    },
    /// Load on a cue that is running (pre-waiting through stopping) does nothing. Also a seek
    /// on a cue that is not an Audio cue, that is stopping or post-waiting, or whose run plays
    /// no voice.
    LoadIgnored {
        cue: CueId,
    },
    /// The voice started `late_by` samples after its deadline (a late tick). Later cues keep
    /// their timing.
    LateStart {
        cue: CueId,
        late_by: SampleTime,
    },
    /// A trigger cycle with no waits is cut: `cue` had started `limit` times at one moment, and this
    /// start and its later ones are dropped. Told once for each cue.
    ChainLimit {
        cue: CueId,
        limit: usize,
    },
    /// A control or Fade cue acted with no target set; it did nothing.
    NoTarget {
        cue: CueId,
    },
    /// A control or Fade cue's target is not in the workspace; it did nothing.
    TargetMissing {
        cue: CueId,
        target: CueId,
    },
    /// A Fade or Devamp cue's target is a kind it cannot act on; it did nothing.
    TargetWrongKind {
        cue: CueId,
        target: CueId,
    },
    /// A Fade or Devamp cue's target (or, for a Fade on a group, every audio cue in it) was not
    /// playing when it acted; it did nothing.
    TargetNotRunning {
        cue: CueId,
        target: CueId,
    },
    /// A preview was asked for and not started.
    PreviewIgnored {
        cue: CueId,
        reason: PreviewIgnoredReason,
    },
    /// A preview's voice or stream failed; the preview is over.
    PreviewFailed {
        cue: CueId,
        reason: BrokenReason,
    },
    /// An audition was not started, or passed over its target: the cue is playing in the show,
    /// which an audition never touches. `by`: the auditioned cue aimed at it (or stopping or
    /// ducking others), `None` when the cue itself was to be auditioned.
    AuditionInShow {
        cue: CueId,
        by: Option<CueId>,
    },
    /// An auditioned cue was skipped: `problem` is why its audition output cannot be used. Its
    /// sequence keeps its time, as for any skipped cue.
    AuditionOutputUnusable {
        cue: CueId,
        problem: CueProblem,
    },
    /// An audition's voice or stream failed; its cue is not broken in the show.
    AuditionFailed {
        cue: CueId,
        reason: BrokenReason,
    },
    /// The binary did not audition the cue (`Input::AuditionRefused`).
    AuditionRefused {
        cue: CueId,
        why: AuditionLimit,
    },
    /// A devamp of `cue` could not be carried out: the audio side ignored it (no loop to leave),
    /// a devamp of it is already under way, or it is a playlist group that does not loop.
    DevampIgnored {
        cue: CueId,
    },
}
