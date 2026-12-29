// SPDX-License-Identifier: GPL-3.0-or-later

//! The real-time mixer. Everything reachable from [`Mixer::process`]
//! runs on the audio thread: no allocation, locks, syscalls or logging. All buffers are sized in
//! [`Mixer::new`]; voice starts that must be freed go back to the controller on the return queue.

mod commands;
mod faults;
mod inserts;
mod outputs;
mod render;
mod voice;

pub(crate) use voice::fades_at;

use std::collections::BinaryHeap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rtrb::{Consumer, RingBuffer};

use crate::controller::MixerController;
use crate::fade_shape::FadeShape;
use crate::gain::{Curve, Fade, Param, Shapes};
use crate::guests::{GUEST_COMMANDS, GUEST_VOICES};
use crate::meter::{Meters, XrunNotifier};
use crate::plan::{Slice, StreamLink};

use commands::{Outbox, Pending, RAMPS_AHEAD, VoiceRamp};
use faults::{DisabledFlags, FaultLog, FaultWindow, Health, Stage, StageTracker};
pub use faults::{DisabledUnits, FAULT_LIMIT, FAULT_WINDOW, FaultStage};
use inserts::EffectLoad;
pub use inserts::{
    AdmittedEffects, EFFECTS_BUDGET, EffectCommand, EffectEvent, EffectParam, EffectsRefused,
    VoiceEffects,
};
use outputs::{ChainRows, Closing, Cut, OUTPUT_POOL, OutputFx};
pub use outputs::{MAX_OUTPUT_CHAINS, OutputCommand, OutputPlace, OutputSide};
use voice::Voice;

/// Absolute time in frames at the device rate since the mixer started.
pub type SampleTime = u64;

/// Caller-chosen voice identifier; must be unique among active voices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceId(pub u64);

pub const MAX_OUTPUT_CHANNELS: usize = 64;
/// Most cue outputs a patch matrix has (QLab 5: a patch has 1 to 128).
pub const MAX_CUE_OUTPUTS: usize = 128;
pub const MAX_VOICE_CHANNELS: usize = 64;
pub const MAX_PATCHES: usize = 64;
pub const MAX_SAMPLE_RATE: u32 = 384_000;
pub const MAX_BLOCK_FRAMES: usize = 8192;
/// Capacity of the command queue; also the largest atomic batch.
pub const COMMAND_CAPACITY: usize = 1024;
/// The most gains one [`CommandKind::RampSet`] the engine sends holds: every gain of a voice at the
/// largest size. A longer run of ramps (several Fades of one voice sent together) is split.
pub const MAX_RAMP_SET: usize = 1 + MAX_CUE_OUTPUTS + MAX_VOICE_CHANNELS * MAX_CUE_OUTPUTS;
/// Capacity of the mixer's time-ordered pending set.
pub const PENDING_CAPACITY: usize = 4096;
/// Events that wait for the control thread: 1024, and room for the guests', a few a voice (they
/// report no loops).
pub const EVENT_CAPACITY: usize = 1024 + 8 * GUEST_VOICES;
/// The pending set with the guests' part.
const PENDING_ROOM: usize = PENDING_CAPACITY + GUEST_COMMANDS;
/// A slipping voice ([`CommandKind::SlipVoice`]) slips at most one frame in this many output
/// frames, on average and at any block size: 1000 parts per million, ten times the drift of the
/// crystals a display's and an audio device's clocks run on, so a sound following a display's
/// clock keeps up with it. A segment longer than this slips as many frames as it holds
/// thousands, plus one, spread evenly over it.
pub const SLIP_EVERY: u64 = 1000;

/// The most frames one segment of `block` frames slips: what [`SLIP_EVERY`] allows over it
/// with a whole [`SLIP_EVERY`] of credit before it.
pub(crate) const fn most_slip(block: usize) -> usize {
    block / SLIP_EVERY as usize + 1
}
/// The shortest segment a frame is slipped over: its pitch moves by at most one part in this
/// less one, for that segment only (64 frames at 48 kHz: 1.3 ms at 1.6 %, too short to hear
/// as pitch).
pub const SLIP_LEAST_SEGMENT: usize = 64;
/// De-zipper length for gain changes without an explicit ramp.
const DEZIP_SECONDS: f64 = 0.005;

/// The frames a mixer at `sample_rate` takes to move a gain set at once (its de-zipper).
pub fn dezip_frames(sample_rate: u32) -> u64 {
    ((f64::from(sample_rate) * DEZIP_SECONDS).round() as u64).max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixerConfig {
    pub sample_rate: u32,
    /// Device outputs.
    pub output_channels: usize,
    /// Cue outputs: the rows of every patch matrix. A voice uses as many as its start routes
    /// (and any a later ramp names); only those cost anything to render.
    pub cue_outputs: usize,
    /// Internal render chunk; any device block size is accepted and split into chunks this size.
    pub max_block_frames: usize,
    pub max_voices: usize,
    pub max_voice_channels: usize,
    /// Output patches (cue output → device output matrices) a voice can be routed through.
    pub patches: usize,
    /// How far ahead of the clock the controller releases commands to the mixer; later ones are
    /// held on the control thread until [`MixerController::pump`].
    pub lookahead_ms: u32,
}

impl Default for MixerConfig {
    fn default() -> Self {
        MixerConfig {
            sample_rate: 48_000,
            output_channels: 2,
            cue_outputs: MAX_CUE_OUTPUTS,
            max_block_frames: 1024,
            max_voices: 128,
            max_voice_channels: 8,
            patches: 8,
            lookahead_ms: 500,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    SampleRate,
    OutputChannels,
    CueOutputs,
    BlockFrames,
    Voices,
    VoiceChannels,
    Patches,
    Lookahead,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConfigError::SampleRate => "sample rate must be 1..=384000",
            ConfigError::OutputChannels => "output channels must be 1..=64",
            ConfigError::CueOutputs => "cue outputs must be 1..=128",
            ConfigError::BlockFrames => "max block frames must be 1..=8192",
            ConfigError::Voices => "max voices must be 1..=4096",
            ConfigError::VoiceChannels => "max voice channels must be 1..=64",
            ConfigError::Patches => "patches must be 1..=64",
            ConfigError::Lookahead => "lookahead must be 10..=60000 ms",
        })
    }
}

