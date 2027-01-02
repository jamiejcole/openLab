// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue engine's voice actions carried out on the mixer and the disk streamer, and the
//! mixer's events turned back into feedback.
//!
//! Every run segment (`RunId`) gets its own mixer `VoiceId`, from the engine's [`VoiceIds`] (never
//! reused), so
//! voices of a replaced engine (a new workspace) can never be mistaken for the new one's. A
//! resume re-keys the mixer voice to a fresh `VoiceId` for the fresh `RunId`; the old id stays an
//! alias until the voice is gone, so late events and meter entries under it still name the cue.
//!
//! **Units.** What the cue engine counts (offsets, totals, positions, delays, the elapsed time
//! shown) is in frames of the master clock, the primary device's rate. A voice's slice table
//! and its devamp cuts are what its mixer voice plays: frames at its device's rate. A table is
//! planned at the master rate and rescaled once, when its stream is made; from then on every
//! count the core sees is derived from the device's table through the voice's [`Scale`], so a
//! loop whose length rounds to whole device frames is counted as it really plays, pass after
//! pass (the end, an auto-follow, a devamp's leave, the time shown and a move all follow the
//! sound). The other frame counts of its commands are converted where commands are routed to
//! the device.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::sync::Arc;

use openlab_audio::{
    CommandKind, Curve, DiskStreamer, Event, Fade, FadeEnvelope, FadeShape, FinishReason,
    GainTarget, KeptFile, MAX_SLICES, Media, Plays, PreparedStream, ShapeDomain, ShapeKind,
    ShapeSide, ShapedRamp, Slice, Speed, StreamFor, StreamHandle, StreamRequest, VoiceId,
    VoiceStart, total_frames,
};
use openlab_core::stage_link::FileId;
use openlab_core::{
    Action, AudioDomain, AuditionOutput, AuditionOutputs, BrokenReason, Cue, CueEngine, CueId,
    CueKind, CueLevels, CurveType, FadeCurve, FadeSpec, Input, LevelParam, PatchId, RampCurve,
    RampShape, RateLine, RunId, SampleTime, ShapeEval, StopFade, Workspace, db_to_gain,
    seconds_to_samples,
};

use super::media::{self, MediaCatalog, Probe};
use super::patches::Patches;
use super::plan::{PlanSpec, cue_slices, cue_slices_from};
use super::voice_ids::VoiceIds;

/// Most ids kept for the next meter read (meters are read at 30 Hz, so this is never reached in
/// practice; it bounds memory if they are not).
const GONE_LIMIT: usize = 4096;

/// What the control loop must do after the voice actions of one `handle` call.
#[derive(Default)]
pub struct Effects {
    /// Mixer commands, in the order the actions came (sent as one batch).
    pub commands: Vec<(SampleTime, CommandKind)>,
    /// What to do to the voices' effects, sent after `commands`, in order.
    pub chains: Vec<(SampleTime, ChainCommand)>,
    /// Feedback to hand to the engine at once (no sample of its own: failures).
    pub feedback: Vec<Input>,
    /// Feedback dated `at`, handed to the engine only once `now > at`.
    pub deferred: Vec<(SampleTime, Input)>,
    /// Notices for the operator (`code`, message, cue).
    pub notices: Vec<(&'static str, String, Option<CueId>)>,
    /// Media to probe again (a stream of it failed).
    pub reprobe: Vec<String>,
    /// Lines for the show log at `warn`.
    pub warnings: Vec<String>,
    /// Voices that play on from a sample later than planned by that many frames (run, sample,
    /// frames; negative: earlier), the disk having starved them or their device's clock having
    /// drifted from the master's: a Video cue's picture follows its sound.
    pub late: Vec<(RunId, SampleTime, i64)>,
    /// Voices of Video cues that go on from a point of their picture's plan (a seek), from the
    /// sample they start on, so many frames into the action's own time: whatever put that start
    /// off (a stream slow to fill, a pause), the picture goes on from there with them.
    pub began: Vec<(RunId, SampleTime, SampleTime)>,
    /// What a Video cue's picture tells of its run's length, end and devamp: handed on at once
    /// (`None`) or once that sample has passed. Kept apart from what the voices report, so
    /// those reports of a Video cue's voice can be dropped wherever they were made: the
    /// picture alone tells them, once.
    pub pictured: Vec<(Option<SampleTime>, Input)>,
    /// What became of the hand-overs of Video cues' runs to their cues' edited slices
    /// ([`SeekTo::Plan`]'s `hand_over`), for their pictures to follow.
    pub hand_overs: Vec<(RunId, HandOver)>,
}

impl Effects {
    /// Dates no command before `now`: what was worked out late falls together.
    pub fn not_before(&mut self, now: SampleTime) {
        for (at, _) in &mut self.commands {
            *at = now.max(*at);
        }
        for (at, _) in &mut self.chains {
            *at = now.max(*at);
        }
    }
}

/// What became of a Video cue's sound handed its picture's edited plan on a swap sample (the
/// sample is the hand-over's, so news of one replaced since is told apart).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HandOver {
    /// The moved voice swaps in on that sample: the picture takes the plan there.
    Swapped(SampleTime),
    /// Its stream was not ready by the swap's commit: nothing was sent, the old voice plays on,
    /// and the picture plans the hand-over again a lead later.
    Late(SampleTime),
    /// Given up (its stream never got ready in time, could not be made, or its file is lost):
    /// the old voice plays on with the run, picture and sound on their old plan.
    Dropped(SampleTime),
}

impl Effects {
    /// A Video cue's picture tells the cue engine `input` now.
    pub fn picture_says(&mut self, input: Input) {
        self.pictured.push((None, input));
    }
}

/// The environment voice actions are carried out in.
pub struct Env<'a> {
    /// The doc the voices belong to: new ids are recorded as its, and patch slots are its.
    pub doc: super::DocId,
    pub ws: &'a Workspace,
    /// What the runs of `ws` were set to for the moment.
    pub engine: &'a CueEngine,
    pub media: &'a MediaCatalog,
    pub streamer: &'a mut DiskStreamer,
    pub patches: &'a Patches,
    /// The open audio inputs, for Mic cues' voices.
    pub inputs: &'a super::inputs::InputTable,
    /// Where new voice ids come from (shared by the engine, not the voice table).
    pub ids: &'a mut VoiceIds,
    /// The master clock's rate: the frames every count here is in.
    pub rate: NonZeroU32,
    /// Each output device's rate, by output key: a voice's stream is made at its patch's
    /// device's.
    pub rates: &'a [u32],
    /// The mixers' cue outputs: the widest a voice can be.
    pub cue_outputs: usize,
    /// The scheduling time of the call.
    pub now: SampleTime,
    /// The commit window: a voice start dated before `now + window` is in it; one later waits
    /// (a later stop must be able to reach it).
    pub window: SampleTime,
    /// While the primary device is away: the sample its mixer renders first when it is back.
    /// Stops of the voices on it are dated there (see [`Voices::stop_date`]).
    pub floor: Option<SampleTime>,
}

impl Env<'_> {
    /// `at`, or the soonest sample there is for what the engine worked out late. While the primary
    /// device is away, its commands are dated on `floor` instead.
    fn soonest(&self, at: SampleTime) -> SampleTime {
        match self.floor {
            None => at.max(self.now),
            Some(_) => at,
        }
    }
}

/// Whether the cue engine still holds a run of a cue: a show run that is not broken, or the
/// cue's preview.
pub type Held<'a> = &'a dyn Fn(CueId, RunId) -> bool;

/// A mixer command for a voice that is not in the mixer yet, replayed when it starts.
#[derive(Clone, Debug)]
enum Queued {
    /// On `fade.curve`, or on a Fade cue's curve (`shape`; `fade.curve` is then linear).
    Ramp {
        target: GainTarget,
        gain: f32,
        fade: Fade,
        shape: Option<Arc<RampShape>>,
    },
    Devamp {
        stop: bool,
    },
}

enum Phase {
    /// Not in the mixer yet. `prepared` is `None` while the file's probe has not answered;
    /// `start` is set once the engine has started it; `paused` holds it.
    Waiting {
        prepared: Option<Box<Ready>>,
        start: Option<SampleTime>,
        paused: bool,
        queue: Vec<(SampleTime, Queued)>,
    },
    /// Started in the mixer (its start may still be ahead in the mixer's queue).
    Playing,
    /// Ended in the mixer while a pause was pending or in force: kept so the resume that follows
    /// can report the end with the fresh run (M2-E (a)).
    Ended,
}