impl std::error::Error for ConfigError {}

/// A rampable per-voice gain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainTarget {
    Master,
    /// A second whole-voice gain beside `Master`, 1.0 unless another cue ducks or boosts this
    /// one ("duck or boost others"). It ramps evenly in dB (a ramp's curve is not read). Kept
    /// apart so the cue's own master, a level edit and a Fade cue keep moving `Master` while a
    /// duck is on; a start resets it to 1.0.
    Duck,
    /// The most `Master` × `Duck` may come to while `Duck` boosts (above 1.0): the workspace's
    /// maximum level, so no rendered sample of a boosted voice goes past it, also while the master
    /// and the duck ramp in opposite directions. It ramps like any gain (so a lowered maximum is
    /// no step); [`MAX_GAIN`] (no cap) at every start. It never
    /// lowers a voice below its own `Master`.
    ///
    /// [`MAX_GAIN`]: crate::MAX_GAIN
    DuckCap,
    CueOutput(u16),
    Crosspoint {
        input: u16,
        output: u16,
    },
    /// Input channel `n`'s level, applied before every crosspoint of its row: 1.0 at a start
    /// unless [`VoiceStart::inputs`] says otherwise. A Fade cue may move it on a curve of its own.
    Input(u16),
    /// A whole-voice gain after `Master`, `Duck` and the stop fade (the cue's trim, which no
    /// Fade cue moves): 1.0 at a start unless [`VoiceStart::trim`] says otherwise.
    Trim,
    /// Cue output `n`'s trim, after its `CueOutput` gain: 1.0 at a start unless
    /// [`VoiceStart::output_trims`] says otherwise. Naming one does not widen the voice.
    CueOutputTrim(u16),
    /// The whole voice's rise at its start as a playlist blends one cue into the next: 1.0 at
    /// every start, kept within 0.0 and 1.0. Beside `Master`, `Duck` and the stop fade, which it
    /// multiplies, so an effect's tail and a level edit are heard under it.
    PlaylistRise,
    /// The whole voice's fall before its end in such a blend: as `PlaylistRise`, and a factor of
    /// its own, as a cue can rise and fall at once.
    PlaylistFall,
}

impl GainTarget {
    /// A trim: never on a Fade cue curve of the voice's own (no Fade cue moves one).
    pub(crate) fn is_plain(self) -> bool {
        matches!(self, Self::Trim | Self::CueOutputTrim(_))
    }

    /// Which of a voice's two gains of a playlist's blend it is ([`Voice::playlist`]).
    fn playlist(self) -> Option<usize> {
        match self {
            Self::PlaylistRise => Some(0),
            Self::PlaylistFall => Some(1),
            _ => None,
        }
    }
}

/// How a voice's integrated fades go beyond their lengths and curves: a shape of the cue's own
/// to follow instead of the curves, and where they lie in the file. The fades are a function of
/// the file frame played (in the frames of the voice's table), on every pass: the fade-in rises
/// from the table's first file frame, the fade-out falls to silence on the frame before its
/// end (the end of the table's last entry, or `play_frames` without a table). A slice played
/// again, or a loop, replays the fades of the frames it plays. The default follows the curves
/// from those ends.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FadeEnvelope {
    /// Followed instead of the fades' curves: the fade-in its rising side, the fade-out its
    /// falling one.
    pub shape: Option<FadeShape>,
    /// File frames of the fade-in before the table's first: it is this far along there (a
    /// voice taking over part way through, or a fade kept to the file rather than the trims).
    pub in_before: u64,
    /// File frames of the fade-out after the table's end: it ends this far short of silence.
    pub out_after: u64,
}

/// Everything needed to start a voice, including its complete initial routing, so a voice is
/// audible only as intended from its first sample. `source` carries interleaved f32 frames at the
/// device rate; dropping its producer marks end of stream. Boxed on the control thread and
/// returned there for freeing.
#[derive(Debug)]
pub struct VoiceStart {
    pub voice: VoiceId,
    pub source: Consumer<f32>,
    pub channels: u16,
    /// Output patch the voice's cue outputs go through.
    pub patch: u16,
    /// Voice master gain (linear).
    pub gain: f32,
    /// One gain per cue output the voice uses: 1 to the mixer's `cue_outputs` (the outputs of
    /// its patch). Only these are rendered until a ramp names a later one.
    pub cue_outputs: Vec<f32>,
    /// Row-major `[input][cue output]`, `channels × cue_outputs.len()`.
    pub crosspoints: Vec<f32>,
    /// Each input channel's level before the crosspoints (linear); channels past its end are
    /// at 1.0, entries past `channels` are ignored.
    pub inputs: Vec<f32>,
    /// The whole voice's trim (linear), after its master.
    pub trim: f32,
    /// Each cue output's trim (linear), at most the mixer's cue outputs; outputs past its end
    /// are at 1.0. Kept for outputs beyond `cue_outputs`, for a ramp that widens the voice.
    pub output_trims: Vec<f32>,
    /// Frames discarded from the source before playback (in point).
    pub skip_frames: u64,
    /// It is not heard from its first sample on, for good: it goes on with a voice that was hushed
    /// ([`CommandKind::HushVoice`]).
    pub hushed: bool,
    /// Frames played after the skip (out point); `None` plays to end of stream.
    pub play_frames: Option<u64>,
    pub fade_in: Fade,
    /// Integrated fade-out ending on the last played frame. Requires `play_frames` or `slices`.
    pub fade_out: Fade,
    /// The integrated fades' own shape and where they lie, when not their curves from the
    /// voice's ends.
    pub envelope: FadeEnvelope,
    /// A voice taking over from another (a seek, a move to another device or plan): it rises
    /// from silence on this curve over its first frames, on top of the integrated fades, while
    /// the one it takes over from stops over as long. Never on the fades' own shape: the two
    /// sum to one.
    pub crossfade: Fade,
    /// Slice table (AUD-12) for the frames after the skip; replaces `play_frames`, which must
    /// then be `None`. Empty = play `play_frames` once.
    pub slices: Vec<Slice>,
    /// The first entry of `slices` is what is left of the last pass of a slice that loops (a
    /// start in that pass, or a voice taking over in it): a devamp there leaves that loop. The
    /// table alone would show a slice played once.
    pub in_loop: bool,
    /// Devamp link to the disk stream filling `source`; needed to devamp out of a loop and continue.
    pub link: Option<Arc<StreamLink>>,
    /// Room for the link's [`StreamLink::blend`] frames of a loop going on past a devamp that
    /// has no exit buffer, taken from the ring and faded out of into what follows.
    pub(crate) held: Vec<f32>,
    /// `source` is a live input's ring (a Mic cue's): its input does not wait while the voice
    /// is paused, so the voice goes on taking from it (and dropping it) at its own pace, and a
    /// ring that runs dry is the input's doing, not the disk's (counted apart).
    pub live: bool,
    /// It plays in the part of the pool set aside for guests ([`GUEST_VOICES`]), never in a slot
    /// of the others', and is refused (`PoolFull`) when that part is full.
    pub guest: bool,
    /// Whose voice it is: what [`CommandKind::StopShow`] names.
    pub show: u64,
    /// The effects its sound goes through before its levels (the gains above, a stop's fade
    /// included); its integrated fades and `crossfade` come before them. For as many channels
    /// as the voice has, admitted by the mixer it is started in: anything else is taken out and
    /// reported ([`EffectEvent::Faulted`]), and the voice plays dry.
    pub effects: Option<Box<AdmittedEffects>>,
    /// Without `effects`: they are on their way, and for this many frames at most the voice plays on
    /// its samples without a sound, so that it is not heard without them. It comes in where it
    /// then is, over the de-zipper, with the first [`EffectCommand::Replace`] or, after that long,
    /// dry. A pause stops the count. 0: it waits for none.
    pub effects_within: u64,
}

impl VoiceStart {
    /// Silent routing (all crosspoints 0), unity cue outputs and master, patch 0, no trims or
    /// fades. `cue_outputs`: 1 to the mixer's cue outputs.
    pub fn new(voice: VoiceId, source: Consumer<f32>, channels: u16, cue_outputs: usize) -> Self {
        VoiceStart {
            voice,
            source,
            channels,
            patch: 0,
            gain: 1.0,
            cue_outputs: vec![1.0; cue_outputs],
            crosspoints: vec![0.0; usize::from(channels) * cue_outputs],
            inputs: Vec::new(),
            trim: 1.0,
            output_trims: Vec::new(),
            skip_frames: 0,
            hushed: false,
            play_frames: None,
            fade_in: Fade::NONE,
            fade_out: Fade::NONE,
            envelope: FadeEnvelope::default(),
            crossfade: Fade::NONE,
            slices: Vec::new(),
            in_loop: false,
            link: None,
            held: Vec::new(),
            live: false,
            guest: false,
            show: 0,
            effects: None,
            effects_within: 0,
        }
    }

    /// Sets one crosspoint; out-of-range indices are ignored (returns false).
    pub fn set_crosspoint(&mut self, input: usize, output: usize, gain: f32) -> bool {
        let outs = self.cue_outputs.len();
        if input >= usize::from(self.channels) || output >= outs {
            return false;
        }
        match self.crosspoints.get_mut(input * outs + output) {
            Some(g) => {
                *g = gain;
                true
            }
            None => false,
        }
    }
}