pub struct VoiceRec {
    pub cue: CueId,
    pub run: RunId,
    pub preview: bool,
    /// Where its sound goes: its cue's own patch (`Unchanged`, every voice of the show's), or
    /// what its audition began with, which nothing done to the cue since changes.
    outlet: AuditionOutput<PatchId>,
    phase: Phase,
    stream: Option<StreamHandle>,
    /// Offset into the action the voice started at, and the sample it started on.
    offset: SampleTime,
    start_at: SampleTime,
    /// Frames the voice plays from `offset` (`None`: it loops until devamped).
    total: Option<u64>,
    paused_at: Option<SampleTime>,
    paused_frames: u64,
    /// The sample of the latest resume (a re-key).
    resumed_at: Option<SampleTime>,
    stream_failed: bool,
    /// Its stream failed while it played and the file was asked to be probed again; the voice
    /// plays out what the stream read, and its run fails at its end.
    stream_probed: bool,
    /// The file its stream reads (the cue's file when the record was made, which a relink
    /// since does not change): probed again when the stream fails.
    media: Option<String>,
    /// That file as its stream was made from it (known once it has a stream, and for a move to
    /// another device or a seek, the voice's it moves from): a move or a seek reads it again,
    /// not its cue's file.
    source: Option<Arc<Source>>,
    /// Loaded: its stream made again at the rate its run was set to live, filling beside the one
    /// it has ([`Voices::follow_live_rates`]).
    again: Option<Box<Made>>,
    /// Made by a seek of a voice whose cue was pointed at another file since it started: it
    /// plays that file with that voice's plan (`planned`), not the cue's trims and slices,
    /// which are the new file's from its next start.
    keeps_plan: bool,
    /// The id it had before its latest resume: the only old id the mixer can still report an
    /// event under (an end before that resume applied). Older ones go with the next meter read.
    prev_id: Option<VoiceId>,
    /// Voice-meter reads in a row that did not list this started voice (reconciliation).
    pub absent: u8,
    /// A meter read has listed it: the mixer took the start.
    listed: bool,
    /// The slice table it plays (from its start offset), for its length after a devamp.
    table: Vec<Slice>,
    /// The `stop` of the latest devamp sent for it.
    devamp_stop: bool,
    /// Table frames played when each accepted devamp leaves its loop, in order: where the file
    /// position jumps on (see [`VoiceRec::file_frame`]).
    cuts: Vec<u64>,
    /// Its start waited for the file's probe, since this sample (`now`).
    held: Option<SampleTime>,
    /// Its start is held with a cue sequence that waits for a picture to open, and the sample
    /// the sequence dated it: it is not put in the mixer until the sequence opens the gate
    /// (`Voices::open_gate`).
    gate: Option<(u64, SampleTime)>,
    /// The cue engine's count of its run less its own position (`offset` plus frames played):
    /// how much later than the engine dated it the voice started (held by its probe, a move's
    /// stream late), or, for a voice a seek of its run could not take over from, less than 0
    /// (the engine counts that run from the seek's start).
    delay: i64,
    /// The id its `StartVoice` was sent with: a rejection under that id refused the start, so
    /// the voice never played (any other rejection is of a resume).
    start_id: Option<VoiceId>,
    /// The mixer patch slot it plays through: the one its start was routed through, or the one
    /// it was moved to when its cue's patch changed ([`Voices::follow_patches`]).
    slot: Option<u16>,
    /// It plays in the primary device's mixer (as taken until it starts): only that mixer
    /// stands still during the primary's outage ([`Voices::stop_date`]).
    on_primary: bool,
    /// The workspace patch `slot` belongs to.
    patch: Option<PatchId>,
    /// Slots it was moved off: its crossfade out of them may still be playing, so they count as
    /// in use until the mixer reports it settled after every move sent (`moves`) or the voice
    /// ends (at most one per patch slot).
    former: Vec<u16>,
    /// `MoveVoice`s sent for it (wrapping), matched against the mixer's `Event::MoveEnded`.
    moves: u32,
    /// Its cue outputs below this have their levels; those from here on were silenced at its
    /// start, beyond the outputs of the patch it started on ([`voice_start`]).
    levelled: usize,
    /// It starts at this frame of the file (a seek, or a load there), not at `offset` (then 0).
    file: Option<u64>,
    /// The elapsed time it shows on its start: `offset`, or for a start at a file frame, how far
    /// into the action that frame is when the cue plays from the top.
    shown: u64,
    /// Made by a seek: it waits for its stream to be primed (at most [`SEEK_PRIME_WAIT`]) so
    /// the move crossfades rather than drops out, and fades in over [`SEEK_CROSSFADE`].
    moved: bool,
    /// The voice a seek moves from, playing on until this one starts and then fading out.
    replaces: Option<VoiceId>,
    /// Moved elsewhere by a seek: it is fading out (or going) and stands for no run; its end
    /// is reported to no one.
    retired: bool,
    /// A seek of this voice swaps no earlier than this sample: one crossfade at a time, so a
    /// burst of seeks never has more than two of the cue's voices sounding.
    swap_after: SampleTime,
    /// How the voice it `replaces` fades out when the seek is let go of before it swaps.
    release_fade: Fade,
    /// Made by a move to another device (`Action::RelocateVoice`): it goes on from where the
    /// voice it moves from is, so it shows that voice's elapsed time (`shown`, set when it is
    /// made) and starts on its planned sample, not before it is in the commit window.
    relocated: bool,
    /// The table a move to another device plays ([`move_plan`]), a scrub or a Video cue's seek
    /// ([`SeekTo::Plan`]), at the rate it is in, instead of one planned from `offset` or `file`.
    rest: Option<(Vec<Slice>, u32)>,
    /// A move to another device whose stream is late is planned again until this sample, then
    /// given up ([`SEEK_PRIME_WAIT`] after its first planned swap).
    swap_limit: SampleTime,
    /// A move to another device given up (its stream was not ready in time) is tried again
    /// from this sample on (`Voices::take_due_moves`).
    retry_at: Option<SampleTime>,
    /// Paused before a move to its cue's edited slices swapped in: tried again from the resume
    /// (`Voices::keep_for_resume`).
    edit_waits: bool,
    /// Moves of its run given up so far: each retry waits twice as long as the one before.
    gave_up: u32,
    /// Made by a move to another device: the voice it moves from (kept when a pause lets that
    /// one go before the swap, unlike `replaces`), whose devamp answers are this run's.
    moved_from: Option<VoiceId>,
    /// Devamps sent to it while a move to another device took over its run, not yet answered:
    /// the move does not swap until they are ([`Voices::moved_devamp_answer`]).
    devamps_out: u8,
    /// A move to another device whose old voice has nothing left to play by the swap since a
    /// devamp's answer (it leaves its loop, or stops, first): given up on the next tick.
    nothing_left: bool,
    /// How many master frames its sound has played more than its position counts from its
    /// device's clock drifting against the master's (fewer: negative), as read on the last
    /// tick (`Voices::note_drifts`). 0 on the primary.
    drift: i64,
    /// Master frames its sound has fallen behind its position by underrunning (each
    /// `UnderrunEnded`): a starved voice plays on late, it does not skip.
    late: u64,
    /// The drift of the voices of its run it was moved on from (to another device), which its
    /// table already starts after: its run's sound is this plus `drift` past the master clock
    /// (a Video cue's picture follows the sum).
    carried_drift: i64,
    /// Master frames it was told to play further into its source than its position counts
    /// (fewer: negative) by slipping (`CommandKind::SlipVoice`): a Video cue's sound following
    /// its picture paced by a display.
    slipped: i64,
    /// The slips of the voices of its run it was moved on from, which its table already starts
    /// after, as `carried_drift`.
    carried_slip: i64,
    /// Its table's frames (its device's) against the master clock's.
    scale: Scale,
    /// The speed it plays its file at, once it started or took over from a voice: an edit of
    /// its cue's rate is a `wish` until a voice at that rate takes over.
    speed: Option<Speed>,
    /// The rate an edit or a Fade cue has moved its run to, or moves it to (see `rate.rs`).
    wish: Option<rate::Wish>,
    /// It glides: the rate it plays its table at (then in frames of the file) along the frames
    /// it plays.
    line: Option<Arc<RateLine>>,
    /// It glides and its table or its cuts changed since its stream was made: it is replaced.
    redo: bool,
    /// Following its run's rate was given up for good: it plays on as it is.
    rate_given_up: bool,
    /// Taking over from a voice with a devamp answered: frames of its table to where it leaves
    /// that loop, told again as it starts (at another rate that is another sample).
    leaves: Option<u64>,
    /// Where it is paused, by the plan it had then: what each edit of its cue's times is planned
    /// from until the resume ([`replan::Frozen`]).
    frozen: Option<Box<replan::Frozen>>,
    /// The time and loops its table was planned from (`None`: not known, a table handed on
    /// from elsewhere without them), for an end time edited while it plays.
    planned: Option<Box<Planned>>,
    /// A move following its cue's edited plan whose table starts on a seam of that plan at the
    /// swap (a loop set to end where the sound is then): the voices swap with no crossfade.
    hard_swap: bool,
    /// A Video cue's seek handing it its picture's edited plan (`SeekTo::Plan`'s `hand_over`):
    /// it swaps in on its start exactly, once that is in the commit window, or tells its
    /// picture it is late; given up at `swap_limit`.
    hands_over: bool,
    /// Its run's built-in fades, once a voice of the run has started (or taken from the voice
    /// it moves from): its start, or a move's, plays them.
    fades: Option<Box<Fades>>,
    /// Its source's channels, once it is in the mixer.
    channels: u16,
    /// The effects it plays through; `None` for a cue that never had any.
    rack: Option<Box<chains::Rack>>,
    /// It was told to stop, its effects ringing on.
    released: bool,
    hushed: hush::Hushed,
    /// The mixer lists it as only ringing, though its end was not reported yet.
    rings_untold: bool,
}

/// Frames of a voice's device against frames of the master clock. Every conversion between a
/// voice's table (device frames) and the core's count (master frames) goes through here: one
/// rational rounding of the whole count each time, so nothing builds up pass after pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scale {
    master: u32,
    local: u32,
}

impl Scale {
    pub(super) fn new(master: u32, local: u32) -> Self {
        Scale { master, local }
    }

    /// The device's rate.
    pub(super) fn local_rate(self) -> u32 {
        self.local
    }

    /// The master clock's rate.
    pub(super) fn master_rate(self) -> u32 {
        self.master
    }

    /// Both clocks run at one rate: every conversion is the count itself.
    pub(super) fn is_same(self) -> bool {
        self.master == self.local
    }

    /// Master frames as device frames.
    pub(super) fn local(self, master: u64) -> u64 {
        openlab_audio::frames_at_rate(master, self.master, self.local)
    }

    /// Device frames as master frames.
    pub(super) fn master(self, local: u64) -> u64 {
        openlab_audio::frames_at_rate(local, self.local, self.master)
    }
}

/// A cue's seeks prepare at most one stream per this many seconds: a burst of seeks (a stuck
/// key, a hostile client) replaces the one waiting instead of opening a stream each, so it can
/// never use up the streamer's open-stream limit or its memory.
pub const SEEK_PREPARE_INTERVAL: f64 = 0.05;

/// How long a seek's crossfade lasts: the voice it moves from fades out while the moved one
/// fades in, linear both, so the jump does not click.
pub const SEEK_CROSSFADE: f64 = 0.01;

/// The longest a seek of a playing voice waits for its stream at the new point to be primed,
/// the old voice playing on meanwhile; after it the move is made anyway and plays once the disk
/// has caught up (an underrun, silence, rather than a sound that never moves).
pub const SEEK_PRIME_WAIT: f64 = 0.25;

/// How far ahead a move to another device swaps the voices: the old device plays on meanwhile,
/// so the new one's stream can be read and primed from the point where the sound then is, and
/// the two crossfade in step. Short enough to be heard as at once.
pub const MOVE_LEAD: f64 = 0.1;

/// How long after a move to another device is given up (its stream not ready in time) it is
/// tried again; doubled after each give-up of the same run, at most 16 times this.
pub const MOVE_RETRY: f64 = SEEK_PRIME_WAIT;

/// The notice code of a cue whose voice ran out of audio from the disk.
pub const UNDERRUN: &str = "underrun";
/// Code of the notice of a voice that ended as asked (stopped, or at its out point) after its
/// stream failed and before the damage played: the cue did not break, so the operator is told.
pub const STREAM_FAILED_AHEAD: &str = "stream_failed_ahead";
/// Code of the notice of a movie that broke its running cue: its sound could not be read on.
pub const MOVIE_LOST: &str = "movie_lost";
/// Its English text (the same every time, so a client counts the repeats as one entry).
pub const UNDERRUN_TEXT: &str = "the disk could not keep up with a cue; it plays late from here";

/// What a voice's stream is made from where that is not its cue as it is now.
#[derive(Default)]
struct Reads {
    /// The file its stream reads.
    own: Option<Arc<Source>>,
    /// The plan to read it with.
    kept: Option<Box<Planned>>,
    /// The speed its run plays at.
    speed: Option<Speed>,
    /// The run it is for: with no `speed` yet, one it was set to live counts.
    run: Option<RunId>,
    /// Gliding: its rate along the frames it plays, and the fades its stream then makes.
    line: Option<Arc<RateLine>>,
    fades: Option<Fades>,
    /// Where its voice's sound goes, whose device's rate it is made at.
    outlet: AuditionOutput<PatchId>,
}

/// Where a voice's stream starts.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StartAt {
    /// Device frames into the action, loops unrolled (a start, a load to time).
    Offset(u64),
    /// A frame of the file at the device rate (a seek).
    File(u64),
    /// This slice table at this rate: what the voice a move to another device replaces still
    /// had to play.
    Table(Vec<Slice>, u32),
}

/// Where a seek moves a run's voice to.
pub enum SeekTo {
    /// A frame of the file at the master rate (an Audio cue's seek): its slices are planned from
    /// there.
    File(u64),
    /// A time of the action ([`Voices::scrub`]), or a Video cue's seek: `table` (at `rate`) is the
    /// rest of the plan (its picture's) from the point,
    /// `offset` frames into its action, so picture and sound go on in one plan; `paused` while
    /// its picture is held there (the moved voice waits for the resume, even with no voice
    /// left to move). `planned`: what that plan is planned from now, when its cue's slices or
    /// counts were edited (else the voice it moves from keeps its own). `hand_over`: a playing
    /// picture takes the edited plan only once its sound does, so the moved voice swaps in on
    /// its sample exactly or not at all (never late, which would put the picture back over
    /// what it has shown): a stream not ready then is told ([`HandOver::Late`]) until this
    /// sample, then given up.
    Plan {
        table: Vec<Slice>,
        rate: u32,
        offset: u64,
        paused: bool,
        planned: Option<Planned>,
        /// The speed that plan plays at.
        speed: Speed,
        /// It plays at a rate that moves, this one from the voice's start (`table` is then in
        /// frames of the file, `speed`'s rate 1).
        line: Option<Arc<RateLine>>,
        hand_over: Option<SampleTime>,
    },
}

/// A move to another device planned for one swap sample: the table the new voice plays (what
/// the old one still has to play from then), where in the action that is, and the elapsed time
/// it shows there.
struct MovePlan {
    /// At the old voice's device rate, `rate`.
    table: Vec<Slice>,
    rate: u32,
    offset: u64,
    shown: u64,
    /// The drift the old voice's run carried by then (see [`VoiceRec::carried_drift`]).
    carried_drift: i64,
    /// Likewise its slips (see [`VoiceRec::carried_slip`]).
    carried_slip: i64,
    /// What the table was planned from: the old voice's plan, or its cue's edited plan.
    planned: Option<Box<Planned>>,
    /// It follows its cue's edited plan (`replan::replan_plan`), not the old voice's.
    edited: bool,
    /// The new plan starts on a seam of its own at the swap (see [`VoiceRec::hard_swap`]).
    seam: bool,
    /// The speed the table plays at, gliding along `line` if given.
    speed: Option<Speed>,
    line: Option<Arc<RateLine>>,
    /// See [`VoiceRec::leaves`].
    leaves: Option<u64>,
}

/// Plans the move of voice `o` to another device on sample `swap` from its own state there:
/// where its sound is in its table, the devamp cuts it has been given and whether the latest
/// stops it. `None` when it has nothing left to play by then (it ended, or will have).
fn move_plan(o: &VoiceRec, swap: SampleTime) -> Option<MovePlan> {
    let here = o.position(swap.max(o.start_at)).unwrap_or(o.offset);
    let played = here.saturating_sub(o.offset);
    let table = rest_of_table(&o.table, &o.cuts, o.devamp_stop, o.table_point(played))?;
    Some(MovePlan {
        table,
        rate: o.scale.local,
        // The core's count goes on from the master clock's place; only the table follows
        // the sound.
        offset: here,
        shown: o.shown.saturating_add(played),
        carried_drift: o.carried_drift.saturating_add(o.drift),
        carried_slip: o.carried_slip.saturating_add(o.slipped),
        planned: o.planned.clone(),
        edited: false,
        seam: false,
        speed: o.speed,
        line: None,
        leaves: None,
    })
}