#[derive(Debug)]
pub enum CommandKind {
    StartVoice(Box<VoiceStart>),
    /// `fade.frames == 0` cuts at the exact sample. A voice still fading out after a pause is
    /// not cut by any stop: it ends when that fade does.
    StopVoice {
        voice: VoiceId,
        fade: Fade,
    },
    /// What is heard of a voice falls silent over `fade` (0 frames: over the de-zipper) and never comes
    /// back, but the voice plays on: it takes every command, keeps its time and reports its end as if
    /// it were heard. A stop that comes after goes on with this fall, neither anew nor for longer. With
    /// `ring` only what goes into its effects falls, and they ring on, unless a hush of the whole of it
    /// came before: that one is brought to its end then. Another hush only ever brings the silence
    /// forward. See also [`VoiceStart::hushed`].
    HushVoice {
        voice: VoiceId,
        fade: Fade,
        ring: bool,
    },
    /// Cuts every voice of `show` that was sent to start before this command was sent, guests' if
    /// `guest` or else the others: also those only ringing, and those fading out. A hard stop of a
    /// whole show ends with it, so no voice plays on that the control thread has lost track of: one
    /// that nothing had stopped yet is counted ([`MixerController::stray_voices`]).
    StopShow {
        show: u64,
        guest: bool,
    },
    /// `fade.frames == 0` sets the gain with the de-zipper (instantly if the voice starts on
    /// this sample).
    Ramp {
        voice: VoiceId,
        target: GainTarget,
        gain: f32,
        fade: Fade,
    },
    /// Many [`CommandKind::Ramp`]s of one voice as one command: every gain starts its ramp on the
    /// same sample, so a block never renders part of a whole-matrix edit (and the edit takes one
    /// queue slot, so nothing behind it waits). Applied in order, with `fade` meaning what it
    /// means for `Ramp`. The list goes back on the return queue to be freed on the control thread.
    RampSet {
        voice: VoiceId,
        gains: Box<[(GainTarget, f32)]>,
        fade: Fade,
    },
    /// [`CommandKind::RampSet`] on a Fade cue's curve: each gain ramps over `frames` (> 0) on
    /// `shape`, which the voice keeps in one of its own slots while a gain follows it. With every
    /// slot followed (more different curves moving the voice at once than it keeps), the gains
    /// ramp linearly and `Shared::shapeless_ramps` counts it. The box goes back on the return
    /// queue.
    ShapedRamp(Box<ShapedRamp>),
    SetPatchRouting {
        patch: u16,
        cue_output: u16,
        device_output: u16,
        gain: f32,
    },
    /// Many gains of one patch matrix ramp together over `frames` (> 0) on `curve`, or on a Fade
    /// cue's `shape`, which the patch keeps in one of its own slots while a gain follows it (with
    /// every slot followed the gains ramp on `curve`, and `Shared::shapeless_ramps` counts it):
    /// a Fade cue aimed at the patch. Each gain starts from where it is. The box goes back on
    /// the return queue.
    RampPatch(Box<PatchRamp>),
    /// The patch matrix takes the gains its routing ramps towards at once: for a matrix just
    /// given to a doc, which nothing plays through yet, so a cue started on the same sample is
    /// heard at its level rather than faded in over the de-zipper.
    SnapPatch {
        patch: u16,
    },
    /// Takes the gain of device output `device_output` out of the matrix of `patch`, so that effects
    /// can go between: the matrix's gains to it are divided by `gain`, its gain of its own is `gain`
    /// from now on, and what is heard stays as it is. Its own gain is then set as a gain of the
    /// matrix's row after the last cue output ([`MixerConfig::cue_outputs`]). The matrix's gains to
    /// it stop where they are: send them again. With `gain` 0 they are left alone. It stays so
    /// until [`CommandKind::ClearOutputs`]; ignored for one that is.
    SplitOutput {
        patch: u16,
        device_output: u16,
        gain: f32,
    },
    /// A patch matrix is given to other cues: it has no effects and no split output, at once.
    ClearOutputs {
        patch: u16,
    },
    /// What the effects on the outputs of `patch` (none: of every patch) sound is silent at the end
    /// of `fade`, or at once when that is 0, and nothing is left in them. A voice sent after this
    /// that comes before then brings the silence forward: it has them for itself after a moment.
    ///
    /// From the silence on they are closed to every voice of `show` ([`VoiceStart::show`]; none:
    /// of any) that was *sent* to start before this command was, whatever sample it starts, resumes
    /// or is stopped on: it is silent on the cue outputs that reach them. One sent after it plays
    /// through them from its first sample.
    SilenceOutputs {
        patch: Option<u16>,
        show: Option<u64>,
        fade: Fade,
    },
    /// Moves a voice to patch matrix `patch` (its cue's patch changed while it plays): for the
    /// de-zipper length it plays into both patches, crossfading linearly from the old one to the
    /// new, so neither set of outputs clicks. A voice not heard yet (started on this sample, or
    /// paused past its declick tail) moves at once. A move during a move's crossfade waits for
    /// it to end and starts with the next segment the mixer renders, at most a block later (the
    /// latest one wins). Ignored for an unknown voice, an unknown patch or the patch it is on.
    MoveVoice {
        voice: VoiceId,
        patch: u16,
    },
    SetMaster {
        gain: f32,
    },
    /// Leave the current loop at the end of the current play (CT-16): `stop` ends the voice
    /// there, otherwise playback continues with the next slice. Only for voices with a slice
    /// table; continuing out of a loop also needs the voice's `link`. A devamp the voice cannot
    /// carry out is reported as [`Event::DevampIgnored`]. A devamp equal to the one already
    /// pending (same `stop`) is answered again with [`Event::DevampScheduled`]. The integrated
    /// fade-out follows the planned end, so a devamp stop ends at the loop boundary without it.
    /// On a paused voice the [`Event::DevampScheduled`] is sent when it resumes.
    Devamp {
        voice: VoiceId,
        stop: bool,
    },
    /// The voice's slice table ends with entry `entry`, `frames` long, from this sample on: its
    /// cue's end time moved while it plays. Later entries are dropped; the voice ends where it
    /// reaches the new end, on its next frame if it is past it already (a paused voice ends
    /// when it resumes), and `frames` 0 ends it on its next frame. Only an entry played once
    /// changes length, and only the last entry grows: its disk stream must be told the same
    /// (`StreamHandle::set_end`), or the voice waits for frames that never come. Anything else,
    /// and a voice without a slice table, is ignored. A fade-out the change reaches fades on
    /// from where its gain is.
    EndAt {
        voice: VoiceId,
        entry: usize,
        frames: u64,
    },
    /// The voice plays `frames` further into its source than its output counts (fewer when
    /// negative), taken by varispeed: at most one frame in every [`SLIP_EVERY`] output frames,
    /// each over a whole segment of at least [`SLIP_LEAST_SEGMENT`] frames read and stretched (or
    /// squeezed) by interpolation, so the sound never steps or clicks. Added to what it still
    /// has to slip. Slipped only where the segment crosses no loop or slice boundary and the
    /// ring holds the frames; a Video cue's sound following a picture paced by a display.
    /// Ignored for an unknown voice.
    SlipVoice {
        voice: VoiceId,
        frames: i64,
    },
    /// Pause a playing voice on this sample (CUE-05). It keeps its source, position and state,
    /// consumes nothing and outputs silence (after a de-zipper-length declick fade-out) until
    /// [`CommandKind::ResumeVoice`]. Ignored for an unknown or already paused voice.
    PauseVoice {
        voice: VoiceId,
    },
    /// Resume the paused voice `voice` on this sample from exactly where it paused (with a
    /// declick fade-in), re-keyed as `new_id`: from here on commands address it, and its events
    /// carry it, as `new_id`. Ignored if `voice` is not paused; a `new_id` already in use by
    /// another voice is reported as [`Event::VoiceRejected`] for `new_id` with
    /// [`RejectReason::DuplicateId`] (a rejection of the resume; the voice that has `new_id`
    /// plays on), and the voice stays paused as `voice`. Must be dated at or after the pause:
    /// one dated earlier finds the voice not yet paused and is ignored.
    ResumeVoice {
        voice: VoiceId,
        new_id: VoiceId,
    },
}

/// What the audio thread hands back for the control thread to free.
#[derive(Debug)]
pub(crate) enum Returned {
    Start(Box<VoiceStart>),
    Gains(Box<[(GainTarget, f32)]>),
    Shaped(Box<ShapedRamp>),
    Patch(Box<PatchRamp>),
    Effects(Box<AdmittedEffects>),
    Values(Box<[EffectParam]>),
}

/// A command as the queue carries it.
#[derive(Debug)]
pub(crate) enum AnyCommand {
    Mixer(CommandKind),
    /// Kept apart from [`CommandKind`]: only who gives voices effects has to know these.
    Effects(EffectCommand),
    Outputs(OutputCommand),
    /// See [`crate::MixerController::fit_tails`].
    FitTails {
        guest: bool,
    },
}

impl AnyCommand {
    /// Whether it only ends voices, or their sound for good.
    pub(crate) fn is_stop(&self) -> bool {
        matches!(
            self,
            AnyCommand::Mixer(
                CommandKind::StopVoice { .. }
                    | CommandKind::HushVoice { .. }
                    | CommandKind::StopShow { .. }
                    | CommandKind::SilenceOutputs { .. }
            ) | AnyCommand::Effects(EffectCommand::Release { .. })
        )
    }