impl VoiceRec {
    /// Takes `plan` as what this move to another device plays, the core counting the run
    /// `counted` frames in on its swap.
    fn take_move_plan(&mut self, plan: MovePlan, counted: u64, fx: &mut Effects) {
        self.offset = plan.offset;
        self.rest = Some((plan.table, plan.rate));
        self.shown = plan.shown;
        self.delay = signed_diff(counted, plan.offset);
        self.carried_drift = plan.carried_drift;
        self.carried_slip = plan.carried_slip;
        self.planned = plan.planned;
        self.fades = rate::fades_at(self.fades.take(), self.speed, plan.speed);
        (self.speed, self.line) = (plan.speed, plan.line);
        self.frozen = (self.frozen.take()).filter(|f| f.plays_at(plan.speed));
        self.leaves = plan.leaves;
        // An edited plan: a length told for the run before (a device move's, the old voice's
        // after a devamp) is not this plan's. The voice tells its own as it starts.
        if plan.edited && !self.preview {
            fx.feedback.push(Input::ActionLengthUnknown {
                cue: self.cue,
                run: self.run,
            });
        }
        self.hard_swap = plan.seam;
    }

    /// The sample its start, or its latest pause or resume, is dated: nothing for it is dated
    /// earlier.
    fn began(&self) -> SampleTime {
        (self.start_at)
            .max(self.resumed_at.unwrap_or(0))
            .max(self.paused_at.unwrap_or(0))
    }

    /// Its sound is `late` frames further behind the cue engine's count of its run than it was
    /// (ahead: negative): the engine is told the run's length anew, so its end stays the voice's.
    fn put_back(&mut self, late: i64, fx: &mut Effects) {
        if late == 0 {
            return;
        }
        self.delay = self.delay.saturating_add(late);
        if let Some(total) = self.total
            && !self.preview
        {
            let frames = (self.offset)
                .saturating_add(total)
                .saturating_add_signed(self.delay);
            fx.feedback.push(Input::ActionLength {
                cue: self.cue,
                run: self.run,
                frames,
            });
        }
    }

    /// The frame of its table (its device's frames) its sound has reached once its position
    /// is `played` master frames past its start: its device's drift and its slips on, its
    /// underruns back.
    /// Everything compared with its table (its devamp cuts, a move's plan, the file position,
    /// the rest after a loop) is counted so, or a move would replay (or skip) the difference.
    fn table_point(&self, played: u64) -> u64 {
        let local = self.scale.local_rate();
        rate::reached(self.line.as_deref(), self.heard(played), local)
    }
}

/// A stream ready for a voice.
struct Ready {
    /// Its frames and slice table are at `rate`.
    stream: PreparedStream,
    /// The slice table it plays (a gliding one's stream has one slice of the frames played).
    table: Vec<Slice>,
    /// Frames its table plays, in master frames (`None`: it loops until devamped).
    total: Option<u64>,
    /// Its device's frames against the master clock's (`local`: the rate it was made for).
    scale: Scale,
    /// The speed its file is played at.
    speed: Speed,
    /// The time and loops its table was planned from, when planned from its cue.
    planned: Option<Box<Planned>>,
    /// The file it reads.
    source: Option<Arc<Source>>,
}

impl Ready {
    /// Which file its stream has open, for a movie on a volume that tells.
    fn file_open(&self) -> Option<FileId> {
        self.source.as_deref()?.kept()?.id()
    }
}

/// A file a voice's stream reads: its probe and what the disk worker opens. The catalog may
/// forget a file once no cue names it (a relink), while a voice still plays it.
pub(super) struct Source {
    probe: Arc<media::Ready>,
    /// Never `Media::Reader` (it cannot be read twice).
    media: Media,
}

impl Source {
    /// Its file as its streams keep it, for a movie's sound.
    fn kept(&self) -> Option<&KeptFile> {
        match &self.media {
            Media::Track(t) => Some(&t.kept),
            _ => None,
        }
    }

    /// `None` for a reader, which cannot be opened again.
    fn of(probe: &Arc<media::Ready>, media: &Media) -> Option<Arc<Self>> {
        Some(Arc::new(Source {
            probe: Arc::clone(probe),
            media: reopen(media)?,
        }))
    }

    /// Sound track `track` of the movie `file`, read from the very file this one reads.
    pub(super) fn of_track(&self, file: &media::PictureReady, track: u32) -> Option<Arc<Self>> {
        let Media::Track(t) = &self.media else {
            return None;
        };
        let (probe, media) = file.sound_media(track, t.kept.clone())?;
        Some(Arc::new(Self { probe, media }))
    }

    /// Whether it is a movie's sound, whose picture reads the same file.
    fn is_movie(&self) -> bool {
        matches!(self.media, Media::Track(_))
    }

    /// Whether it is a live input (a Mic cue's), which ends only when its input goes.
    fn is_live(&self) -> bool {
        matches!(self.media, Media::Live(_))
    }

    /// The probe and media to make another stream of it from. `None` for a live input: a
    /// stream of it taps what the cue reads now.
    fn open(&self) -> Option<(Arc<media::Ready>, Media)> {
        if self.is_live() {
            return None;
        }
        Some((Arc::clone(&self.probe), reopen(&self.media)?))
    }
}

/// What a move whose file can no longer be opened may read instead (`Voices::lost_file`).
enum Other {
    /// The cue's own file now: another file of the same sound (same channels, rate and length).
    Same(Arc<Source>),
    /// The cue's file is still being probed: it may be.
    Probing,
    /// None.
    Not,
}

/// What record `r` may read in place of its file: the cue's own file, if it is another file
/// (relinked since) whose probe matches the one `r` kept, so the rest of its plan lines up.
/// A different sound in the same layout is not told apart; the operator pointed the cue at it.
fn other_file(r: &VoiceRec, env: &Env<'_>) -> Other {
    let (Some(kept), Some(c)) = (&r.source, cue_of(env, r.cue)) else {
        return Other::Not;
    };
    match priming::cue_file(c, r.outlet, env) {
        Ok((ready, media))
            if ready.path != kept.probe.path && ready.probed.info == kept.probe.probed.info =>
        {
            Source::of(&ready, &media).map_or(Other::Not, Other::Same)
        }
        Err(PrepError::Pending) => Other::Probing,
        _ => Other::Not,
    }
}

/// `media` to be read again by another stream.
fn reopen(media: &Media) -> Option<Media> {
    match media {
        Media::Path(p) => Some(Media::Path(p.clone())),
        Media::Preloaded(p) => Some(Media::Preloaded(Arc::clone(p))),
        Media::Track(t) => Some(Media::Track(t.clone())),
        Media::Timecode(s) => Some(Media::Timecode(*s)),
        // Another tap on the same input.
        Media::Live(spec) => Some(Media::Live(spec.clone())),
        Media::Reader(..) => None,
    }
}

/// A stream made for a voice.
struct Made {
    ready: Box<Ready>,
    /// The elapsed time it shows at its start (see [`VoiceRec::shown`]).
    shown: u64,
}

impl VoiceRec {
    /// In a mixer and what its run sounds by: no preview, and not replaced by another.
    fn is_sounding(&self) -> bool {
        matches!(self.phase, Phase::Playing) && !self.preview && !self.retired
    }

    /// The failure to report for this voice: `StartFailed` if it never produced any audio (a
    /// start not yet in the mixer, or a stream that failed before writing a frame), so the cue
    /// engine skips the cue (QLab P5/G2); else `ActionFailed`. A loaded voice that was
    /// never started stays `ActionFailed` (the cue is loaded, not playing).
    fn failure(&self, reason: BrokenReason) -> Input {
        // A voice moved by a seek is the cue's sound going on: it played before.
        let unplayed = !self.moved
            && match &self.phase {
                Phase::Waiting { start, .. } => start.is_some(),
                // `frames_written` counts frames the disk worker put in the ring, not frames the
                // mixer played: frames in the ring are about to sound (or have), so a failure after
                // any was written is taken as during play. A prime fills the ring before the start,
                // but a prime whose stream failed is dropped every tick (`poll_streams`) and is never
                // handed to a start, so it cannot make an unplayed start look played.
                Phase::Playing => self.stream.as_ref().is_none_or(|h| h.frames_written() == 0),
                Phase::Ended => false,
            };
        failure(self.cue, self.run, reason, unplayed)
    }

    /// The notice that its movie broke its cue; none for another voice, whose cue's state says
    /// what happened to its file.
    fn movie_lost(&self) -> Option<(&'static str, String, Option<CueId>)> {
        self.source.as_ref().filter(|s| s.is_movie())?;
        let text = "the Video cue's movie can no longer be read (it was changed or is damaged); \
                    the cue was stopped";
        Some((MOVIE_LOST, text.to_owned(), Some(self.cue)))
    }

    /// A move to another device or to an edited plan, or an Audio cue's seek, reading the file
    /// its voice plays: a stream that cannot open it is dealt with as the move goes on
    /// (`Voices::lost_file`), as the voice it moves from may play on. A Video cue's seek has
    /// moved its picture already, and its file is kept open: one that cannot be read there now
    /// fails the run, never leaving the sound apart from the picture.
    fn reads_kept(&self) -> bool {
        self.relocated
            || self.hands_over
            || (self.moved && self.source.as_ref().is_some_and(|s| !s.is_movie()))
    }

    /// The movie its stream made ahead reads: another made in its place reads the same file, as
    /// its picture was opened with it.
    fn ahead(&self) -> Option<Arc<Source>> {
        match &self.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } => p.source.clone().filter(|s| s.is_movie()),
            _ => None,
        }
    }

    /// What its stream is made from ([`Voices::prepare`]).
    fn reads(&self) -> Reads {
        Reads {
            own: self.source.clone().or_else(|| self.ahead()),
            kept: self.planned.clone().filter(|_| self.keeps_plan),
            speed: self.speed,
            run: Some(self.run),
            line: self.line.clone(),
            fades: self.fades.as_deref().copied(),
            outlet: self.outlet,
        }
    }

    /// The speed it plays at, or for a voice not started yet its prepared stream's.
    fn speed_now(&self) -> Option<Speed> {
        match &self.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } => Some(p.speed),
            _ => self.speed,
        }
    }

    /// Where its stream starts, as planned for it.
    fn plan_of(&self) -> StartAt {
        match (&self.rest, self.file) {
            (Some((table, rate)), _) => StartAt::Table(table.clone(), *rate),
            (None, Some(frame)) => StartAt::File(frame),
            (None, None) => StartAt::Offset(self.offset),
        }
    }

    /// Position in the action on rendered sample `t`, while playing.
    fn position(&self, t: SampleTime) -> Option<u64> {
        if !matches!(self.phase, Phase::Playing) || t < self.start_at {
            return None;
        }
        let until = self.paused_at.filter(|&p| p <= t).unwrap_or(t);
        let played = until
            .saturating_sub(self.start_at)
            .saturating_sub(self.paused_frames);
        Some(self.offset.saturating_add(played))
    }
}

/// A prepared stream kept ready for a cue near the playhead.
struct Prime {
    ready: Box<Ready>,
    sig: Sig,
}

/// What a primed stream was built from; it is used only while the cue still matches.
#[derive(Clone, Debug, PartialEq)]
struct Sig {
    media: String,
    probe: usize,
    /// Built from the preloaded samples: a stream primed from disk before a preload landed is
    /// replaced, and one primed from memory is when the preload is released.
    preloaded: bool,
    start: u64,
    end: Option<u64>,
    marks: Vec<(u64, openlab_core::PlayCount)>,
    last: openlab_core::PlayCount,
    speed: Speed,
}

#[derive(Default)]
pub struct Voices {
    /// The Timecode output override: Timecode voices sound nothing while set.
    timecode_muted: bool,
    recs: HashMap<VoiceId, VoiceRec>,
    by_run: HashMap<RunId, VoiceId>,
    /// Old id of a re-keyed voice → (current id, the run it had).
    aliases: HashMap<VoiceId, (VoiceId, RunId)>,
    primes: HashMap<CueId, Prime>,
    /// Starts that used a primed stream (a cold start prepares one on the spot).
    prime_hits: u64,
    /// Ids that left since the last voice-meter read, and their cue: the read reports them once
    /// more.
    gone: Vec<(VoiceId, CueId)>,
    /// Ids a lost device cut: the peaks their mixer still holds from before the loss are never
    /// reported (their cues make no sound any more). Kept while the id can still be named.
    unmetered: HashSet<VoiceId>,
    /// Per cue, the sample before which a seek (or a load at a point of the file) prepares no
    /// stream ([`SEEK_PREPARE_INTERVAL`]).
    seek_gate: HashMap<CueId, SampleTime>,
    /// No pause of the call being carried out is dated earlier ([`Voices::hold_together`]).
    hold: SampleTime,
    /// A show cue's record left since the last [`Voices::take_freed`]: a priming pass skips a
    /// cue that still has one, so the one after it is gone may prime the cue again.
    freed: bool,
    /// While set, starts are held with this sequence (`Voices::apply_gated`).
    gating: Option<u64>,
    /// Voices let go for one that took over their run (or was to), which they sound on for: their
    /// effects, or a stop's fade.
    trails: HashMap<VoiceId, RunId>,
    /// Voices without effects crossfading out to the one that took over their run, and the sample
    /// they are gone by: a stop of the run that is over sooner takes them with it.
    outgoing: HashMap<VoiceId, (RunId, SampleTime)>,
    /// Voices that are over and whose effects ring on.
    rings: HashMap<VoiceId, chains::Ring>,
    /// Runs with effects whose own voice is over, until the cue engine was told that nothing of
    /// them sounds any more.
    left: BTreeMap<RunId, chains::Left>,
    /// Per cue that may start, its effects with their chain made ahead (`Voices::chains_ahead`).
    spares: HashMap<CueId, Box<chains::Rack>>,
    /// Those whose chains are to be asked for, most urgent first.
    ahead: Vec<CueId>,
    /// The sample the values Fade cues move are sent on next.
    next_step: SampleTime,
    /// The voices are auditions' ([`Voices::for_auditions`]).
    auditions: bool,
    /// Runs a hush has reached: a voice they get is not heard ([`Voices::hush`]).
    hushed: BTreeSet<RunId>,
    /// See [`Voices::hush_starts`].
    starts_hushed: bool,
    /// See [`Voices::hush_starts_of`].
    starts_covered: VecDeque<(hush::Until, Arc<hush::Cover>)>,
    /// What a playlist's crossfade does to its cues' runs, by run (`playlist.rs`).
    crosses: HashMap<RunId, playlist::Cross>,
    /// Where the voices the action under way makes go ([`Voices::apply_audition`]).
    outlet: AuditionOutput<PatchId>,
}

/// Why a move could not be made in step (`Voices::give_up_move`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GiveUp {
    /// Nothing of the old voice is left by the swap: not tried again.
    Ended,
    /// Its stream was not ready by `swap_limit`.
    Late,
    /// Its stream could not be made (the open-stream limit).
    NoStream,
    /// Its stream could not open the file the voice plays (moved, deleted or changed since its
    /// probe). Tried again later only if `retry` (the cue's own file is still being read, and
    /// may be the same sound); otherwise only when something changes (an edit, a device).
    Lost { retry: bool },
    /// As `Lost`, but the cue's own file now is another of the same sound (relinked to where
    /// the file was moved): the old voice reads that from now on, and the move is tried again
    /// at once, untold.
    Reread,
    /// A Video cue's hand-over its picture takes back (planned again, or something else came
    /// for the run first): untold, and tried again at once if `retry`.
    Withdrawn { retry: bool },
}

/// Why a voice could not be prepared.
enum PrepError {
    /// The probe has not answered yet: wait for it.
    Pending,
    /// Nothing to play (an offset at or past the end).
    Empty,
    Failed,
}

impl Voices {
    pub fn new() -> Self {
        Self::default()
    }

    /// The table of a doc's auditions, apart from the show's: nothing that goes through the
    /// show's voices, primes or seeks finds an audition, nor the other way round.
    pub fn for_auditions() -> Self {
        Self {
            auditions: true,
            ..Self::default()
        }
    }

    /// Each playing voice takes its device's drift now, `drift(id)` in master frames (where a
    /// move to another device plans from).
    pub fn note_drifts(&mut self, drift: impl Fn(VoiceId) -> f64) {
        for (&id, r) in &mut self.recs {
            if matches!(r.phase, Phase::Playing) {
                // `as` saturates; no clock drifts anywhere near that far.
                r.drift = drift(id).round() as i64;
            }
        }
    }

    /// The drift voice `voice`'s run carried from the voices it was moved on from (see
    /// [`VoiceRec::carried_drift`]); 0 for an unknown one.
    pub fn carried_drift(&self, voice: VoiceId) -> i64 {
        self.recs.get(&voice).map_or(0, |r| r.carried_drift)
    }

    /// How far voice `voice`'s run's sound was slipped (its own and carried, master frames;
    /// see [`VoiceRec::slipped`]); 0 for an unknown one.
    pub fn slipped(&self, voice: VoiceId) -> i64 {
        self.recs
            .get(&voice)
            .map_or(0, |r| r.slipped.saturating_add(r.carried_slip))
    }

    /// Voice `voice` plays `frames` master frames further into its source (fewer: negative)
    /// from `now` on, by varispeed (`CommandKind::SlipVoice`), dated no earlier than its start
    /// or latest resume, so its commands never go back in time.
    pub fn slip(&mut self, voice: VoiceId, frames: i64, now: SampleTime, fx: &mut Effects) {
        let Some(r) = self.recs.get_mut(&voice) else {
            return;
        };
        if frames == 0 || !matches!(r.phase, Phase::Playing) {
            return;
        }
        r.slipped = r.slipped.saturating_add(frames);
        let at = now.max(r.began());
        fx.commands
            .push((at, CommandKind::SlipVoice { voice, frames }));
    }

    /// The voice of run `run` while it plays.
    pub fn playing(&self, run: RunId) -> Option<VoiceId> {
        let id = *self.by_run.get(&run)?;
        let r = self.recs.get(&id)?;
        matches!(r.phase, Phase::Playing).then_some(id)
    }

    /// Voice records alive (loaded, waiting, playing or kept for a resume).
    pub fn live(&self) -> usize {
        self.recs.len()
    }

    /// Stream handles held (voices and primes).
    pub fn streams(&self) -> usize {
        self.recs.values().filter(|r| r.stream.is_some()).count()
            + self
                .recs
                .values()
                .filter(|r| {
                    matches!(
                        r.phase,
                        Phase::Waiting {
                            prepared: Some(_),
                            ..
                        }
                    )
                })
                .count()
            + self.recs.values().filter(|r| r.again.is_some()).count()
            + self.primes.len()
    }

    /// The file run `run`'s voice reads, or its stream made ahead will.
    pub fn source_of(&self, run: RunId) -> Option<Arc<Source>> {
        let r = self.recs.get(self.by_run.get(&run)?)?;
        match &r.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } => p.source.clone(),
            _ => r.source.clone(),
        }
    }

    /// Whether run `run`, loaded, has its stream open and filled.
    pub fn loaded_open(&self, run: RunId) -> bool {
        (self.by_run.get(&run).and_then(|id| self.recs.get(id))).is_some_and(|r| {
            matches!(&r.phase, Phase::Waiting { prepared: Some(p), .. }
                if p.stream.handle.is_primed())
        })
    }

    /// Which file the sound of run `run`, loaded and not started, has open, if it is known, and
    /// how far into its action it was loaded.
    pub fn loaded_file(&self, run: RunId) -> Option<(FileId, SampleTime)> {
        let r = self.recs.get(self.by_run.get(&run)?)?;
        match &r.phase {
            Phase::Waiting {
                prepared: Some(p), ..
            } => Some((p.file_open()?, r.offset)),
            _ => None,
        }
    }

    /// Whether the sound of run `run` reads `file`, as far as can be told. Still to be opened:
    /// `true`, and it fails unheard if it then finds another ([`Self::file_refused`]).
    pub fn must_read(&self, run: RunId, file: FileId) -> bool {
        let source = self.source_of(run);
        (source.as_deref().and_then(Source::kept)).is_none_or(|kept| kept.must_be(file))
    }

    /// Whether the sound of run `run` found another file than [`Self::must_read`] asked for.
    pub fn file_refused(&self, run: RunId) -> bool {
        let source = self.source_of(run);
        (source.as_deref().and_then(Source::kept)).is_some_and(KeptFile::refused)
    }

    pub fn primed(&self) -> impl Iterator<Item = CueId> + '_ {
        self.primes.keys().copied()
    }

    /// Whether a show cue's record left since the last call (and clears it).
    pub fn take_freed(&mut self) -> bool {
        std::mem::take(&mut self.freed)
    }

    /// Starts that used a primed stream.
    pub fn prime_hits(&self) -> u64 {
        self.prime_hits
    }

    /// Whether `cue`'s primed stream reads preloaded samples (not the file).
    pub fn primed_from_memory(&self, cue: CueId) -> bool {
        self.primes.get(&cue).is_some_and(|p| p.sig.preloaded)
    }
}

mod actions;
mod chains;
mod end_time;
mod events;
mod hush;
mod live_rate;
mod playlist;
mod priming;
mod queries;
mod rate;
pub(in crate::control) use rate::{Wish, respeed};
mod replan;
mod scrub;

pub(super) use chains::{
    ChainCommand, EFFECT_FAULT, EFFECTS_FAILED, EFFECTS_OVER_BUDGET, Installed, Rack, dsp_kind,
};
pub(super) use end_time::{Planned, new_end};
pub(super) use hush::{Cover, Hush, Until};
pub(super) use replan::replanned;

impl VoiceRec {
    /// Notes that an accepted devamp leaves its loop on sample `at`. Answered again for the same
    /// devamp, so a cut is kept once; the table is at most `MAX_SLICES` long, which bounds the
    /// cuts a voice can have (each needs a loop).
    fn note_devamp_cut(&mut self, at: SampleTime) {
        let Some(played) = at.checked_sub(self.start_at) else {
            return;
        };
        let played = self.table_point(played.saturating_sub(self.paused_frames));
        if self.cuts.last().is_none_or(|&c| played > c) && self.cuts.len() < MAX_SLICES {
            self.cuts.push(played);
        }
    }

    /// The frame of the media file the voice is at when the action is `pos` frames in (the
    /// table starts at the action offset), in frames of the file at the master rate; `None`
    /// without a table or past its end.
    fn file_frame(&self, pos: u64) -> Option<u64> {
        let played = self.table_point(pos.saturating_sub(self.offset));
        // A devamp stop ends the voice on the loop's boundary: nothing is played after it.
        if self.devamp_stop && self.cuts.last().is_some_and(|&c| c <= played) {
            return None;
        }
        file_frame(&self.table, &self.cuts, played)
            .map(|f| in_file(self.scale.master(f), self.speed))
    }

    /// The action's length once a devamp leaves the loop it plays on sample `at`: where it is
    /// then, plus the rest of its table after that loop (nothing for a devamp stop). `None`
    /// while that rest loops for ever.
    fn length_after_devamp(&self, at: SampleTime) -> Option<u64> {
        let played = at
            .checked_sub(self.start_at)?
            .saturating_sub(self.paused_frames);
        let rest = if self.devamp_stop {
            0
        } else {
            let left = self.table_point(played);
            let rest = rest_after_loop(&self.table, left)?;
            // Counted as one stretch from the voice's start, so the rounding never adds up.
            self.between(left, left.saturating_add(rest))
        };
        Some(
            self.offset
                .saturating_add(played)
                .saturating_add(rest)
                .saturating_add_signed(self.delay),
        )
    }
}

/// Played frame `frame` of a voice at `speed` in frames of its file.
fn in_file(frame: u64, speed: Option<Speed>) -> u64 {
    speed.map_or(frame, |s| s.file_frame(frame))
}

/// The entry a voice is in after playing `rem` frames from the start of entry `from` on, and the
/// frames it is into that entry's plays. `None` past the end of a finite table.
fn walk(table: &[Slice], from: usize, rem: u64) -> Option<(usize, u64)> {
    let mut left = rem;
    for (k, s) in table.iter().enumerate().skip(from) {
        let len = match s.plays {
            Plays::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Plays::Infinite => u64::MAX,
        };
        if left < len {
            return Some((k, left));
        }
        left -= len;
    }
    None
}