    /// Whether it only changes how a voice sounds: it neither starts, resumes nor ends one.
    pub(crate) fn is_ramp(&self) -> bool {
        match self {
            AnyCommand::Mixer(kind) => matches!(
                kind,
                CommandKind::Ramp { .. } | CommandKind::RampSet { .. } | CommandKind::ShapedRamp(_)
            ),
            AnyCommand::Effects(cmd) => !matches!(cmd, EffectCommand::Release { .. }),
            AnyCommand::Outputs(_) | AnyCommand::FitTails { .. } => true,
        }
    }
}

/// See [`CommandKind::ShapedRamp`].
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedRamp {
    pub voice: VoiceId,
    pub gains: Box<[(GainTarget, f32)]>,
    pub frames: u64,
    pub shape: FadeShape,
}

/// See [`CommandKind::RampPatch`]: `(cue output, device output, gain)` entries of matrix `patch`.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchRamp {
    pub patch: u16,
    pub gains: Box<[(u16, u16, f32)]>,
    pub frames: u64,
    pub curve: Curve,
    pub shape: Option<FadeShape>,
}

/// A command on its way to the mixer: applied at sample `at` (or at the start of the next block
/// if `at` has passed). `seq` is the controller's send order, the tiebreak among equal `at`.
#[derive(Debug)]
pub(crate) struct Command {
    pub(crate) at: SampleTime,
    pub(crate) seq: u64,
    pub(crate) kind: AnyCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishReason {
    EndOfStream,
    OutPoint,
    Stopped,
    /// Its render panicked in [`FAULT_LIMIT`] blocks within [`FAULT_WINDOW`], so
    /// the mixer dropped it.
    Faulted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    PoolFull,
    DuplicateId,
    BadChannelCount,
    /// Patch index out of range or routing vectors of the wrong length.
    BadRouting,
    /// A fade-out without `play_frames` has nothing to end on.
    BadFade,
    /// A slice table with an empty slice, `Times(0)`, more than `MAX_SLICES` entries, or
    /// combined with `play_frames` or `skip_frames` (the table carries its own start).
    BadSlices,
}

/// Small `Copy` notifications from the audio thread. `at` is the sample time it happened.
/// Events from one block are not sorted by `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// `at` is the first sample after the voice's last.
    VoiceFinished {
        voice: VoiceId,
        at: SampleTime,
        reason: FinishReason,
    },
    /// Start of an underrun episode; one event per episode, frames counted in the controller.
    Underrun { voice: VoiceId, at: SampleTime },
    /// End of an underrun episode: from sample `at` the voice plays on, `frames` later than it
    /// would have without the episode (what it missed was silence, not skipped).
    UnderrunEnded {
        voice: VoiceId,
        at: SampleTime,
        frames: u64,
    },
    VoiceRejected {
        voice: VoiceId,
        at: SampleTime,
        reason: RejectReason,
    },
    /// The pending set is full, so commands are waiting in the queue and may apply late.
    /// One event per episode.
    PendingFull { at: SampleTime },
    /// A play of a slice ended and the slice plays again from `at`. `count` is the number of
    /// plays of that slice completed so far.
    LoopReached {
        voice: VoiceId,
        at: SampleTime,
        slice: u32,
        count: u64,
    },
    /// The slice's last play ended at `at` (the next slice, if any, starts on `at`).
    SliceEnded {
        voice: VoiceId,
        at: SampleTime,
        slice: u32,
    },
    /// A devamp was accepted. `at` is where the voice leaves the loop if no underrun intervenes;
    /// the matching `SliceEnded` carries the actual sample.
    DevampScheduled { voice: VoiceId, at: SampleTime },
    /// A devamp the voice cannot carry out: no such voice is playing, it has no slice table, the
    /// slice under way does not loop, a
    /// different devamp (other `stop`) is pending, a cut is needed while an earlier devamp's cut
    /// still waits to be sent, or leaving a loop needs a disk-stream `link` it does not have.
    /// Playback is unchanged. (A devamp while an earlier one's loop exit is still playing is
    /// carried out.)
    /// The same devamp again is not ignored: it is answered with another `DevampScheduled`.
    DevampIgnored { voice: VoiceId, at: SampleTime },
    /// The voice plays through its current patch only, from `at` on: the crossfade of its last
    /// move ended, or the move took no crossfade. `moves` counts the [`CommandKind::MoveVoice`]s
    /// it has taken since its start (wrapping; one for an unknown patch too), so the control
    /// thread can tell whether a move it sent since is still on its way. Not sent while another
    /// move waits for the crossfade (the one that starts then is reported when it ends).
    MoveEnded {
        voice: VoiceId,
        at: SampleTime,
        moves: u32,
    },
    /// A block panicked in `stage` (or, for [`FaultStage::Mixer`], faults no unit could be
    /// blamed for kept repeating). The stage was reset (a patch to silence, an output or the
    /// master to unity); the control thread re-sends its settings. `disabled`: it faulted [`FAULT_LIMIT`] times within [`FAULT_WINDOW`] and
    /// stays off until a [`FaultStage::Mixer`] rebuild (a patch or device output is silent and
    /// ignores its commands, the master is bypassed at unity, the meters stop).
    StageFaulted {
        stage: FaultStage,
        at: SampleTime,
        disabled: bool,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub(crate) samples_rendered: AtomicU64,
    pub(crate) faults: AtomicU64,
    pub(crate) faulted_voices: AtomicU64,
    pub(crate) stray_voices: AtomicU64,
    pub(crate) faulted_stages: AtomicU64,
    pub(crate) disabled: DisabledFlags,
    pub(crate) underrun_frames: AtomicU64,
    /// Frames of silence live voices played because their input's ring ran dry.
    pub(crate) live_underrun_frames: AtomicU64,
    pub(crate) dropped_events: AtomicU64,
    pub(crate) leaked_returns: AtomicU64,
    pub(crate) shapeless_ramps: AtomicU64,
    pub(crate) pending_full_blocks: AtomicU64,
    pub(crate) xruns: AtomicU64,
    pub(crate) faulted_effects: AtomicU64,
    pub(crate) effects: EffectLoad,
    pub(crate) meters: Meters,
}

/// Per-segment scratch, `max_block_frames` each.
struct Scratch {
    vgain: Vec<f32>,
    og: Vec<f32>,
    tmp: Vec<f32>,
    master: Vec<f32>,
    /// One voice's contribution to one cue output, for its meter.
    acc: Vec<f32>,
    /// A second copy of a voice's planar input, or of a pair of outputs, while it crossfades between
    /// effect chains.
    twin: Vec<f32>,
    /// The curve progress of the ramps being rendered.
    shapes: Shapes,
    /// Frames summed into `acc` (what metering costs per sample).
    #[cfg(test)]
    metered: u64,
}

/// One output patch: a cue output → device output matrix and its cue-output bus.
struct Patch {
    /// Row-major `[cue output][device output]`.
    gains: Vec<Param>,
    /// Planar `[cue output][frame]`.
    bus: Vec<f32>,
    /// A voice wrote to `bus` in the current segment.
    live: bool,
    /// While `live`: the bus rows cleared for this segment (the widest voice written to it).
    /// Only these are mixed, so a patch costs what its voices use, not the matrix size.
    rows: usize,
    /// A routing change may still be ramping; unused patches must advance it.
    dirty: bool,
    /// Rows a routing change was made in since the patch last had no ramp: the rows whose
    /// ramps must advance though no voice writes to them.
    dirty_rows: usize,
    /// A disabled patch is not mixed and ignores routing commands.
    health: Health,
    /// Each bus row's peak since the last meter flush (the cue output as the cues send it, before
    /// the matrix), and how many rows may hold one.
    peak: Vec<f32>,
    peak_rows: usize,
    /// Fade cue curves gains of the matrix follow ([`CommandKind::RampPatch`]).
    fade_shapes: Box<[Option<FadeShape>]>,
    /// Bit `d`: device output `d` has a gain of its own, after its effects
    /// ([`CommandKind::SplitOutput`]).
    split: u64,
    /// Those gains, one per device output, 1.0 where there is none.
    post: Vec<Param>,
    /// One of them may still be ramping.
    post_dirty: bool,
    /// The places of its effects on outputs in [`Mixer::output_fx`]; never more than its capacity.
    chains: Vec<u16>,
    /// What its chains are closed to since they were last emptied.
    cut: Option<Cut>,
    /// The same for a silence that is fading, from the sample it ends on.
    closing: Option<Closing>,
    /// The cue outputs that reach its chains in this segment, once looked for.
    chain_rows: Option<ChainRows>,
}

/// Fade cue curves one patch matrix keeps at once.
const PATCH_SHAPES: usize = 2;

impl Patch {
    /// Silence: every gain 0, the bus cleared.
    fn reset(&mut self) {
        self.gains.iter_mut().for_each(|g| g.set(0.0));
        let split = self.split;
        for (d, g) in self.post.iter_mut().enumerate() {
            g.set(if split >> d & 1 == 1 { 0.0 } else { 1.0 });
        }
        self.bus.fill(0.0);
        self.live = false;
        self.rows = 0;
        self.dirty = false;
        self.dirty_rows = 0;
        self.peak.fill(0.0);
        self.peak_rows = 0;
        self.fade_shapes.fill(None);
    }