/// Where in the media file (frames) a voice playing `table` is after `played` frames, given the
/// frames played when devamps left their loops (`cuts`, increasing). A devamp jumps to the first
/// entry of the slice after the loop's; the position runs on from that entry's start. `None`
/// without a table, past a finite table's end, or when a devamp left the table's last slice
/// (the voice ends there).
pub fn file_frame(table: &[Slice], cuts: &[u64], played: u64) -> Option<u64> {
    // The voice has played from entry `entry` since voice frame `from`.
    let (mut entry, mut from) = (0usize, 0u64);
    for &cut in cuts.iter().take_while(|&&c| c <= played) {
        let (k, _) = walk(table, entry, (cut - from).checked_sub(1)?)?;
        let index = table.get(k)?.index;
        entry = table
            .iter()
            .enumerate()
            .skip(k + 1)
            .find(|(_, s)| s.index != index)
            .map(|(n, _)| n)?;
        from = cut;
    }
    let (k, within) = walk(table, entry, played - from)?;
    let s = table.get(k)?;
    Some(s.start.saturating_add(within.checked_rem(s.frames)?))
}

/// Where a voice playing `table` stands: in entry `k`, `within` frames into its plays, having
/// played on from the latest devamp cut since voice frame `from` (0 before any).
struct Located {
    k: usize,
    within: u64,
    from: u64,
}

/// Where a voice playing `table` from its start stands after `played` frames (`cuts` and
/// `stop` as for [`file_frame`]). `None` past a finite table's end or past a devamp stop.
fn locate(table: &[Slice], cuts: &[u64], stop: bool, played: u64) -> Option<Located> {
    let (mut entry, mut from) = (0usize, 0u64);
    for &cut in cuts.iter().take_while(|&&c| c <= played) {
        if stop {
            return None;
        }
        let (k, _) = walk(table, entry, (cut - from).checked_sub(1)?)?;
        let index = table.get(k)?.index;
        entry = table
            .iter()
            .enumerate()
            .skip(k + 1)
            .find(|(_, s)| s.index != index)
            .map_or(table.len(), |(n, _)| n);
        from = cut;
    }
    let (k, within) = walk(table, entry, played - from)?;
    Some(Located { k, within, from })
}

/// What a voice playing `table` from its start still has to play after `played` frames, as a
/// table of its own (`cuts` and `stop` as for [`file_frame`]): the rest of the pass it is in,
/// the passes of that slice still to come and every entry after it. A devamp cut still ahead
/// ends that slice's plays there (it cuts on the end of a pass) and goes on with the entry after
/// the slice, or nothing for a devamp stop. `None` once nothing is left: past a finite table's
/// end, or past a devamp stop.
pub fn rest_of_table(table: &[Slice], cuts: &[u64], stop: bool, played: u64) -> Option<Vec<Slice>> {
    // The first entry after the slice of entry `k` (a slice split by a start offset is two).
    let after = |k: usize| -> Option<usize> {
        let index = table.get(k)?.index;
        Some(
            table
                .iter()
                .enumerate()
                .skip(k + 1)
                .find(|(_, s)| s.index != index)
                .map_or(table.len(), |(n, _)| n),
        )
    };
    let Located { k, within, from } = locate(table, cuts, stop, played)?;
    let s = table.get(k)?;
    let pass = within.checked_div(s.frames)?;
    let at = within.checked_rem(s.frames)?;
    let mut rest = vec![Slice {
        start: s.start.saturating_add(at),
        frames: s.frames - at,
        plays: Plays::Times(1),
        ..*s
    }];
    match cuts.iter().find(|&&c| c > played) {
        Some(&cut) => {
            // Whole passes of the slice before the cut (it cuts on the end of a pass).
            let to_cut = (cut - from).saturating_sub(played - from);
            let full = to_cut.saturating_sub(s.frames - at) / s.frames;
            if let Ok(n @ 1..) = u32::try_from(full) {
                rest.push(Slice {
                    plays: Plays::Times(n),
                    ..*s
                });
            }
            if !stop {
                rest.extend(table.get(after(k)?..)?.iter().copied());
            }
        }
        None => {
            match s.plays {
                Plays::Infinite => rest.push(*s),
                Plays::Times(n) => {
                    let left = u64::from(n).saturating_sub(pass).saturating_sub(1);
                    if let Ok(left @ 1..) = u32::try_from(left) {
                        rest.push(Slice {
                            plays: Plays::Times(left),
                            ..*s
                        });
                    }
                }
            }
            rest.extend(table.get(k + 1..)?.iter().copied());
        }
    }
    Some(rest)
}

/// Frames the table plays after the loop entry whose play ends on frame `played` (counted from
/// the table's start), skipping the rest of that slice (its later plays and, for a slice split
/// by a start offset, its second entry). `None` if what follows loops for ever.
pub fn rest_after_loop(table: &[Slice], played: u64) -> Option<u64> {
    // The entry the last frame before the exit belongs to.
    let last = played.checked_sub(1)?;
    let mut pos = 0u64;
    let mut current = None;
    for (k, s) in table.iter().enumerate() {
        let len = match s.plays {
            Plays::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Plays::Infinite => u64::MAX,
        };
        if last < pos.saturating_add(len) {
            current = Some(k);
            break;
        }
        pos = pos.saturating_add(len);
    }
    let k = current?;
    let index = table.get(k)?.index;
    table
        .iter()
        .skip(k + 1)
        .skip_while(|s| s.index == index)
        .try_fold(0u64, |acc, s| match s.plays {
            Plays::Times(n) => Some(acc.saturating_add(s.frames.saturating_mul(u64::from(n)))),
            Plays::Infinite => None,
        })
}

fn failure(cue: CueId, run: RunId, reason: BrokenReason, unplayed: bool) -> Input {
    if unplayed {
        Input::StartFailed { cue, run, reason }
    } else {
        Input::ActionFailed { cue, run, reason }
    }
}

fn rec(cue: CueId, run: RunId, preview: bool) -> VoiceRec {
    VoiceRec {
        cue,
        run,
        preview,
        outlet: AuditionOutput::Unchanged,
        phase: Phase::Playing,
        stream: None,
        offset: 0,
        start_at: 0,
        total: None,
        paused_at: None,
        paused_frames: 0,
        resumed_at: None,
        stream_failed: false,
        stream_probed: false,
        media: None,
        source: None,
        keeps_plan: false,
        prev_id: None,
        absent: 0,
        listed: false,
        table: Vec::new(),
        devamp_stop: false,
        cuts: Vec::new(),
        held: None,
        gate: None,
        delay: 0,
        start_id: None,
        slot: None,
        on_primary: true,
        patch: None,
        former: Vec::new(),
        moves: 0,
        levelled: 0,
        file: None,
        shown: 0,
        again: None,
        moved: false,
        replaces: None,
        retired: false,
        swap_after: 0,
        release_fade: Fade::NONE,
        relocated: false,
        rest: None,
        frozen: None,
        swap_limit: 0,
        retry_at: None,
        edit_waits: false,
        gave_up: 0,
        moved_from: None,
        devamps_out: 0,
        nothing_left: false,
        drift: 0,
        late: 0,
        carried_drift: 0,
        slipped: 0,
        carried_slip: 0,
        scale: Scale::new(1, 1),
        speed: None,
        wish: None,
        line: None,
        redo: false,
        rate_given_up: false,
        leaves: None,
        planned: None,
        hard_swap: false,
        hands_over: false,
        fades: None,
        channels: 0,
        rack: None,
        released: false,
        hushed: hush::Hushed::No,
        rings_untold: false,
    }
}

/// The gain `target` has on a voice's first sample: what `vs` starts it with (the duck stage and
/// a playlist's rise and fall at 1.0, the duck's cap at the mixer's ceiling).
fn initial_gain(vs: &VoiceStart, target: GainTarget) -> f32 {
    let width = vs.cue_outputs.len();
    match target {
        GainTarget::Master => vs.gain,
        GainTarget::Duck => 1.0,
        GainTarget::DuckCap => openlab_audio::MAX_GAIN,
        GainTarget::CueOutput(o) => vs.cue_outputs.get(usize::from(o)).copied().unwrap_or(0.0),
        GainTarget::Crosspoint { input, output } => {
            let (i, o) = (usize::from(input), usize::from(output));
            if o >= width {
                return 0.0;
            }
            vs.crosspoints
                .get(i.saturating_mul(width).saturating_add(o))
                .copied()
                .unwrap_or(0.0)
        }
        GainTarget::Input(i) => vs.inputs.get(usize::from(i)).copied().unwrap_or(1.0),
        GainTarget::Trim => vs.trim,
        GainTarget::PlaylistRise | GainTarget::PlaylistFall => 1.0,
        GainTarget::CueOutputTrim(o) => vs.output_trims.get(usize::from(o)).copied().unwrap_or(1.0),
    }
}

/// One gain's ramp as the commands queued for a voice set it.
#[derive(Clone, Debug)]
struct Track {
    target: GainTarget,
    from: f32,
    to: f32,
    start: SampleTime,
    fade: Fade,
    shape: Option<Arc<RampShape>>,
}

impl Track {
    /// The gain on sample `at`; the duck stage moves evenly in dB, as the mixer's does.
    fn value(&self, at: SampleTime) -> f32 {
        let pos = at.saturating_sub(self.start);
        if pos >= self.fade.frames {
            return self.to;
        }
        if self.target == GainTarget::Duck {
            let floor = 1e-6_f64;
            let from = f64::from(self.from).max(floor);
            let to = f64::from(self.to).max(floor);
            let t = pos as f64 / self.fade.frames as f64;
            return (from * (to / from).powf(t)) as f32;
        }
        match &self.shape {
            Some(s) => s.gain(self.from, self.to, pos, self.fade.frames),
            None => openlab_audio::ramp_value(
                self.from,
                self.to,
                pos,
                self.fade.frames,
                self.fade.curve,
            ),
        }
    }
}

/// The commands queued for a voice that starts on `at`, caught up with time: every gain a
/// command before `at` set is set on `at` to where it stands then (`initial` gives a gain's
/// value before any command), followed by the rest of a ramp still moving, so it ends on the
/// sample it was planned to; commands from `at` on (and devamps) are kept as they are, after.
fn caught_up(
    queue: Vec<(SampleTime, Queued)>,
    at: SampleTime,
    initial: impl Fn(GainTarget) -> f32,
) -> Vec<(SampleTime, Queued)> {
    let mut tracks: Vec<Track> = Vec::new();
    let mut later = Vec::new();
    for (t, q) in queue {
        match q {
            Queued::Ramp {
                target,
                gain,
                fade,
                shape,
            } if t < at => {
                let from = tracks
                    .iter()
                    .find(|k| k.target == target)
                    .map_or_else(|| initial(target), |k| k.value(t));
                // The mixer sets a voice's first cap at once (from no cap there is no step to
                // smooth), whatever the ramp asked.
                let fade = if target == GainTarget::DuckCap && from >= openlab_audio::MAX_GAIN {
                    Fade::NONE
                } else {
                    fade
                };
                let track = Track {
                    target,
                    from,
                    to: gain,
                    start: t,
                    fade,
                    shape,
                };
                match tracks.iter_mut().find(|k| k.target == target) {
                    Some(k) => *k = track,
                    None => tracks.push(track),
                }
            }
            Queued::Ramp { .. } => later.push((t, q)),
            Queued::Devamp { .. } => later.push((t.max(at), q)),
        }
    }
    let mut out = Vec::with_capacity(tracks.len() * 2 + later.len());
    for k in &tracks {
        out.push((
            at,
            Queued::Ramp {
                target: k.target,
                gain: k.value(at),
                fade: Fade::NONE,
                shape: None,
            },
        ));
        let end = k.start.saturating_add(k.fade.frames);
        if end > at && k.value(at) != k.to {
            out.push((
                at,
                Queued::Ramp {
                    target: k.target,
                    gain: k.to,
                    fade: Fade::new(end - at, k.fade.curve),
                    shape: k.shape.clone(),
                },
            ));
        }
    }
    out.extend(later);
    out
}

fn queued(id: VoiceId, q: Queued) -> CommandKind {
    match q {
        Queued::Ramp {
            target,
            gain,
            fade,
            shape: Some(shape),
        } if fade.frames > 0 => match mixer_shape(&shape) {
            Some(shape) => CommandKind::ShapedRamp(Box::new(ShapedRamp {
                voice: id,
                gains: Box::new([(target, gain)]),
                frames: fade.frames,
                shape,
            })),
            None => CommandKind::Ramp {
                voice: id,
                target,
                gain,
                fade,
            },
        },
        Queued::Ramp {
            target, gain, fade, ..
        } => CommandKind::Ramp {
            voice: id,
            target,
            gain,
            fade,
        },
        Queued::Devamp { stop } => CommandKind::Devamp { voice: id, stop },
    }
}