    /// The slot of `fade_shapes` holding `shape`, put in a free one (no gain follows it) if
    /// none does; `None` with every slot followed.
    fn own_shape(&mut self, shape: &FadeShape) -> Option<u8> {
        if let Some(i) = self
            .fade_shapes
            .iter()
            .position(|s| s.as_ref() == Some(shape))
        {
            return u8::try_from(i).ok();
        }
        let gains = &self.gains;
        let followed = |i: usize| {
            gains
                .iter()
                .any(|g| g.shape().is_some_and(|s| usize::from(s) == i))
        };
        let free = (0..self.fade_shapes.len()).find(|&i| !followed(i))?;
        *self.fade_shapes.get_mut(free)? = Some(*shape);
        u8::try_from(free).ok()
    }

    /// Makes the patch live for this segment with at least `rows` bus rows cleared (the first
    /// `len` frames of each).
    fn reach(&mut self, rows: usize, block: usize, len: usize) {
        if !self.live {
            self.live = true;
            self.rows = 0;
        }
        if rows > self.rows {
            if let Some(b) = self.bus.get_mut(self.rows * block..rows * block) {
                render::clear(b, block, len);
            }
            self.rows = rows;
        }
    }
}

/// The real-time mixer. Create with [`Mixer::new`], move to the audio thread, call
/// [`Mixer::process_guarded`] from the device callback.
pub struct Mixer {
    rate: u32,
    outputs: usize,
    cue_outputs: usize,
    block: usize,
    max_voice_channels: usize,
    dezip: u64,
    now: SampleTime,
    commands: Consumer<Command>,
    /// Earliest `(at, seq)` on top. Never grows past [`PENDING_ROOM`].
    pending: BinaryHeap<Pending>,
    pending_full: bool,
    /// Ramps taken off `pending` for the segment being rendered, never more than [`RAMPS_AHEAD`].
    ramps: Vec<VoiceRamp>,
    /// The send order of the command being applied.
    applying: u64,
    /// Voices or effects came in on this sample: tails may have to make way.
    crowded: bool,
    outbox: Outbox,
    /// Voices of the pool that are not guests': the first ones.
    show_voices: usize,
    voices: Vec<Voice>,
    /// The id of each of `voices`, the last one's where none is active ([`commands::slot_of`]).
    names: Box<[VoiceId]>,
    patches: Vec<Patch>,
    /// Per device output; a disabled output is silent.
    out_health: Vec<Health>,
    master: Param,
    /// A disabled master is bypassed at unity and ignores `SetMaster`.
    master_health: Health,
    /// Disabled meters are no longer published.
    meter_health: Health,
    /// Faults with no unit to blame ([`Stage::Idle`]).
    unblamed: FaultWindow,
    /// The chains on patches' outputs ([`Patch::chains`]).
    output_fx: Box<[OutputFx]>,
    /// The patches with chains that sound, as last told.
    sounding: u64,
    /// Planar `[device output][frame]`.
    dev: Vec<f32>,
    /// The same for the split outputs of the patch being mixed.
    split_dev: Vec<f32>,
    /// Planar `[cue output][frame]`: a moving voice's output, before it is shared out between
    /// its old and new patch ([`Move`]).
    move_bus: Vec<f32>,
    /// Peak per device output since the last meter flush.
    out_peak: Vec<f32>,
    scratch: Scratch,
    /// The unit a panic is blamed on.
    stage: StageTracker,
    /// `process_guarded` calls so far: the clock of [`FAULT_WINDOW`].
    blocks: u64,
    #[cfg(test)]
    pub(crate) panic_next: bool,
    /// Every render of this voice panics.
    #[cfg(test)]
    pub(crate) panic_voice: Option<VoiceId>,
    /// Applying a command this matches panics.
    #[cfg(test)]
    pub(crate) panic_apply: Option<fn(&CommandKind) -> bool>,
    /// Playing this voice on through a faulted block panics.
    #[cfg(test)]
    pub(crate) panic_advance: Option<VoiceId>,
    /// Panics caught so far (the faulted blocks, and voices that faulted while playing on).
    #[cfg(test)]
    pub(crate) unwinds: u32,
}

impl Mixer {
    /// Allocates everything the mixer will ever use and returns the control-side handle with it.
    pub fn new(config: MixerConfig) -> Result<(MixerController, Mixer), ConfigError> {
        let MixerConfig {
            sample_rate,
            output_channels: outs,
            cue_outputs,
            max_block_frames: block,
            max_voices,
            max_voice_channels,
            patches,
            lookahead_ms,
        } = config;
        if !(1..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(ConfigError::SampleRate);
        }
        if !(1..=MAX_OUTPUT_CHANNELS).contains(&outs) {
            return Err(ConfigError::OutputChannels);
        }
        if !(1..=MAX_CUE_OUTPUTS).contains(&cue_outputs) {
            return Err(ConfigError::CueOutputs);
        }
        if !(1..=MAX_BLOCK_FRAMES).contains(&block) {
            return Err(ConfigError::BlockFrames);
        }
        if !(1..=4096).contains(&max_voices) {
            return Err(ConfigError::Voices);
        }
        if !(1..=MAX_VOICE_CHANNELS).contains(&max_voice_channels) {
            return Err(ConfigError::VoiceChannels);
        }
        if !(1..=MAX_PATCHES).contains(&patches) {
            return Err(ConfigError::Patches);
        }
        if !(10..=60_000).contains(&lookahead_ms) {
            return Err(ConfigError::Lookahead);
        }
        let dezip = dezip_frames(sample_rate);
        let lookahead = u64::from(sample_rate) * u64::from(lookahead_ms) / 1000;

        let (cmd_tx, cmd_rx) = RingBuffer::new(COMMAND_CAPACITY + GUEST_COMMANDS);
        let (ev_tx, ev_rx) = RingBuffer::new(EVENT_CAPACITY);
        let show_voices = max_voices;
        let max_voices = max_voices + GUEST_VOICES;
        let (fx_tx, fx_rx) = RingBuffer::new(EVENT_CAPACITY);
        // Every box the mixer can hold at once: queued, pending, playing (a voice's start, and the
        // effect chains it plays, fades out of and waits with; those of an output), plus one in flight. A `RampSet`'s
        // list takes the queue or pending slot of its command.
        let (ret_tx, ret_rx) = RingBuffer::new(
            COMMAND_CAPACITY + PENDING_ROOM + GUEST_COMMANDS + 4 * max_voices + 3 * OUTPUT_POOL + 1,
        );
        let shared = Arc::new(Shared {
            meters: Meters::new(outs, max_voices, cue_outputs).with_patches(patches),
            effects: EffectLoad::new(max_voices, show_voices),
            ..Shared::default()
        });

        let identity = |k: usize| if k / outs == k % outs { 1.0 } else { 0.0 };
        let mixer = Mixer {
            rate: sample_rate,
            outputs: outs,
            cue_outputs,
            block,
            max_voice_channels,
            dezip,
            now: 0,
            commands: cmd_rx,
            pending: BinaryHeap::with_capacity(PENDING_ROOM),
            ramps: Vec::with_capacity(RAMPS_AHEAD),
            pending_full: false,
            applying: 0,
            crowded: false,
            outbox: Outbox {
                events: ev_tx,
                effect_events: fx_tx,
                returns: ret_tx,
                shared: Arc::clone(&shared),
            },
            show_voices,
            names: vec![VoiceId(0); max_voices].into(),
            voices: (0..max_voices)
                .map(|k| Voice::new(k, cue_outputs, max_voice_channels, block, dezip as usize))
                .collect(),
            // One more than asked for, silent: where a guest that is to be heard nowhere plays.
            patches: (0..=patches)
                .map(|p| Patch {
                    gains: (0..cue_outputs * outs)
                        .map(|k| Param::new(if p < patches { identity(k) } else { 0.0 }))
                        .collect(),
                    bus: vec![0.0; cue_outputs * block],
                    live: false,
                    rows: 0,
                    dirty: false,
                    dirty_rows: 0,
                    health: Health::OK,
                    peak: vec![0.0; cue_outputs],
                    peak_rows: 0,
                    fade_shapes: vec![None; PATCH_SHAPES].into_boxed_slice(),
                    split: 0,
                    post: vec![Param::new(1.0); outs],
                    post_dirty: false,
                    chains: Vec::with_capacity(OUTPUT_POOL),
                    cut: None,
                    closing: None,
                    chain_rows: None,
                })
                .collect(),
            out_health: vec![Health::OK; outs],
            master: Param::new(1.0),
            master_health: Health::OK,
            meter_health: Health::OK,
            unblamed: FaultWindow::EMPTY,
            output_fx: (0..OUTPUT_POOL).map(|_| OutputFx::new()).collect(),
            sounding: 0,
            dev: vec![0.0; outs * block],
            split_dev: vec![0.0; outs * block],
            move_bus: vec![0.0; cue_outputs * block],
            out_peak: vec![0.0; outs],
            scratch: Scratch {
                vgain: vec![0.0; block],
                og: vec![0.0; block],
                tmp: vec![0.0; block],
                master: vec![0.0; block],
                acc: vec![0.0; block],
                twin: vec![0.0; max_voice_channels.max(2) * (block + most_slip(block))],
                shapes: Shapes::new(block),
                #[cfg(test)]
                metered: 0,
            },
            stage: StageTracker {
                now: Stage::Idle,
                #[cfg(test)]
                panic_at: None,
            },
            blocks: 0,
            #[cfg(test)]
            panic_next: false,
            #[cfg(test)]
            panic_voice: None,
            #[cfg(test)]
            panic_apply: None,
            #[cfg(test)]
            panic_advance: None,
            #[cfg(test)]
            unwinds: 0,
        };
        let controller = MixerController::new(
            cmd_tx,
            ev_rx,
            fx_rx,
            ret_rx,
            shared,
            cue_outputs,
            outs,
            sample_rate,
            lookahead,
            patches,
        );
        Ok((controller, mixer))
    }