/// A Fade cue's curve as the mixer keeps it. `None` only for knots the mixer has no room for,
/// which a valid curve never has.
pub fn mixer_shape(s: &RampShape) -> Option<FadeShape> {
    let side = |e: &ShapeEval| {
        let kind = match e.kind {
            CurveType::SCurve => ShapeKind::SCurve,
            CurveType::Custom => ShapeKind::Custom,
            CurveType::Parametric => ShapeKind::Parametric,
            CurveType::Linear => ShapeKind::Linear,
        };
        ShapeSide::new(kind, e.parameter, &e.ts, &e.vs)
    };
    let domain = match s.domain {
        AudioDomain::Slider => ShapeDomain::Slider,
        AudioDomain::Decibel => ShapeDomain::Decibel,
        AudioDomain::Linear => ShapeDomain::Linear,
    };
    Some(FadeShape::new(
        domain,
        s.floor_db,
        side(&s.rising)?,
        side(&s.falling)?,
    ))
}

/// The curve and the shape a [`Queued::Ramp`] has for `curve`.
fn on_curve(curve: &RampCurve) -> (Curve, Option<Arc<RampShape>>) {
    match curve {
        RampCurve::Standard(c) => (to_curve(*c), None),
        RampCurve::Shaped(s) => (Curve::Linear, Some(s.clone())),
    }
}

pub fn to_curve(c: FadeCurve) -> Curve {
    match c {
        FadeCurve::Linear => Curve::Linear,
        FadeCurve::EqualPower => Curve::EqualPower,
        FadeCurve::SCurve => Curve::SCurve,
        FadeCurve::Logarithmic => Curve::Logarithmic,
        FadeCurve::Exponential => Curve::Exponential,
    }
}

/// The mixer gain `p` names; `None` for a picture's value (VID-05), which no voice has, and for
/// the rate, which is its stream's, or an effect's value (`Voices::fade_effect`).
fn target(p: LevelParam) -> Option<GainTarget> {
    let clamp = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
    Some(match p {
        LevelParam::Master => GainTarget::Master,
        LevelParam::Output(o) => GainTarget::CueOutput(clamp(o)),
        LevelParam::Crosspoint { input, output } => GainTarget::Crosspoint {
            input: clamp(input),
            output: clamp(output),
        },
        LevelParam::Input(i) => GainTarget::Input(clamp(i)),
        LevelParam::Trim => GainTarget::Trim,
        LevelParam::OutputTrim(o) => GainTarget::CueOutputTrim(clamp(o)),
        LevelParam::Picture(_) | LevelParam::Rate | LevelParam::Effect { .. } => return None,
    })
}

fn plan_spec(kind: &CueKind) -> Option<PlanSpec<'_>> {
    match kind {
        CueKind::Audio {
            start_time,
            end_time,
            slices,
            last_slice_play_count,
            rate,
            preserve_pitch,
            ..
        } => Some(PlanSpec {
            start_time: *start_time,
            end_time: *end_time,
            slices,
            last_slice_play_count: *last_slice_play_count,
            speed: Speed::new(*rate, *preserve_pitch),
        }),
        // A Timecode cue's LTC plays once, start to end (its source is that long). With no end
        // it runs until stopped (QLab 5 manual p. 379): its source, a day of labels wrapping at
        // midnight, loops, so like any endless loop it has no length to report.
        CueKind::Timecode { end_frame, .. } => Some(PlanSpec {
            start_time: 0.0,
            end_time: None,
            slices: &[],
            last_slice_play_count: timecode_plays(*end_frame),
            speed: Speed::ONE,
        }),
        // A Mic cue plays its input as it comes: for its duration, or until stopped with none
        // (QLab 5 manual, Mic cues), its source as long as any show.
        CueKind::Mic { duration, .. } => Some(PlanSpec {
            start_time: 0.0,
            end_time: None,
            slices: &[],
            last_slice_play_count: if *duration > 0.0 {
                openlab_core::PlayCount::ONCE
            } else {
                openlab_core::PlayCount::Endless
            },
            speed: Speed::ONE,
        }),
        // A Video cue's sound plays its picture's plan.
        CueKind::Video { timing, .. } => Some(PlanSpec {
            start_time: timing.start_time,
            end_time: timing.end_time,
            slices: &timing.slices,
            last_slice_play_count: timing.last_slice_play_count,
            speed: Speed::new(timing.rate, timing.preserve_pitch),
        }),
        _ => None,
    }
}

/// How often a Timecode cue's LTC stream plays: once to its end, or looped with none.
fn timecode_plays(end_frame: Option<u32>) -> openlab_core::PlayCount {
    match end_frame {
        Some(_) => openlab_core::PlayCount::ONCE,
        None => openlab_core::PlayCount::Endless,
    }
}

/// `a - b`, held at the ends of an `i64`.
fn signed_diff(a: u64, b: u64) -> i64 {
    let d = i128::from(a) - i128::from(b);
    i64::try_from(d).unwrap_or(if d < 0 { i64::MIN } else { i64::MAX })
}

fn cue_media(env: &Env<'_>, cue: CueId) -> Option<String> {
    match &cue_of(env, cue)?.kind {
        CueKind::Audio { media: Some(m), .. } | CueKind::Video { media: Some(m), .. } => {
            Some(m.as_str().to_owned())
        }
        _ => None,
    }
}

/// A Timecode cue's levels and fades: none.
static NO_LEVELS: CueLevels = CueLevels {
    master_db: 0.0,
    outputs: Vec::new(),
    crosspoints: Vec::new(),
    gangs: Vec::new(),
    input_db: Vec::new(),
    trim_db: 0.0,
    output_trim_db: Vec::new(),
};
static NO_FADE: FadeSpec = FadeSpec {
    duration: 0.0,
    curve: FadeCurve::Linear,
};

/// What a cue's voice is levelled and faded by: its levels and its integrated fades
/// (an Audio cue's, or those of a Video cue with a patch for its sound).
fn sound_of(kind: &CueKind) -> Option<(&CueLevels, &FadeSpec, &FadeSpec)> {
    match kind {
        CueKind::Audio {
            levels,
            fade_in,
            fade_out,
            ..
        } => Some((levels, fade_in, fade_out)),
        CueKind::Video { timing, sound, .. } => {
            Some((&sound.levels, &timing.fade_in, &timing.fade_out))
        }
        // No levels or fades of its own: `voice_start` routes it to its one output.
        CueKind::Timecode { .. } => Some((&NO_LEVELS, &NO_FADE, &NO_FADE)),
        // Levels of its own and no built-in fades (a Fade cue fades it).
        CueKind::Mic { levels, .. } => Some((&**levels, &NO_FADE, &NO_FADE)),
        _ => None,
    }
}

/// The cue `id`, through the catalog's cue index (a step per level, not a search of the show);
/// a cue the index does not place is looked for in the workspace.
pub(super) fn cue_of<'a>(env: &Env<'a>, id: CueId) -> Option<&'a Cue> {
    env.media
        .index()
        .locate(env.ws, id)
        .or_else(|| env.ws.find_cue(id))
}

/// Where a voice of a cue of `kind` whose sound goes to `outlet` plays: the only lookup from a
/// cue to a mixer slot.
pub(super) struct Place {
    /// `None`: nowhere (the silent slot).
    pub patch: Option<PatchId>,
    pub slot: u16,
    /// The patch's outputs (nowhere: those of the cue's own patch, which its levels name).
    pub outputs: usize,
}

/// The patch a cue of `kind` plays through when its sound goes to `outlet`.
pub(super) fn outlet_patch(kind: &CueKind, outlet: AuditionOutput<PatchId>) -> Option<PatchId> {
    match outlet {
        AuditionOutput::Unchanged => kind.sound_patch(),
        AuditionOutput::Patch(patch) => Some(patch),
        AuditionOutput::None => None,
    }
}

fn place(
    patches: &Patches,
    doc: super::DocId,
    kind: &CueKind,
    outlet: AuditionOutput<PatchId>,
) -> Option<Place> {
    let patch = outlet_patch(kind, outlet);
    let (slot, sized) = if outlet == AuditionOutput::None {
        (patches.silent(), kind.sound_patch())
    } else {
        (patches.mixer_patch(doc, patch?)?, patch)
    };
    Some(Place {
        patch,
        slot,
        outputs: sized.map_or(0, |p| patches.outputs(doc, p)),
    })
}

/// The rate a voice of `cue` whose sound goes to `outlet` plays at: its patch's device's (the
/// master clock's while the patch has no mixer slot).
fn rate_for(env: &Env<'_>, cue: CueId, outlet: AuditionOutput<PatchId>) -> u32 {
    cue_of(env, cue)
        .and_then(|c| place(env.patches, env.doc, &c.kind, outlet))
        .and_then(|p| env.patches.slot_output(p.slot))
        .and_then(|key| env.rates.get(key).copied())
        .unwrap_or(env.rate.get())
}

fn sig_of(env: &Env<'_>, cue: CueId) -> Option<Sig> {
    let c = cue_of(env, cue)?;
    let spec = plan_spec(&c.kind)?;
    let (media, probe, preloaded) = match &c.kind {
        CueKind::Audio {
            media: Some(media), ..
        } => {
            let Some(Probe::Ready(ready)) = env.media.get(media.as_str()) else {
                return None;
            };
            let preloaded = env.media.is_preloaded(media.as_str());
            (media, Arc::as_ptr(ready) as usize, preloaded)
        }
        // A Video cue's sound: the probe of the audio track it plays.
        CueKind::Video {
            media: Some(media),
            sound,
            ..
        } => {
            let (ready, _) = env.media.sound(media.as_str(), sound.audio_track)?;
            (media, Arc::as_ptr(&ready) as usize, false)
        }
        // A Timecode cue's stream is its rate and frames at its device's rate.
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => {
            return Some(Sig {
                media: format!(
                    "timecode {rate:?} {start_frame} {end_frame:?} {}",
                    rate_for(env, cue, AuditionOutput::Unchanged)
                ),
                probe: 0,
                preloaded: false,
                start: 0,
                end: None,
                marks: Vec::new(),
                last: timecode_plays(*end_frame),
                speed: Speed::ONE,
            });
        }
        _ => return None,
    };
    Some(Sig {
        media: media.as_str().to_owned(),
        probe,
        preloaded,
        start: spec.start_time.to_bits(),
        end: spec.end_time.map(f64::to_bits),
        marks: (spec.slices.iter())
            .map(|m| (m.time.to_bits(), m.play_count))
            .collect(),
        last: spec.last_slice_play_count,
        speed: spec.speed,
    })
}

/// Built-in fade `spec` of a cue at `speed`: it lies on the file, as its waveform shows it, so
/// it is over sooner the faster the file plays.
fn frames(spec: &FadeSpec, speed: Speed, rate: NonZeroU32) -> Fade {
    Fade::new(
        seconds_to_samples(speed.played(spec.duration), rate),
        to_curve(spec.curve),
    )
}

/// A run's built-in fades as its first voice started them, master frames: a voice taking over
/// from another (a seek, a move to another device or plan) plays the same fades, whatever the
/// cue has said since (an edit is heard from its next start), carried on from where its time is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fades {
    /// `Fade::NONE` for a run started part way in (load to time): it begins past the fade-in.
    fade_in: Fade,
    fade_out: Fade,
    /// Shape and offsets (`in_before` is each voice's own: see `in_from`).
    envelope: FadeEnvelope,
    /// The file frame (master frames, as the run's speed plays them) the fade-in begins on:
    /// the cue's start time, or with the fades kept to the file the file's start. A voice's fade-in is as far along at its
    /// table's first frame as that frame is past this one.
    in_from: u64,
}

impl Fades {
    /// `cue`'s fades as the model has them now for a run at `speed`, with its fade-in or
    /// (`fade_in` false) without.
    fn of(env: &Env<'_>, cue: CueId, fade_in: bool, speed: Speed) -> Option<Self> {
        let c = cue_of(env, cue)?;
        let (_, cue_fade_in, fade_out) = sound_of(&c.kind)?;
        let envelope = fade_envelope(env, &c.kind, speed);
        let start = match &c.kind {
            CueKind::Audio { start_time, .. } => *start_time,
            CueKind::Video { timing, .. } => timing.start_time,
            _ => 0.0,
        };
        let start = seconds_to_samples(speed.played(start.max(0.0)), env.rate);
        Some(Fades {
            fade_in: match fade_in {
                true => frames(cue_fade_in, speed, env.rate),
                false => Fade::NONE,
            },
            fade_out: frames(fade_out, speed, env.rate),
            envelope,
            in_from: start.saturating_sub(envelope.in_before),
        })
    }
}

/// The mixer start of `cue`'s voice `id` on `prepared`, routed and levelled as the model says
/// now, with `fades` (the fade-in as far along at its table's first file frame, `first` master
/// frames, as that is past the fade-in's start) and the `crossfade` it takes over on
/// (`Fade::NONE` for a start). `gliding`: its stream glides and has made the fades.
fn voice_start(
    (muted, guest, outlet): (bool, bool, AuditionOutput<PatchId>),
    env: &Env<'_>,
    cue: CueId,
    prepared: PreparedStream,
    id: VoiceId,
    fades: &Fades,
    (first, crossfade, gliding): (u64, Fade, bool),
) -> Option<(Box<VoiceStart>, StreamHandle)> {
    let c = cue_of(env, cue)?;
    let (levels, _, _) = sound_of(&c.kind)?;
    let to = place(env.patches, env.doc, &c.kind, outlet)?;
    let patch_outputs = to.outputs;
    // As many cue outputs as the patch has (a voice costs the mixer only those); a later move
    // to a bigger patch widens it with the ramps that give the new outputs their levels.
    let width = patch_outputs.clamp(1, env.cue_outputs.max(1));
    let (mut vs, handle) = prepared.into_voice(id, width);
    vs.patch = to.slot;
    vs.guest = guest;
    vs.show = env.doc.0;
    // A Timecode cue's LTC goes at its own level to its one output, and nowhere else.
    if let CueKind::Timecode { channel, .. } = &c.kind {
        let output = usize::from(*channel).checked_sub(1)?;
        if to.patch.is_none() {
            // Nowhere: heard on no output, so it needs none.
            return Some((Box::new(vs), handle));
        }
        if output >= patch_outputs.min(width) {
            return None;
        }
        vs.gain = if muted { 0.0 } else { 1.0 };
        vs.cue_outputs.fill(1.0);
        vs.set_crosspoint(0, output, 1.0);
        return Some((Box::new(vs), handle));
    }
    vs.gain = db_to_gain(levels.master_db);
    for (o, g) in vs.cue_outputs.iter_mut().enumerate() {
        *g = match levels.outputs.get(o) {
            Some(out) if o < patch_outputs && !out.mute => db_to_gain(out.db),
            _ => 0.0,
        };
    }
    for xp in &levels.crosspoints {
        let (Ok(input), Ok(output)) = (usize::try_from(xp.input), usize::try_from(xp.output))
        else {
            continue;
        };
        if !xp.mute && output < patch_outputs {
            vs.set_crosspoint(input, output, db_to_gain(xp.db));
        }
    }
    // Input levels and trims as the model holds them; a trim is kept for an output past the
    // patch's (heard if the patch grows).
    let channels = usize::from(vs.channels);
    vs.inputs = levels
        .input_db
        .iter()
        .take(channels)
        .map(|db| db_to_gain(*db))
        .collect();
    vs.trim = db_to_gain(levels.trim_db);
    vs.output_trims = (levels.output_trim_db.iter())
        .take(env.cue_outputs.max(1))
        .map(|db| db_to_gain(*db))
        .collect();
    // A gliding voice's stream has made them: the mixer does not know where in the file it is.
    vs.crossfade = crossfade;
    if gliding {
        return Some((Box::new(vs), handle));
    }
    vs.fade_in = fades.fade_in;
    vs.fade_out = fades.fade_out;
    vs.envelope = FadeEnvelope {
        in_before: first.saturating_sub(fades.in_from),
        ..fades.envelope
    };
    Some((Box::new(vs), handle))
}