    pub fn output_channels(&self) -> usize {
        self.outputs
    }

    /// The rows of every patch matrix ([`MixerConfig::cue_outputs`]).
    pub fn cue_outputs(&self) -> usize {
        self.cue_outputs
    }

    /// The rate this mixer was built for ([`MixerConfig::sample_rate`]); a device must run at it.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Sample time of the next frame to be rendered.
    pub fn now(&self) -> SampleTime {
        self.now
    }

    /// Records `count` xruns the host reported (NFR-27). Real-time safe: one atomic add. Voice
    /// underruns are not xruns; they are counted separately (`underrun_frames`).
    pub fn note_xruns(&self, count: u64) {
        self.outbox.shared.xruns.fetch_add(count, Ordering::Relaxed);
    }

    /// A handle that records xruns from any thread (e.g. the device's error callback).
    pub fn xrun_notifier(&self) -> XrunNotifier {
        XrunNotifier::new(Arc::clone(&self.outbox.shared))
    }

    /// Renders `frames` interleaved frames (fewer if `out` is shorter) and advances the clock.
    pub fn process(&mut self, out: &mut [f32], frames: usize) {
        #[cfg(test)]
        if std::mem::take(&mut self.panic_next) {
            panic!("injected mixer fault");
        }
        let ch = self.outputs;
        let frames = frames.min(out.len() / ch);
        self.outbox.shared.effects.called(frames);
        let mut done = 0;
        for chunk in out.chunks_mut(self.block * ch) {
            if done >= frames {
                break;
            }
            let n = (chunk.len() / ch).min(frames - done);
            self.process_chunk(chunk, n);
            done += n;
        }
        // One atomic per non-silent meter per call (ended voices flushed when they finished).
        if !self.meter_health.disabled {
            self.stage.enter(Stage::Meters);
            let meters = &self.outbox.shared.meters;
            meters.flush_outputs(&mut self.out_peak);
            for (k, p) in self.patches.iter_mut().enumerate() {
                let rows = std::mem::take(&mut p.peak_rows);
                if let Some(local) = p.peak.get_mut(..rows) {
                    meters.flush_patch(k, local);
                }
            }
            for v in self.voices.iter_mut().filter(|v| v.is_active()) {
                meters.flush_voice(v.slot, v.epoch, &mut v.meter);
            }
            self.stage.enter(Stage::Idle);
        }
        self.note_outputs();
        self.outbox
            .shared
            .samples_rendered
            .store(self.now, Ordering::Release);
    }