/// How a cue's built-in fades go beyond their lengths and curves: for an Audio cue with a
/// shape of its own (docs/file-format.md §5.3 `fade_shape`) that shape, and with the lock off
/// fades kept to the file, the fade-in as far along at the cue's start time as the file's
/// start is before it and the fade-out as far short of silence at the end of what plays as
/// the file runs on after it. All as a run at `speed` plays the file.
fn fade_envelope(env: &Env<'_>, kind: &CueKind, speed: Speed) -> FadeEnvelope {
    let CueKind::Audio {
        media,
        start_time,
        end_time,
        fade_shape: Some(own),
        ..
    } = kind
    else {
        return FadeEnvelope::default();
    };
    // A valid shape (load and every edit check it) always fits the mixer's knots.
    let shape = mixer_shape(&RampShape::new(&own.curve(), AudioDomain::Linear, 0.0));
    if own.lock {
        return FadeEnvelope {
            shape,
            ..FadeEnvelope::default()
        };
    }
    let file_secs = media
        .as_ref()
        .and_then(|m| match env.media.get(m.as_str()) {
            Some(Probe::Ready(ready)) => {
                let info = ready.probed.info;
                Some(info.frames as f64 / f64::from(info.sample_rate.max(1)))
            }
            _ => None,
        });
    let after_end = match (file_secs, end_time) {
        (Some(len), Some(end)) => (len - end).max(0.0),
        _ => 0.0,
    };
    FadeEnvelope {
        shape,
        in_before: seconds_to_samples(speed.played(start_time.max(0.0)), env.rate),
        out_after: seconds_to_samples(speed.played(after_end), env.rate),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_frame_follows_loops_and_each_devamp_cut() {
        let s = |index, start, frames, plays| Slice {
            index,
            start,
            frames,
            plays,
        };
        // Slice 0 (0..100) twice, slice 1 (100..200) for ever, slice 2 (200..300) for ever,
        // slice 3 (300..350) once.
        let t = [
            s(0, 0, 100, Plays::Times(2)),
            s(1, 100, 100, Plays::Infinite),
            s(2, 200, 100, Plays::Infinite),
            s(3, 300, 50, Plays::Times(1)),
        ];
        assert_eq!(file_frame(&t, &[], 0), Some(0));
        assert_eq!(file_frame(&t, &[], 150), Some(50));
        assert_eq!(file_frame(&t, &[], 450), Some(150));
        // Devamped out of slice 1 at 450 (a play boundary: 200 + 2 * 100 + 50 is not, so the
        // cut is at 500).
        assert_eq!(file_frame(&t, &[500], 499), Some(199));
        assert_eq!(file_frame(&t, &[500], 530), Some(230));
        // A second devamp, out of slice 2 at 700.
        assert_eq!(file_frame(&t, &[500, 700], 699), Some(299));
        assert_eq!(file_frame(&t, &[500, 700], 720), Some(320));
        assert_eq!(file_frame(&t, &[500, 700], 749), Some(349));
        // Past the table's end, and a devamp out of its last slice: the voice has ended.
        assert_eq!(file_frame(&t, &[500, 700], 750), None);
        assert_eq!(file_frame(&t[3..], &[10], 20), None);
        assert_eq!(file_frame(&[], &[], 0), None);
    }

    /// A looping voice that underran 300 frames is devamped out of its loop (it leaves on
    /// master sample 2300, table frame 2000), then moved with the swap on master 2400: its
    /// sound is 100 frames into the slice after the loop, and the move plays on from there,
    /// not the loop again. Likewise on a device whose clock ran 300 frames slow.
    #[test]
    fn a_move_after_a_devamp_cut_counts_the_cut_and_the_sound_in_the_same_frames() {
        let s = |index, start, frames, plays| Slice {
            index,
            start,
            frames,
            plays,
        };
        let table = vec![
            s(0, 0, 1000, Plays::Infinite),
            s(1, 1000, 500, Plays::Times(1)),
        ];
        for (late, drift) in [(300, 0), (0, -300)] {
            let mut o = rec(CueId(uuid::Uuid::from_u128(1)), RunId(1), false);
            o.table = table.clone();
            o.late = late;
            o.drift = drift;
            o.note_devamp_cut(2300);
            assert_eq!(o.cuts, vec![2000], "late {late}, drift {drift}");
            let plan = move_plan(&o, 2400).expect("something left");
            assert_eq!(
                plan.table,
                vec![s(1, 1100, 400, Plays::Times(1))],
                "late {late}, drift {drift}"
            );
            // The file position shown follows the sound too.
            assert_eq!(o.file_frame(2400), Some(1100), "late {late}, drift {drift}");
        }
    }

    /// What a voice still has to play, for a move to another device: the rest of its pass, the
    /// passes to come and what follows; a devamp cut ahead ends the loop on its pass and goes on
    /// after the slice (nothing for a stop); nothing past the end or past a devamp stop.
    #[test]
    fn rest_of_table_follows_passes_cuts_and_stops() {
        let s = |index, start, frames, plays| Slice {
            index,
            start,
            frames,
            plays,
        };
        // Slice 0 (0..100) three times, slice 1 (100..200) for ever, slice 2 (200..250) twice.
        let t = [
            s(0, 0, 100, Plays::Times(3)),
            s(1, 100, 100, Plays::Infinite),
            s(2, 200, 50, Plays::Times(2)),
        ];
        // 30 into slice 0's second pass: 70 more of it, one more pass, then the rest.
        assert_eq!(
            rest_of_table(&t, &[], false, 130),
            Some(vec![
                s(0, 30, 70, Plays::Times(1)),
                s(0, 0, 100, Plays::Times(1)),
                t[1],
                t[2]
            ])
        );
        // In the loop with a devamp cut at the end of its pass after next: this pass's rest,
        // one whole pass, then slice 2 (none of it for a stop).
        let cut = 300 + 300;
        assert_eq!(
            rest_of_table(&t, &[cut], false, 420),
            Some(vec![
                s(1, 120, 80, Plays::Times(1)),
                s(1, 100, 100, Plays::Times(1)),
                t[2]
            ])
        );
        assert_eq!(
            rest_of_table(&t, &[cut], true, 420),
            Some(vec![
                s(1, 120, 80, Plays::Times(1)),
                s(1, 100, 100, Plays::Times(1))
            ])
        );
        // Past the cut: slice 2 from where the voice is in it, its second pass to come.
        assert_eq!(
            rest_of_table(&t, &[cut], false, cut + 10),
            Some(vec![
                s(2, 210, 40, Plays::Times(1)),
                s(2, 200, 50, Plays::Times(1))
            ])
        );
        // Past a devamp stop, or past the end of the table: nothing.
        assert_eq!(rest_of_table(&t, &[cut], true, cut), None);
        assert_eq!(rest_of_table(&t, &[cut], false, cut + 100), None);
        assert_eq!(rest_of_table(&[], &[], false, 0), None);
    }

    /// Commands queued while a move waited are caught up on the swap: each gain where it stands
    /// then and the rest of its ramp, ending on its planned sample; later commands kept.
    #[test]
    fn queued_ramps_are_caught_up_with_the_swap() {
        let ramp = |target, gain, frames| Queued::Ramp {
            target,
            gain,
            fade: Fade::new(frames, Curve::Linear),
            shape: None,
        };
        let queue = vec![
            // Master from 1.0 to 0.0 over 100 from 100: half way on 150.
            (100, ramp(GainTarget::Master, 0.0, 100)),
            // An output set at once, then over by the swap.
            (110, ramp(GainTarget::CueOutput(1), 0.25, 0)),
            (120, ramp(GainTarget::CueOutput(0), 0.5, 10)),
            // A first cap is set at once, as the mixer sets it (no ramp down from no cap).
            (100, ramp(GainTarget::DuckCap, 4.0, 100)),
            // The duck stage halves in dB terms: from 1.0 to 0.01 over 100 from 100.
            (100, ramp(GainTarget::Duck, 0.01, 100)),
            (150, ramp(GainTarget::Master, 1.0, 0)),
            (160, Queued::Devamp { stop: false }),
        ];
        let out = caught_up(queue, 150, |t| match t {
            GainTarget::CueOutput(_) => 2.0,
            GainTarget::DuckCap => openlab_audio::MAX_GAIN,
            _ => 1.0,
        });
        type Got = (SampleTime, Option<(GainTarget, f32, u64)>);
        let got: Vec<Got> = out
            .iter()
            .map(|(t, q)| match q {
                Queued::Ramp {
                    target, gain, fade, ..
                } => (*t, Some((*target, *gain, fade.frames))),
                Queued::Devamp { .. } => (*t, None),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (150, Some((GainTarget::Master, 0.5, 0))),
                (150, Some((GainTarget::Master, 0.0, 50))),
                (150, Some((GainTarget::CueOutput(1), 0.25, 0))),
                (150, Some((GainTarget::CueOutput(0), 0.5, 0))),
                (150, Some((GainTarget::DuckCap, 4.0, 0))),
                (150, Some((GainTarget::Duck, 0.1, 0))),
                (150, Some((GainTarget::Duck, 0.01, 50))),
                // On the swap sample itself: kept, after.
                (150, Some((GainTarget::Master, 1.0, 0))),
                (160, None),
            ]
        );
    }

    fn s(index: u32, start: u64, frames: u64, plays: Plays) -> Slice {
        Slice {
            index,
            start,
            frames,
            plays,
        }
    }

    #[test]
    fn rest_after_a_loop_is_what_follows_it() {
        // Intro 100, loop 200 for ever, outro 50.
        let t = [
            s(0, 0, 100, Plays::Times(1)),
            s(1, 100, 200, Plays::Infinite),
            s(2, 300, 50, Plays::Times(1)),
        ];
        // Leaving the loop at the end of its third play.
        assert_eq!(rest_after_loop(&t, 100 + 3 * 200), Some(50));
        // A finite loop's later plays are skipped too.
        let t = [
            s(0, 0, 100, Plays::Times(4)),
            s(1, 100, 30, Plays::Times(2)),
        ];
        assert_eq!(rest_after_loop(&t, 200), Some(60));
        // A start offset split the loop into a one-play entry and the rest: both are left.
        let t = [
            s(0, 40, 60, Plays::Times(1)),
            s(0, 0, 100, Plays::Infinite),
            s(1, 100, 10, Plays::Times(1)),
        ];
        assert_eq!(rest_after_loop(&t, 60), Some(10));
        // What follows loops for ever: no length.
        let t = [
            s(0, 0, 100, Plays::Infinite),
            s(1, 100, 10, Plays::Infinite),
        ];
        assert_eq!(rest_after_loop(&t, 100), None);
        assert_eq!(rest_after_loop(&t, 0), None);
    }

    /// A voice the mixer reports ended on its pause sample is gone (the engine takes it
    /// as the end and sends no resume); one ended after it is kept for the resume, while the
    /// engine still holds its run. Show cues and
    /// previews alike: a kept show-cue record would block its cue's prime.
    #[test]
    fn an_end_on_the_pause_sample_frees_the_record_and_one_after_it_keeps_it() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        for preview in [false, true] {
            // The last: the engine dropped the run since the pause, so no resume can follow.
            for (at, held, kept) in [
                (99, true, false),
                (100, true, false),
                (101, true, true),
                (101, false, false),
            ] {
                let mut v = Voices::new();
                let run = RunId(7);
                let mut r = rec(cue, run, preview);
                r.paused_at = Some(100);
                v.insert(VoiceId(1), r);
                let mut fx = Effects::default();
                let end = FinishReason::EndOfStream;
                v.finished(
                    VoiceId(1),
                    at,
                    end,
                    &|c, r| held && (c, r) == (cue, run),
                    &mut fx,
                );
                let case = format!("preview {preview}, end on {at}, run held {held}");
                assert_eq!(
                    fx.feedback,
                    vec![Input::ActionEnded { cue, run, at }],
                    "{case}"
                );
                assert_eq!(v.live(), usize::from(kept), "{case}");
                assert_eq!(v.is_idle(), !kept, "{case}");
            }
        }
    }

    /// A voice the mixer dropped for faulting breaks its cue with a notice, also after a
    /// pending pause (a fault is not an end the resume could report).
    #[test]
    fn a_faulted_voice_breaks_its_cue_with_a_notice() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        for paused_at in [None, Some(100)] {
            let mut v = Voices::new();
            let run = RunId(7);
            let mut r = rec(cue, run, false);
            r.paused_at = paused_at;
            v.insert(VoiceId(1), r);
            let mut fx = Effects::default();
            v.finished(
                VoiceId(1),
                200,
                FinishReason::Faulted,
                &|_, _| true,
                &mut fx,
            );
            assert!(
                matches!(
                    fx.feedback.as_slice(),
                    [Input::ActionFailed {
                        reason: BrokenReason::StreamFailed,
                        ..
                    } | Input::StartFailed {
                        reason: BrokenReason::StreamFailed,
                        ..
                    }]
                ),
                "{:?}",
                fx.feedback
            );
            assert_eq!(fx.notices.len(), 1);
            assert_eq!(fx.notices[0].0, "audio_fault");
            assert_eq!(fx.notices[0].2, Some(cue));
            assert!(v.is_idle());
        }
    }

    /// #788 review: the voice a move to another device is taking over ends (a fault, or its
    /// stream failing) before it answers a devamp sent to it: the waiting moved voice takes
    /// the devamp into its queue, to carry it out and answer it, and is no longer held for that
    /// answer; nothing is left pointing at the gone voice.
    #[test]
    fn a_devamp_whose_old_voice_ends_unanswered_goes_to_the_moved_voice() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        for (reason, stream_failed) in [
            (FinishReason::Faulted, false),
            (FinishReason::EndOfStream, true),
        ] {
            let mut v = Voices::new();
            let mut old = rec(cue, RunId(1), false);
            old.retired = true;
            old.devamps_out = 1;
            old.devamp_stop = true;
            old.stream_failed = stream_failed;
            v.insert(VoiceId(1), old);
            let moved = VoiceRec {
                phase: Phase::Waiting {
                    prepared: None,
                    start: Some(500),
                    paused: false,
                    queue: Vec::new(),
                },
                relocated: true,
                moved: true,
                replaces: Some(VoiceId(1)),
                moved_from: Some(VoiceId(1)),
                ..rec(cue, RunId(2), false)
            };
            v.insert(VoiceId(2), moved);
            let mut fx = Effects::default();
            v.finished(VoiceId(1), 200, reason, &|_, _| true, &mut fx);
            assert!(fx.feedback.is_empty(), "{:?}", fx.feedback);
            assert!(!v.recs.contains_key(&VoiceId(1)));
            let w = &v.recs[&VoiceId(2)];
            assert_eq!(w.moved_from, None);
            let Phase::Waiting { queue, .. } = &w.phase else {
                panic!("the move still waits");
            };
            assert!(
                matches!(queue.as_slice(), [(_, Queued::Devamp { stop: true })]),
                "{queue:?}"
            );
            // An answer under the gone id later is no one's.
            v.event(
                Event::DevampScheduled {
                    voice: VoiceId(1),
                    at: 900,
                },
                &|_, _| true,
                &mut fx,
            );
            assert!(fx.feedback.is_empty(), "{:?}", fx.feedback);
        }
    }

    /// The mixer disabled a patch slot: the voices on it (and only those) stop and break their
    /// cues; a stop is never dated before the voice's own start.
    #[test]
    fn the_voices_on_a_disabled_slot_stop_and_break_their_cues() {
        let cue = |n| CueId(uuid::Uuid::from_u128(n));
        let mut v = Voices::new();
        let mut on = rec(cue(1), RunId(1), false);
        on.slot = Some(3);
        on.start_at = 500;
        v.insert(VoiceId(1), on);
        let mut other = rec(cue(2), RunId(2), false);
        other.slot = Some(4);
        v.insert(VoiceId(2), other);
        let mut fx = Effects::default();
        v.fail_slot(3, 200, &mut fx);
        assert!(
            matches!(
                fx.commands.as_slice(),
                [(
                    500,
                    CommandKind::StopVoice {
                        voice: VoiceId(1),
                        ..
                    }
                )]
            ),
            "{:?}",
            fx.commands
        );
        assert!(matches!(
            fx.feedback.as_slice(),
            [Input::ActionFailed { cue: c, .. } | Input::StartFailed { cue: c, .. }] if *c == cue(1)
        ));
        assert_eq!(fx.notices[0].0, "audio_fault");
        assert_eq!(v.slots_in_use(), BTreeSet::from([4]));
    }

    /// A voice moved to another patch (#293) keeps the slot it left in use: its crossfade out
    /// of it may still be playing, so the slot must not be zeroed or handed out under it.
    #[test]
    fn a_moved_voice_keeps_the_slot_it_left_in_use() {
        let mut v = Voices::new();
        let mut moved = rec(CueId(uuid::Uuid::from_u128(1)), RunId(1), false);
        moved.slot = Some(3);
        moved.former = vec![1];
        v.insert(VoiceId(1), moved);
        assert_eq!(v.slots_in_use(), BTreeSet::from([1, 3]));
    }

    /// Regression (#302): a voice dropped under its old id while the resume that re-keyed it
    /// is on its way breaks its cue too, rather than ending it.
    #[test]
    fn a_faulted_voice_under_its_old_id_breaks_its_cue() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        let mut v = Voices::new();
        v.insert(VoiceId(2), rec(cue, RunId(8), false));
        v.aliases.insert(VoiceId(1), (VoiceId(2), RunId(7)));
        let mut fx = Effects::default();
        v.finished(
            VoiceId(1),
            200,
            FinishReason::Faulted,
            &|_, _| true,
            &mut fx,
        );
        assert!(fx.deferred.is_empty(), "{:?}", fx.deferred);
        assert!(
            matches!(
                fx.feedback.as_slice(),
                [Input::ActionFailed {
                    reason: BrokenReason::StreamFailed,
                    ..
                } | Input::StartFailed {
                    reason: BrokenReason::StreamFailed,
                    ..
                }]
            ),
            "{:?}",
            fx.feedback
        );
        assert_eq!(fx.notices.len(), 1);
        assert_eq!(fx.notices[0].0, "audio_fault");
    }

    /// A stream whose open failed (its file is not there).
    fn failed_stream() -> StreamHandle {
        let mut d = openlab_audio::DiskStreamer::new(openlab_audio::StreamerConfig::new(48_000))
            .expect("a streamer");
        let p = d
            .prepare(openlab_audio::StreamRequest {
                media: openlab_audio::Media::Path("/nonexistent/openlab-voices.wav".into()),
                info: openlab_audio::MediaInfo {
                    channels: 1,
                    sample_rate: 48_000,
                    frames: 100,
                    duration: std::time::Duration::from_millis(2),
                },
                seeking: openlab_audio::Seeking::Direct,
                speed: openlab_audio::Speed::ONE,
                slices: vec![Slice {
                    index: 0,
                    start: 0,
                    frames: 100,
                    plays: Plays::Times(1),
                }],
            })
            .expect("a prepared stream");
        let waited = p.handle.wait_primed(std::time::Duration::from_secs(10));
        assert!(waited.is_err(), "{waited:?}");
        p.handle
    }

    /// A voice whose stream failed and that ran dry under its old id, while the resume that
    /// re-keyed it was on its way: its run fails, told with the fresh run after the resume,
    /// rather than ending.
    #[test]
    fn a_failed_stream_voice_ending_under_its_old_id_fails_its_run() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        let mut v = Voices::new();
        let mut r = rec(cue, RunId(8), false);
        r.stream = Some(failed_stream());
        r.resumed_at = Some(300);
        r.media = Some("a.wav".to_owned());
        v.insert(VoiceId(2), r);
        v.aliases.insert(VoiceId(1), (VoiceId(2), RunId(7)));
        let mut fx = Effects::default();
        v.finished(
            VoiceId(1),
            200,
            FinishReason::EndOfStream,
            &|_, _| true,
            &mut fx,
        );
        assert!(fx.feedback.is_empty(), "{:?}", fx.feedback);
        assert!(
            matches!(
                fx.deferred.as_slice(),
                [(
                    300,
                    Input::ActionFailed {
                        run: RunId(8),
                        reason: BrokenReason::StreamFailed,
                        ..
                    }
                )]
            ),
            "{:?}",
            fx.deferred
        );
        assert_eq!(fx.reprobe, vec!["a.wav".to_owned()]);
        assert!(fx.notices.is_empty(), "the cue breaks: {:?}", fx.notices);
    }

    /// A voice stopped after its stream failed and before the damage played: its run ends as
    /// stopped, so the operator is told with a notice naming the file, and the file is probed
    /// again (once: not when the poll asked already).
    #[test]
    fn a_voice_stopped_after_its_stream_failed_is_told_and_probed_once() {
        let cue = CueId(uuid::Uuid::from_u128(1));
        for probed in [false, true] {
            let mut v = Voices::new();
            let mut r = rec(cue, RunId(8), false);
            r.stream = Some(failed_stream());
            r.media = Some("a.wav".to_owned());
            r.stream_probed = probed;
            v.insert(VoiceId(2), r);
            let mut fx = Effects::default();
            v.finished(
                VoiceId(2),
                200,
                FinishReason::Stopped,
                &|_, _| true,
                &mut fx,
            );
            assert!(
                matches!(
                    fx.feedback.as_slice(),
                    [Input::ActionEnded {
                        run: RunId(8),
                        at: 200,
                        ..
                    }]
                ),
                "{:?}",
                fx.feedback
            );
            assert!(
                matches!(fx.notices.as_slice(),
                    [(STREAM_FAILED_AHEAD, m, Some(c))] if m.contains("a.wav") && *c == cue),
                "{:?}",
                fx.notices
            );
            let want = if probed {
                vec![]
            } else {
                vec!["a.wav".to_owned()]
            };
            assert_eq!(fx.reprobe, want, "probed by the poll: {probed}");
        }
    }
}