    fn process_chunk(&mut self, out: &mut [f32], n: usize) {
        self.pull_commands();
        let mut pos = 0;
        while pos < n {
            let t = self.now + pos as u64;
            while self.pending.peek().is_some_and(|p| p.at <= t) {
                if let Some(p) = self.pending.pop() {
                    // Not `enter`: a test makes commands panic with `panic_apply`.
                    self.stage.now = Stage::of(&p.cmd.kind);
                    self.applying = p.cmd.seq;
                    match p.cmd.kind {
                        AnyCommand::Mixer(kind) => self.apply(kind, t),
                        AnyCommand::Effects(cmd) => self.apply_effects(cmd, t),
                        AnyCommand::Outputs(cmd) => self.apply_outputs(cmd, t),
                        AnyCommand::FitTails { guest } => self.make_way_in(guest, 0, t),
                    }
                    self.stage.now = Stage::Idle;
                }
            }
            if std::mem::take(&mut self.crowded) {
                self.make_way(t);
            }
            let closes = self.close_outputs(t);
            let until = self.now + n as u64;
            let end = self.take_ramps(closes.map_or(until, |at| at.min(until)));
            let end = (end - self.now) as usize;
            self.render(out, pos, end - pos);
            pos = end;
        }
        self.now += n as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_config() {
        let bad = |f: fn(&mut MixerConfig)| {
            let mut c = MixerConfig::default();
            f(&mut c);
            Mixer::new(c).err()
        };
        assert_eq!(bad(|c| c.sample_rate = 0), Some(ConfigError::SampleRate));
        assert_eq!(
            bad(|c| c.sample_rate = 384_001),
            Some(ConfigError::SampleRate)
        );
        assert_eq!(
            bad(|c| c.output_channels = 0),
            Some(ConfigError::OutputChannels)
        );
        assert_eq!(
            bad(|c| c.output_channels = 65),
            Some(ConfigError::OutputChannels)
        );
        assert_eq!(bad(|c| c.cue_outputs = 0), Some(ConfigError::CueOutputs));
        assert_eq!(bad(|c| c.cue_outputs = 129), Some(ConfigError::CueOutputs));
        assert_eq!(
            bad(|c| c.max_block_frames = 0),
            Some(ConfigError::BlockFrames)
        );
        assert_eq!(
            bad(|c| c.max_block_frames = usize::MAX),
            Some(ConfigError::BlockFrames)
        );
        assert_eq!(bad(|c| c.max_voices = 0), Some(ConfigError::Voices));
        assert_eq!(bad(|c| c.max_voices = 4097), Some(ConfigError::Voices));
        assert_eq!(
            bad(|c| c.max_voice_channels = 65),
            Some(ConfigError::VoiceChannels)
        );
        assert_eq!(bad(|c| c.patches = 0), Some(ConfigError::Patches));
        assert_eq!(bad(|c| c.patches = 65), Some(ConfigError::Patches));
        assert_eq!(bad(|c| c.lookahead_ms = 9), Some(ConfigError::Lookahead));
        assert!(
            Mixer::new(MixerConfig {
                output_channels: 64,
                cue_outputs: 128,
                ..Default::default()
            })
            .is_ok()
        );
    }
}
