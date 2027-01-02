// SPDX-License-Identifier: GPL-3.0-or-later

//! Video cues' pictures (CT-03, VID-03): the cue engine runs a Video cue's picture as a voice,
//! and this carries its voice actions out on the stage host instead of the mixer. Each run's
//! picture gets an id of the engine's; the stage host is told to load, play, pause and stop it
//! on sample times of the engine's clock, which it is sent as it moves, so the picture follows
//! the audio clock (#641).
//!
//! The run's length is known from the probe (a video's length, a still's typed duration, none
//! for a still shown until stopped) and told to the cue engine when the picture starts
//! (`ActionLength`), so the cue ends on its last frame's sample. When the cue's action is over
//! (it ends, stops, breaks or is reset) its picture goes.
//!
//! A movie's trims, slices and play counts (VID-07) are planned as an Audio cue's are (the same
//! slice table, `cue_slices`) and sent with each play as the passes the stage host follows, so
//! a loop's seam is the stage host's to show without a gap. A devamp is worked out here from
//! that table: the pass under way is the loop's last, the plan is sent again from the same
//! start with that loop cut there, and the cue engine is told where (`DevampScheduled`) and the
//! new length. With hold at end the cue is told no length: it stays active on its last frame
//! until it is stopped. The integrated fades go with each play for the stage host to draw.
//! Slices or counts edited while it plays are followed from where the picture is, as an Audio
//! cue's voice follows them, and its sound is handed the same plan.
//!
//! A GO on a Video cue whose file's probe has not answered yet (just after the show opened, or
//! the file was changed, relinked or came back) waits for it, as an Audio cue's does: nothing
//! is sent to the stage host until the answer, the cue starts late (`cold_start`) when it
//! comes, and breaks only on a probe that fails or on no answer within `PROBE_HOLD_LIMIT`.
//!
//! Picture and sound always come from one and the same file. While a file found changed is
//! probed again, a cue with both open ahead plays those at once; any other waits, and one whose
//! file played at its last answer plays at the limit instead of breaking. A run plays the file
//! it started with to its end, whatever takes its place at its path.
//!
//! A start whose picture is not open on the stage host yet (a GO on a cue that was not loaded or
//! standing by, or one the probe held) waits for its open, its first frame decoded, before
//! picture and sound start together on that sample, late by the wait (counted into its length),
//! so its opening frames are shown, never skipped. Only a stage host that is up holds a start;
//! the open's own limit breaks a file that does not open, and `OPEN_WAIT_LIMIT` bounds the wait
//! if the stage host never answers.
//!
//! A stage host that starts (again, after a crash) is sent every picture again, so a picture
//! comes back by itself. A picture the stage host cannot decode breaks only its own cue, with a
//! notice. The control thread never waits on the stage host.

mod effects;
mod one_file;
mod primes;
mod sequence;
mod suspects;

use std::collections::BTreeMap;
use std::sync::Arc;

use openlab_core::protocol::LogLevel;
use openlab_core::stage_link::{
    EffectsState, FileId, PACE_MOST_DRIFT, PACE_SLACK, TextPicture, ToStage,
};
use openlab_core::video_probe::ProbeReport;

use super::media::{PictureReady, Probe};
use openlab_audio::{MediaInfo, Plays as Passes, Slice, Speed, VoiceId, total_frames};
use openlab_core::{
    Action, BrokenReason, CueId, CueKind, CueState, FileFades, Glide, Input, LevelParam,
    MAX_PLAN_PASSES, Medium, PREVIEW_RUN_BASE, PictureFades, PictureLook, PictureRamp, PlanPass,
    RampCurve, RateWarp, RunId, SampleTime, StageId, VideoClock, VideoGeometry, VideoTiming,
    plan_point, seconds_to_samples,
};

use super::audition_pictures::{Place, Why};
use super::plan::{PlanSpec, cue_slices, picture_info};
pub(super) use suspects::Suspects;
use suspects::{Opens, same_opens};

use super::voices::{
    Effects, HandOver, MOVE_LEAD, Planned, SEEK_CROSSFADE, SEEK_PRIME_WAIT, SeekTo, Source, Wish,
    new_end, replanned, respeed, rest_of_table,
};
use super::{DocCx, DocId, Engine};
pub(super) use effects::StageEffects;

/// How far the engine's clock may move before the stage host is told it again (it moves the
/// picture on by its own clock in between).
const CLOCK_EVERY_MS: u64 = 10;

/// How far a picture's sound may drift from it, on a device whose clock is not the master's,
/// before the picture is moved to follow it (microseconds): far under a frame, and over what the
/// smoothed reading of that device's clock wanders.
const DRIFT_STEP_US: u64 = 500;

/// How far a paced picture's sound may be left behind it (microseconds) by slips the mixer has
/// not yet made at its rate (one frame in [`openlab_audio::SLIP_EVERY`]) before the picture
/// goes back to the audio clock: about a frame, so a display whose clock runs further from the
/// sound's than varispeed follows never takes the picture out of lip sync by more.
const PACE_LAG_US: u64 = 40_000;

/// The most a start waits for its picture's open (sample time) before its cue breaks: past the
/// stage host's own open limit (10 s), which breaks it first with its reason, so this only
/// bounds a wait the stage host never answers.
const OPEN_WAIT_LIMIT_S: f64 = 15.0;

/// A start asked: the action is `offset` into its time on sample `at` (as the cue engine dates
/// it).
#[derive(Clone, Copy)]
struct Start {
    at: SampleTime,
    offset: SampleTime,
    place: Stacked,
}

/// A start's place in the stacking of its layer ([`Pictures::place`]): the sample it was first
/// dated, then its number among all starts. The later lies on top, whenever its file was open.
type Stacked = (SampleTime, u64);

/// A start waiting for its picture's open: `at`, `offset` and `place` as [`Start`] has them, and
/// the picture starts `from` into its action.
#[derive(Clone)]
struct Wait {
    at: SampleTime,
    offset: SampleTime,
    place: Stacked,
    from: SampleTime,
    /// When the wait began, for `OPEN_WAIT_LIMIT_S`.
    since: SampleTime,
    paused: bool,
    /// A devamp asked meanwhile (its stop), carried out once the picture plays.
    devamp: Option<bool>,
    /// A rate Fade asked meanwhile (the latest), glided once the picture plays.
    glide: Option<RateAsk>,
    /// The cues started with it (one GO's sequence), which start together once every picture
    /// among them is open (`sequence.rs`).
    group: Option<u64>,
}

/// One run's picture.
struct Live {
    doc: DocId,
    cue: CueId,
    run: RunId,
    /// The `load` it was given, to send again to a new stage host.
    load: ToStage,
    /// The probe of the file that load opens (a Text cue has none): what the run plays to its
    /// end, whatever takes that file's place at its path meanwhile.
    file: Option<Arc<PictureReady>>,
    /// The file its sound reads, once it has started, for a seek after that sound has ended.
    sound: Option<Arc<Source>>,
    /// Its first `play`, likewise: it dates when the picture is first drawn, so a picture paused (or stopping) when the stage host starts again comes
    /// back where it was.
    first: Option<ToStage>,
    /// Its start's, once it has started: every play carries it.
    place: Option<Stacked>,
    /// Its last `play` or `pause`, likewise.
    now: Option<ToStage>,
    /// Its `stop`, likewise, sent after `now`: a stop never takes the place of the play or
    /// pause before it, so a stopping picture comes back where it was (a pause counted).
    stop: Option<ToStage>,
    /// Its `hush`, likewise.
    hush: Option<ToStage>,
    /// The last ramp of each value of its geometry (VID-05) and of its effects (VID-10) that
    /// Fade cues move, likewise: each starts from where the one before it is on its sample, as
    /// the mixer starts a gain's.
    ramps: BTreeMap<LevelParam, PictureRamp>,
    /// Its last `cross`, likewise.
    cross: Option<ToStage>,
    /// It is stopping: gone from the stage host after this sample.
    ends: Option<SampleTime>,
    /// The stage host said its file is open (since the load was last sent).
    opened: bool,
    /// Which file that is, for a movie (`one_file.rs`).
    shows: Option<FileId>,
    /// Where it is, for progress: playing from sample `.0` (`Some`), or held (`None`), at `.1`
    /// seconds into its action then; `None` until it first plays.
    motion: Option<(Option<SampleTime>, f64)>,
    /// Its action's length in seconds (a video's, a still's typed duration), if it ends.
    length: Option<f64>,
    still: bool,
    /// A still's start delay (held by its probe or its open): how far its own time runs behind
    /// its action's, as a movie's plan keeps `late`, so a resume tells the cue its whole
    /// duration and progress counts from where it is.
    still_late: i64,
    /// A movie's plan as its last play sent it, for its position, pause and devamp.
    plan: Option<RunPlan>,
    /// Kept off the stage host until it is tried alone (`try_held_back_pictures`).
    held_back: bool,
    /// Sent again alone from the hold-back on this sample: a crash before
    /// `PROBATION_S` has passed is its doing.
    trial: Option<SampleTime>,
    /// Its start, waiting for its open.
    wait: Option<Wait>,
    /// Its cue's edited slices, waiting for its sound to take them over.
    hand_over: Option<Box<HandOverPlan>>,
    /// The latest rate fade of it, on the engine's clock, which a pause does not hold: the
    /// resume goes on at the rate it has come to.
    fading: Option<Wish>,
    /// The newest edit of its rate or pitch switch, until it is taken up.
    speed_edit: Option<SpeedEdit>,
    /// Its cue's slices may have been edited while a change of its rate waited for its sound:
    /// they are followed after it.
    replan: bool,
    /// A movie on the video clock (QLab 5 manual p. 211): paced by its stage's display.
    paced: Option<Paced>,
    /// The stage host leaves out its blend mode and effects, and why, as it last said.
    plain: Option<(EffectsState, Option<String>)>,
    /// Why its blend mode and effects were not drawn, as far as the operator was told: once a
    /// run for each reason.
    told: Vec<effects::NotDrawn>,
}

/// A movie run on the video clock: its picture moves on by its stage's display's clock, which
/// the stage host reports, and its sound follows the picture by varispeed (`Voices::slip`).
#[derive(Default)]
struct Paced {
    /// Its display is gone or gave no refresh clock: it follows the audio clock from then on.
    lost: bool,
    /// Master frames the display's clock has put the picture back (negative: on) from where the
    /// engine's clock would since its sound last started on the picture's plan.
    pictured: i64,
    /// The latest the stage host said, for its doc's next tick; a loss is never replaced.
    news: Option<PaceNews>,
    /// The slips asked of its sound's voice that the mixer has not had time to make (master
    /// frames, signed), as of a sample: the mixer makes at most one in
    /// [`openlab_audio::SLIP_EVERY`].
    owed: Option<(VoiceId, SampleTime, f64)>,
}

/// What the stage host said of a picture on the video clock.
pub(super) enum PaceNews {
    /// `into` seconds into its plan on sample `at`, playing the play dated `from`.
    At { from: u64, at: u64, into: f64 },
    /// Likewise, and from there it follows the engine's clock, for `reason`.
    Lost {
        from: u64,
        at: u64,
        into: f64,
        reason: String,
    },
}

/// Whether a picture's plays are sent paced (on the video clock, its display not lost).
fn on_display_clock(paced: &Option<Paced>) -> bool {
    paced.as_ref().is_some_and(|p| !p.lost)
}

/// A slice edit or a rate glide a playing movie run's picture takes once its sound has
/// (`follow_run_plan`, `glide_picture`): the plan it takes on sample `swap`, `played` samples
/// into its own time then.
struct HandOverPlan {
    swap: SampleTime,
    played: SampleTime,
    /// The speed its tables are at, and the glide that goes with them.
    speed: Speed,
    warp: Option<RateWarp>,
    /// A rate glide's: what the Fade cue asked, to plan it again if its sound is late.
    ask: Option<RateAsk>,
    /// The new plan from the top, and the table it plays now (a devamp under way cut in).
    top: Vec<Slice>,
    table: Vec<Slice>,
    planned: Planned,
    /// The cue is told the new plan's length (not with hold at end, unless a devamp stops it).
    ends: bool,
    /// Planned again a lead later while its sound's stream is late, until this sample.
    limit: SampleTime,
    /// Its sound's stream was late for the swap: planned again on the next tick.
    late: bool,
}

/// A movie run's plan (engine samples, from the top of its action). `top` is the plan the run
/// started with, cut by each devamp whose loop it has left since: a resume plays on with it,
/// as a paused Audio voice keeps the plan it was given, whatever was edited since. `table` is
/// what its last play sent (`top`, or `top` cut by the devamp in `devamp`),
/// from sample `at`, `into` samples into the table then; `late` is how far the picture's own
/// time runs behind the action's: a start held by its probe, and its sound late (starved by
/// the disk) or early (on a device whose clock runs fast), which the picture followed (negative:
/// ahead). `followed` is how much of its sound's device drift that includes.
struct RunPlan {
    top: Vec<Slice>,
    table: Vec<Slice>,
    at: SampleTime,
    into: SampleTime,
    late: i64,
    followed: i64,
    passes: Vec<PlanPass>,
    /// The speed its movie plays at: the tables count played frames.
    speed: Speed,
    /// The fades its last play was sent with.
    fades: PictureFades,
    /// The last devamp of it: its stop, and the sample it leaves the loop on. Pending until
    /// the picture is there, carried out from then on.
    devamp: Option<(bool, SampleTime)>,
    /// The time and loops `top` was planned from, for an end time edited while it plays.
    planned: Option<Planned>,
    /// A Fade cue glides its rate (AUD-13): its own time (`at`, `into`, `late`, the devamp's
    /// sample) is turned into its tables' by the warp, and they and `speed` are at 1.
    warp: Option<RateWarp>,
}

/// A Fade cue's rate fade of a Video cue's run (`Action::Ramp` of `LevelParam::Rate`): from
/// sample `at`, to `to` over `frames`, along `curve`; or an edit of its cue's rate or pitch
/// switch (`Action::SetSpeed`), which is one over at once.
#[derive(Clone, Debug)]
pub(super) struct RateAsk {
    at: SampleTime,
    to: f64,
    frames: u64,
    curve: RampCurve,
    /// Whether its sound keeps the pitch from then on (`None`: as it does).
    keep: Option<bool>,
}

/// An edit of a playing Video cue's rate (`None`: only its pitch switch) that it has not taken up
/// yet: a change before it still waits for its sound, or its own was given up and is tried again
/// from sample `after`.
#[derive(Clone, Copy)]
struct SpeedEdit {
    rate: Option<f64>,
    keep: bool,
    after: SampleTime,
}

fn frames_of(secs: f64, rate: u32) -> SampleTime {
    (secs.max(0.0) * f64::from(rate.max(1))).round() as SampleTime
}

impl Live {
    /// How far its own time runs behind its action's (negative: ahead).
    fn late(&self) -> i64 {
        match &self.plan {
            Some(p) => p.late,
            None => self.still_late,
        }
    }

    /// Its own time runs `frames` further behind its action's (negative: less far) from here on.
    fn add_late(&mut self, frames: i64) {
        let late = match &mut self.plan {
            Some(p) => &mut p.late,
            None => &mut self.still_late,
        };
        *late = late.saturating_add(frames);
    }

    /// What a new stage host is sent for it: its load, first play, last play or pause, and
    /// stop.
    fn messages(&self) -> Vec<ToStage> {
        let now = self
            .now
            .as_ref()
            .filter(|n| Some(*n) != self.first.as_ref());
        let picture = match &self.load {
            ToStage::Load { picture, .. } => *picture,
            _ => 0,
        };
        let ramps = (self.ramps.iter())
            .filter_map(|(&param, ramp)| effects::ramp_message(picture, param, ramp.clone()));
        std::iter::once(self.load.clone())
            .chain(ramps)
            .chain(self.cross.clone())
            .chain(self.first.clone())
            .chain(now.cloned())
            .chain(self.hush.clone())
            .chain(self.stop.clone())
            .collect()
    }
}

impl RunPlan {
    /// Moves the plan `frames` later from sample `at` (earlier when negative) and returns where
    /// it stands then, in the table. `at` may come before the sample the plan was last moved on
    /// (an underrun ended in the block after a step dated a lookahead ahead): it is counted
    /// back from there, so the picture never runs on by the difference.
    fn shift(&mut self, at: SampleTime, frames: i64) -> SampleTime {
        let since = if at >= self.at {
            i64::try_from(at - self.at).unwrap_or(i64::MAX)
        } else {
            i64::try_from(self.at - at).map_or(i64::MIN, |back| -back)
        };
        // Where the plan stands at `at`, less what the sound missed.
        let into = less_late(plus_late(self.into, since), frames);
        self.at = at;
        self.into = into;
        self.late = self.late.saturating_add(frames);
        // A devamp already carried out leaves its loop that much later.
        self.devamp = self
            .devamp
            .map(|(stop, leaves)| (stop, plus_late(leaves, frames)));
        into
    }

    /// Frames of its tables reached `own` frames into its own time: the same unless it glides.
    fn plan_of(&self, own: SampleTime, rate: u32) -> SampleTime {
        match &self.warp {
            None => own,
            Some(w) => frames_of(w.plan_at(seconds(own, rate)), rate),
        }
    }

    /// Its own time when its tables reach frame `plan`: [`Self::plan_of`] the other way.
    fn own_of(&self, plan: SampleTime, rate: u32) -> SampleTime {
        match &self.warp {
            None => plan,
            Some(w) => frames_of(w.own_at(seconds(plan, rate)), rate),
        }
    }

    /// Where in its file it is `own` seconds into its own time.
    fn position(&self, own: f64) -> f64 {
        let t = self.warp.as_ref().map_or(own, |w| w.plan_at(own));
        position_in(&self.passes, t)
    }

    /// Its table's end in its own time; none while it loops for ever.
    fn total_own(&self, rate: u32) -> Option<SampleTime> {
        total_frames(&self.table).map(|t| self.own_of(t, rate))
    }

    /// What the stage host is told of its glide.
    fn glide(&self) -> Option<Glide> {
        self.warp.as_ref().map(|w| w.glide().clone())
    }

    /// The rate it plays at `own` seconds into its own time.
    fn rate_at(&self, own: f64) -> f64 {
        self.warp
            .as_ref()
            .map_or(self.speed.rate(), |w| w.rate_at(own))
    }

    /// The run's plan with no devamp pending, `elapsed` samples into the table: a devamp whose
    /// loop the picture has left by then stays cut (taken at the boundary, as an Audio voice
    /// takes its own); one it has not reached is dropped.
    fn settled(&self, elapsed: SampleTime) -> &[Slice] {
        let left = self.devamp.is_some_and(|(_, leaves)| {
            elapsed >= self.into.saturating_add(leaves.saturating_sub(self.at))
        });
        if left { &self.table } else { &self.top }
    }
}

/// Crashes this far apart count as one run of crashes for the pictures decoding at them.
const SUSPECT_WINDOW_S: f64 = 60.0;
/// How long a picture tried alone after a hold-back must stay up without a crash to be cleared.
const PROBATION_S: f64 = 5.0;

/// A run whose picture waits for its file's probe: nothing is on the stage host yet.
struct Held {
    doc: DocId,
    cue: CueId,
    run: RunId,
    /// Where in its action it loads (or holds while paused).
    offset: SampleTime,
    /// Its start, once it has one: a load has none.
    start: Option<Start>,
    /// The place of a start paused since.
    place: Option<Stacked>,
    /// When its start began to wait: the hold limit counts from here.
    since: Option<SampleTime>,
    paused: bool,
    /// The sequence its start belongs to (`Wait::group`): the sequence waits for its probe too.
    group: Option<u64>,
}

impl Held {
    /// The order the starts held go on in, once they can: as they would have without the wait.
    fn order(&self) -> Option<Stacked> {
        self.start.map(|s| s.place)
    }
}

impl Live {
    /// The stage its load put it on.
    fn stage(&self) -> Option<StageId> {
        match &self.load {
            ToStage::Load { stage, .. } => Some(*stage),
            _ => None,
        }
    }

    /// What it opens, as crashes are counted against it.
    fn opens(&self) -> Opens {
        let key = primes::prime_key(&self.load).unwrap_or_default();
        (key, self.file.clone())
    }
}

/// About how many bytes a picture of `file` (none: a Text cue's) takes on a stage host while it is
/// up: a still's pixels and its texture, a movie's six frames.
fn picture_bytes(file: Option<&Arc<PictureReady>>) -> u64 {
    let (width, height, frames) = match file.map(|f| &f.report) {
        Some(ProbeReport::Video { width, height, .. }) => (*width, *height, 6),
        Some(ProbeReport::Still { width, height, .. }) => (*width, *height, 2),
        // A text as large as a stage often is.
        _ => (1920, 1080, 2),
    };
    u64::from(width) * u64::from(height) * 4 * frames
}

/// The stage a Video or Text cue shows its picture on.
pub(super) fn cue_stage(kind: &CueKind) -> Option<StageId> {
    match kind {
        CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => *stage,
        _ => None,
    }
}

/// Every open doc's pictures, and the clock the stage host was last told.
#[derive(Default)]
pub(super) struct Pictures {
    next: u64,
    /// The last number given to a start ([`Pictures::place`]).
    numbered: u64,
    live: BTreeMap<u64, Live>,
    held: Vec<Held>,
    clock_sent: Option<SampleTime>,
    /// The latest clock told (`Engine::picture_sample`): the next is never behind it.
    clock_told: SampleTime,
    /// Pictures opened ahead for the cues standing by.
    primes: primes::Primes,
    /// Cues started together that wait for a picture among them to open.
    sequence: sequence::Sequences,
    /// Files whose picture and sound were opened from two files: how many times, from when
    /// (`one_file.rs`).
    mixed: BTreeMap<String, (u32, SampleTime)>,
    /// Pictures were being tried alone after crashes at the last look (`trials_ended`).
    on_trial: bool,
    /// Pictures the stage host reported failed, for their doc's next tick, and whether their
    /// start was still waiting for the open (nothing seen or heard: the cue was only skipped).
    failed: Vec<(DocId, CueId, RunId, String, bool)>,
    /// What its picture ids and sequences are numbered from ([`Pictures::numbered`]).
    first: u64,
    /// Those let go with their stage host ([`Pictures::lose_all`]): the next may have been sent one
    /// before the engine heard that the last had stopped, and is told to drop it.
    lost: Vec<u64>,
    /// This stage host reported a picture or prime failed, or the engine dropped a picture
    /// whose open it had not answered: a decoder stuck past its limit is let go, never stopped,
    /// and may bring the process down later, so a crash of this stage host may be that
    /// decoder's (`pictures_host_stopped`).
    let_go: bool,
}

/// The pictures let go with their stage host ([`Pictures::lose_all`]).
pub(super) struct Lost {
    /// The runs, and whether their start still waited.
    pub(super) runs: Vec<(DocId, CueId, RunId, bool)>,
    /// What had a decoder running there.
    pub(super) open: Vec<Opens>,
    /// What was shown there with a blend mode or effects.
    pub(super) shown: Vec<Opens>,
    /// A decoder let go may have been running there too (`Pictures::let_go`).
    pub(super) let_go: bool,
}

/// Ids of a table of pictures: a table of auditions has its own range, so a picture or a sequence
/// says which it is of.
const IDS: u32 = 48;

impl Pictures {
    /// The table of auditions `n`, from 1; the show's is 0.
    pub(super) fn numbered(n: u64) -> Self {
        let first = n << IDS;
        Self {
            next: first,
            sequence: sequence::Sequences::numbered(first),
            first,
            ..Self::default()
        }
    }

    /// Whether picture or sequence `id` is one of this table's.
    pub(super) fn numbers(&self, id: u64) -> bool {
        id >> IDS == self.first >> IDS
    }

    /// Goes on from the clock `other` told the stage host they share, and from the starts it
    /// numbered: of two pictures there started on one sample the later lies on top, whosever they
    /// are.
    pub(super) fn share_clock(&mut self, other: &mut Self) {
        self.clock_told = self.clock_told.max(other.clock_told);
        other.clock_told = self.clock_told;
        self.clock_sent = other.clock_sent;
        self.numbered = self.numbered.max(other.numbered);
        other.numbered = self.numbered;
    }

    /// Nothing is up, held or left to tell.
    pub(super) fn is_empty(&self) -> bool {
        self.live.is_empty() && self.held.is_empty() && self.failed.is_empty()
    }

    pub(super) fn up(&self) -> usize {
        self.live.len()
    }

    /// Starts waiting for their picture's open, not paused.
    pub(super) fn waiting(&self) -> usize {
        (self.live.values())
            .filter(|l| l.wait.as_ref().is_some_and(|w| !w.paused))
            .count()
    }

    /// Whether `doc` has a picture here, up or waiting for its probe, a stop held, or one of the
    /// sequences `gates`.
    pub(super) fn concerns(&self, doc: DocId, gates: &[u64]) -> bool {
        self.runs(doc).next().is_some()
            || self.sequence.holds_stops_of(doc)
            || gates.iter().any(|g| self.numbers(*g))
    }

    pub(super) fn has_failed(&self, doc: DocId) -> bool {
        self.failed.iter().any(|(d, ..)| *d == doc)
    }

    /// The runs of `doc` with a picture up or waiting for its probe.
    pub(super) fn runs(&self, doc: DocId) -> impl Iterator<Item = RunId> + '_ {
        let live = (self.live.values().filter(move |l| l.doc == doc)).map(|l| l.run);
        live.chain((self.held.iter().filter(move |h| h.doc == doc)).map(|h| h.run))
    }

    pub(super) fn holds(&self, doc: DocId, run: RunId) -> bool {
        self.runs(doc).any(|r| r == run)
    }

    /// Whether a picture of `cue` is up.
    pub(super) fn shows(&self, doc: DocId, cue: CueId) -> bool {
        self.live.values().any(|l| l.doc == doc && l.cue == cue)
    }

    pub(super) fn held_cues(&self, doc: DocId) -> impl Iterator<Item = CueId> + '_ {
        (self.held.iter().filter(move |h| h.doc == doc)).map(|h| h.cue)
    }

    /// The file run `run`'s picture was loaded from.
    pub(super) fn file_of(&self, doc: DocId, run: RunId) -> Option<&Arc<PictureReady>> {
        self.live.get(&self.find(doc, run)?)?.file.as_ref()
    }

    /// The pictures of `doc` on none of `stages`.
    pub(super) fn off_stage(&self, doc: DocId, stages: &[openlab_core::Stage]) -> Vec<u64> {
        let there = |l: &Live| stages.iter().any(|s| Some(s.id) == l.stage());
        (self.live.iter())
            .filter(|(_, l)| l.doc == doc && !there(l))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Those of auditions that are seen on their stage: played, and with `window` there, that
    /// one open.
    fn seen<'a>(
        &'a mut self,
        window: impl Fn(DocId, StageId) -> bool + 'a,
    ) -> impl Iterator<Item = (u64, &'a mut Live)> {
        (self.live.iter_mut()).filter_map(move |(id, l)| {
            let stage = l.stage()?;
            (l.motion.is_some() && window(l.doc, stage)).then_some((*id, l))
        })
    }

    /// Whether any of [`Self::seen`] is.
    pub(super) fn any_seen(&mut self, window: impl Fn(DocId, StageId) -> bool) -> bool {
        self.seen(window).next().is_some()
    }

    /// Those of [`Self::seen`] with an effect that is costly for the graphics card go without it
    /// from now on, to the end of their run: which these are.
    pub(super) fn shed_seen(&mut self, window: impl Fn(DocId, StageId) -> bool) -> Vec<u64> {
        let mut gone = Vec::new();
        for (id, l) in self.seen(window) {
            if let ToStage::Load { look, shed, .. } = &mut l.load
                && !*shed
                && look.reads_around()
            {
                *shed = true;
                gone.push(id);
            }
        }
        gone
    }

    /// Whether run `run` plays with its picture on a stage whose window is not open.
    pub(super) fn is_unseen(
        &mut self,
        run: RunId,
        window: impl Fn(DocId, StageId) -> bool,
    ) -> bool {
        let up = |l: &Live| l.run == run && l.motion.is_some();
        self.live.values().any(up) && !self.seen(window).any(|(_, l)| l.run == run)
    }

    /// Lets go of every picture up, its stage host gone: their runs, and whether their start still
    /// waited (nothing seen or heard), and what may be why it is gone.
    /// `effects`: it drew blend modes and effects.
    pub(super) fn lose_all(&mut self, effects: bool) -> Lost {
        let let_go = std::mem::take(&mut self.let_go);
        let open = (self.live.values().filter(|l| decoding(l)))
            .map(Live::opens)
            .collect();
        let shown = (self.live.values().filter(|l| effects && shows_effects(l)))
            .map(Live::opens)
            .collect();
        self.clock_sent = None;
        self.sequence.drop_picture_stops();
        self.lost = self.live.keys().copied().collect();
        let gone = std::mem::take(&mut self.live).into_values();
        let runs = gone.map(|l| (l.doc, l.cue, l.run, l.wait.is_some()));
        Lost {
            runs: runs.collect(),
            open,
            shown,
            let_go,
        }
    }

    /// Whether a decoder of one of these, or of one opening ahead, may bring their stage host down.
    pub(super) fn may_crash(&self) -> bool {
        let runs = |l: &Live| decoding(l) && !l.held_back;
        self.let_go || self.primes.opening() || self.live.values().any(runs)
    }

    /// No picture of a run is opening, on trial or waiting for its file's probe.
    pub(super) fn settled(&self) -> bool {
        let settled = |l: &Live| l.opened && !l.held_back && l.trial.is_none();
        self.held.is_empty() && self.live.values().all(settled)
    }

    /// About how many bytes these take, those opened ahead too.
    pub(super) fn bytes(&self) -> u64 {
        let live = (self.live.values()).map(|l| picture_bytes(l.file.as_ref()));
        live.chain(self.primes.bytes()).sum()
    }

    /// Whether one of these may be why their stage host stopped: by a decoder, or by the blend modes
    /// and effects it shows, if that stage host draws them (`effects`).
    pub(super) fn may_stop_host(&self, effects: bool) -> bool {
        let shows = |l: &Live| shows_effects(l) && !l.held_back;
        self.may_crash() || (effects && self.live.values().any(shows))
    }

    /// See [`Engine::picture_progress`].
    pub(super) fn progress(
        &self,
        doc: DocId,
        rendered: SampleTime,
        rate: u32,
    ) -> Vec<(CueId, f64, Option<f64>, Option<f64>)> {
        (self.live.values())
            .filter(|l| l.doc == doc)
            .filter_map(|l| {
                let (from, offset) = l.motion?;
                let elapsed = match from {
                    Some(at) => offset + seconds(rendered.saturating_sub(at), rate),
                    None => offset,
                };
                let elapsed = match l.length {
                    Some(length) => elapsed.min(length),
                    None => elapsed,
                };
                let remaining = l.length.map(|length| (length - elapsed).max(0.0));
                // A movie's place in its file: where its plan is (inside a loop, the loop's
                // pass), held on its last frame once the plan is over.
                let position = match &l.plan {
                    Some(p) => Some(p.position(elapsed)),
                    None => (!l.still).then_some(elapsed),
                };
                Some((l.cue, elapsed, remaining, position))
            })
            .collect()
    }

    /// The place of a start asked now and dated `at`.
    fn place(&mut self, at: SampleTime) -> Stacked {
        self.numbered += 1;
        (at, self.numbered)
    }

    fn find(&self, doc: DocId, run: RunId) -> Option<u64> {
        self.live
            .iter()
            .find(|(_, l)| l.doc == doc && l.run == run)
            .map(|(id, _)| *id)
    }

    fn held_mut(&mut self, doc: DocId, run: RunId) -> Option<&mut Held> {
        self.held.iter_mut().find(|h| h.doc == doc && h.run == run)
    }

    fn take_held(&mut self, doc: DocId, run: RunId) -> Option<Held> {
        let at = self
            .held
            .iter()
            .position(|h| h.doc == doc && h.run == run)?;
        Some(self.held.swap_remove(at))
    }
}

/// Why a Video cue cannot be loaded now.
enum Refused {
    /// Its file's probe has not answered yet: the run waits for it.
    Pending,
    /// It cannot play: the cue breaks.
    Failed(&'static str),
}

/// What a Video cue plays: its file's probe and its stage.
struct Plays {
    path: String,
    /// The probe it was read from (none for a Text cue).
    file: Option<Arc<PictureReady>>,
    still: bool,
    stage: StageId,
    geometry: VideoGeometry,
    /// The action's length in seconds, if it has one (a still's typed duration; a movie's is
    /// its plan's).
    length: Option<f64>,
    /// A still's integrated fades: in from its start, out to the end of its typed duration (none
    /// while it has none, as a movie looping for ever has none).
    still_fades: PictureFades,
    /// What a movie's plan is built on (its length as media on the engine's clock, or the
    /// probe of the audio track its sound plays), and its time and loops.
    movie: Option<(MediaInfo, VideoTiming)>,
    /// A Text cue's picture, which the stage host draws itself (no file).
    text: Option<Box<TextPicture>>,
}

/// A movie's plan at `rate` from the top of its action, and the action's length (`None` if it
/// loops for ever).
fn movie_table(
    file: &MediaInfo,
    timing: &VideoTiming,
    rate: std::num::NonZeroU32,
) -> Result<(Vec<Slice>, Option<SampleTime>), &'static str> {
    let top = cue_slices(&movie_spec(timing), file, rate, 0)
        .map_err(|_| "its trims and loops cannot be played")?;
    let total = total_frames(&top);
    Ok((top, total))
}

/// The speed a movie plays at.
fn speed_of(timing: &VideoTiming) -> Speed {
    Speed::new(timing.rate, timing.preserve_pitch)
}

/// What a movie's plan is planned from.
fn movie_spec(timing: &VideoTiming) -> PlanSpec<'_> {
    PlanSpec {
        start_time: timing.start_time,
        end_time: timing.end_time,
        slices: &timing.slices,
        last_slice_play_count: timing.last_slice_play_count,
        speed: speed_of(timing),
    }
}

/// The passes the stage host follows for `table`, whose movie plays at `speed`.
fn passes(table: &[Slice], speed: Speed, rate: u32) -> Vec<PlanPass> {
    table
        .iter()
        .map(|s| PlanPass {
            from: speed.in_file(seconds(s.start, rate)),
            length: speed.in_file(seconds(s.frames, rate)),
            speed: speed.rate(),
            plays: match s.plays {
                Passes::Times(n) => n,
                Passes::Infinite => 0,
            },
        })
        .collect()
}

/// Where in the file a movie following `passes` is `into` seconds into them: past their end,
/// just before the end of the last pass (the frame it holds), never further on.
fn position_in(passes: &[PlanPass], into: f64) -> f64 {
    plan_point(passes, into).map_or(0.0, |p| p.position)
}

/// Seconds into `passes` at which a movie following them first stands at file second `at`: the
/// start of the pass that holds it (a point in a pass that repeats is its first play), the start
/// of the next pass for a point in a gap or before the first (the nearest trim), and for a point
/// at or past the end trim the end of the last pass's first play (as an Audio cue's seek: its
/// other plays follow). A pass that loops until devamped is left after one play.
fn action_at(passes: &[PlanPass], at: f64) -> f64 {
    let mut elapsed = 0.0;
    let mut end_trim = 0.0;
    for p in passes {
        if at < p.from {
            return elapsed;
        }
        if at < p.from + p.length || p.plays == 0 {
            return elapsed + (at - p.from).clamp(0.0, p.length) / p.speed;
        }
        end_trim = elapsed + p.lasts();
        elapsed += p.lasts() * f64::from(p.plays);
    }
    end_trim
}

/// Whether the slice `point` samples into `table` is in loops, in any of its passes, by the plan
/// the table was made from (`planned`; else the table's own entries).
fn loops_at(
    table: &[Slice],
    point: SampleTime,
    planned: Option<&Planned>,
    rate: std::num::NonZeroU32,
) -> bool {
    let mut left = point;
    let at = table.iter().position(|s| {
        let whole = match s.plays {
            Passes::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Passes::Infinite => u64::MAX,
        };
        let here = left < whole;
        left = left.saturating_sub(whole);
        here
    });
    let Some((k, s)) = at.and_then(|k| table.get(k).map(|s| (k, s))) else {
        return false;
    };
    planned.map_or_else(
        || openlab_audio::slice_loops(table, k),
        |p| p.loops(s.index, rate),
    )
}

/// Where a devamp at `elapsed` samples into `table` leaves its loop: the table with the pass
/// under way the last of its slice (and the slice's later entries dropped, or everything after
/// with `stop`), and the samples into the table it leaves on. `None` when the table has ended
/// there or a play count would not fit.
fn devamped(table: &[Slice], elapsed: SampleTime, stop: bool) -> Option<(Vec<Slice>, SampleTime)> {
    let mut start = 0u64;
    for (i, s) in table.iter().enumerate() {
        let whole = match s.plays {
            Passes::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Passes::Infinite => u64::MAX,
        };
        let into = elapsed.saturating_sub(start);
        if into < whole && s.frames > 0 {
            let pass = into / s.frames;
            let leaves = start.saturating_add((pass + 1).saturating_mul(s.frames));
            let mut out: Vec<Slice> = table.get(..i).unwrap_or_default().to_vec();
            out.push(Slice {
                plays: Passes::Times(u32::try_from(pass + 1).ok()?),
                ..*s
            });
            if !stop {
                // The rest of this slice's plays (a loop split by a start part way in) are
                // left; the slices after it play as planned.
                out.extend(table.iter().skip(i + 1).skip_while(|n| n.index == s.index));
            }
            return Some((out, leaves));
        }
        start = start.saturating_add(whole);
    }
    None
}

/// What `table` has played after `played` frames of it, as a table of its own: its whole
/// passes, then the part of the pass under way.
fn played_part(table: &[Slice], played: u64) -> Vec<Slice> {
    let mut out = Vec::new();
    let mut left = played;
    for s in table.iter().filter(|s| s.frames > 0) {
        if left == 0 {
            break;
        }
        let whole = match s.plays {
            Passes::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Passes::Infinite => u64::MAX,
        };
        if left >= whole {
            out.push(*s);
            left -= whole;
            continue;
        }
        if let Ok(n @ 1..) = u32::try_from(left / s.frames) {
            out.push(Slice {
                plays: Passes::Times(n),
                ..*s
            });
        }
        if let Some(within) = left.checked_rem(s.frames).filter(|&w| w > 0) {
            out.push(Slice {
                frames: within,
                plays: Passes::Times(1),
                ..*s
            });
        }
        break;
    }
    out
}

/// What a movie run's picture tells its cue of a plan `total` samples long (`None`: it loops
/// until devamped), its own time running `late` behind its action's.
fn length_input(cue: CueId, run: RunId, total: Option<u64>, late: i64) -> Input {
    match total {
        Some(t) => Input::ActionLength {
            cue,
            run,
            frames: plus_late(t, late),
        },
        None => Input::ActionLengthUnknown { cue, run },
    }
}

/// `a - b`, saturating.
fn signed(a: u64, b: u64) -> i64 {
    if a >= b {
        i64::try_from(a - b).unwrap_or(i64::MAX)
    } else {
        i64::try_from(b - a).map_or(i64::MIN, |d| -d)
    }
}

/// Frames from `played` to the end of the pass `table` is in then; `None` past its end.
fn to_pass_end(table: &[Slice], played: u64) -> Option<u64> {
    let mut start = 0u64;
    for s in table.iter().filter(|s| s.frames > 0) {
        let whole = match s.plays {
            Passes::Times(n) => s.frames.saturating_mul(u64::from(n)),
            Passes::Infinite => u64::MAX,
        };
        let into = played.checked_sub(start)?;
        if into < whole {
            return Some(s.frames - into % s.frames);
        }
        start = start.saturating_add(whole);
    }
    None
}

/// A movie run's table once its cue's slices or counts were edited (Q886), the edit taking
/// over `played` frames into it: what it has played to there, then what the new plan plays from
/// there as an Audio cue's voice would ([`replanned`]; `base` is the run's table with any devamp
/// cut still ahead, `planned` what it was planned from, `top` the edited plan from the top).
/// The part of the pass under way before and after the point is one pass. `None` when the new
/// plan cannot take over there, or the table would be longer than the stage host takes.
fn edited_table(
    base: (&[Slice], &[u64], bool),
    played: u64,
    planned: Option<&Planned>,
    top: &[Slice],
    rate: std::num::NonZeroU32,
) -> Option<Vec<Slice>> {
    let rest = replanned(base, played, planned, top, rate)?;
    let mut out = played_part(base.0, played);
    let mut rest = rest.into_iter().peekable();
    if let (Some(last), Some(first)) = (out.last_mut(), rest.peek())
        && last.index == first.index
        && last.plays == Passes::Times(1)
        && first.plays == Passes::Times(1)
        && last.start.saturating_add(last.frames) == first.start
    {
        last.frames = last.frames.saturating_add(first.frames);
        rest.next();
    }
    out.extend(rest);
    (out.len() <= MAX_PLAN_PASSES).then_some(out)
}

/// The plan from the top and the table a movie run takes once its cue's slices or counts were
/// edited, from `base` (what it plays, its plan from the top while a devamp is under way) by
/// [`edited_table`] (`played`, `planned`, `top`, `rate` as there). A devamp under way (`cut`:
/// the table frame it leaves its loop on, and its stop) is cut into the table alone: the plan
/// from the top keeps the loop, as a devamp's own does, since a resume drops a devamp still
/// pending (the cue engine asks again).
fn edited_plans(
    base: &[Slice],
    cut: Option<(u64, bool)>,
    (played, planned, top, rate): (u64, Option<&Planned>, &[Slice], std::num::NonZeroU32),
) -> Option<(Vec<Slice>, Vec<Slice>)> {
    match cut {
        Some((at, stop)) => {
            let table = edited_table((base, &[at], stop), played, planned, top, rate)?;
            let whole = edited_table((base, &[], false), played, planned, top, rate)
                .unwrap_or_else(|| table.clone());
            Some((whole, table))
        }
        None => {
            let table = edited_table((base, &[], false), played, planned, top, rate)?;
            Some((table.clone(), table))
        }
    }
}

impl Engine {
    /// Sends a picture message to the stage host, if one runs.
    pub(super) fn picture(&self, message: ToStage) {
        // One of the auditions' that is not known to be up is sent every picture once it is: what
        // reached it between its `hello` and the word of it here would be opened twice.
        if self.place() == Place::Windows && !self.stages.link.up {
            return;
        }
        if let Some(host) = self.stages_host() {
            // Known before it can crash over this; lowered by `guests_on_show_host`.
            if self.place() == Place::Outputs
                && matches!(message, ToStage::Load { .. } | ToStage::Play { .. })
            {
                host.set_guests(true);
            }
            host.picture(message);
        }
    }

    /// The pictures of `doc` that have started and `covers` names go from sight over `fade` samples from `now`, for good,
    /// and play on ([`ToStage::Hush`]); one that is not up yet never comes up. Returns the runs
    /// that have started.
    pub(super) fn hush_pictures(
        &mut self,
        doc: DocId,
        covers: impl Fn(CueId, RunId) -> bool,
        now: SampleTime,
        fade: SampleTime,
    ) -> Vec<RunId> {
        let started = (self.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && covers(l.cue, l.run))
            .filter(|(_, l)| l.first.is_some() || l.wait.is_some())
            .map(|(id, l)| (*id, l.run, if l.first.is_some() { fade } else { 0 }));
        let started: Vec<_> = started.collect();
        let held = (self.pictures.held.iter())
            .filter(|h| h.doc == doc && covers(h.cue, h.run))
            .filter(|h| h.start.is_some() || h.paused)
            .map(|h| h.run);
        let runs = held.chain(started.iter().map(|s| s.1)).collect();
        for (picture, _, fade) in started {
            self.hush_picture(picture, now, fade);
        }
        runs
    }

    /// See [`Control::pictures_in_sight`](super::Control::pictures_in_sight).
    #[cfg(feature = "test-support")]
    pub(super) fn pictures_in_sight(&self) -> Vec<CueId> {
        let up = |l: &&Live| l.first.is_some() && l.stop.is_none() && l.hush.is_none();
        let mut cues: Vec<CueId> = (self.pictures.live.values())
            .filter(up)
            .map(|l| l.cue)
            .collect();
        cues.sort_unstable();
        cues
    }

    fn hush_picture(&mut self, picture: u64, at: SampleTime, fade: SampleTime) {
        let Some(l) = self.pictures.live.get_mut(&picture) else {
            return;
        };
        let end = |at: SampleTime, fade| at.saturating_add(fade);
        if let Some(ToStage::Hush {
            at: was, fade: f, ..
        }) = l.hush
            && end(was, f) <= end(at, fade)
        {
            return;
        }
        let hush = ToStage::Hush { picture, at, fade };
        l.hush = Some(hush.clone());
        self.picture(hush);
    }

    /// The clock the stage host draws by: the sample the listener hears now
    /// ([`Engine::heard`]), never behind the last one told, so a picture is never taken back
    /// when the device's latency grows or the device changes (it holds instead).
    fn picture_sample(&mut self) -> SampleTime {
        let sample = self.heard().max(self.pictures.clock_told);
        self.pictures.clock_told = sample;
        sample
    }

    /// Tells the stage host the clock now, when it moved far enough since it was last told
    /// (or `force`) and any picture is up.
    pub(super) fn picture_clock(&mut self, force: bool) {
        if self.pictures.live.is_empty() {
            return;
        }
        let now = self.picture_sample();
        let every = u64::from(self.rate.get()) * CLOCK_EVERY_MS / 1000;
        if !force
            && self
                .pictures
                .clock_sent
                .is_some_and(|sent| now.saturating_sub(sent) < every.max(1))
        {
            return;
        }
        self.pictures.clock_sent = Some(now);
        let clock = ToStage::Clock {
            sample: now,
            rate: self.rate.get(),
        };
        match self.stages_host() {
            // Before a play or a probe the clock must arrive; between them, only the newest
            // matters.
            Some(host) if force => host.picture(clock),
            Some(host) => host.routine_clock(clock),
            None => {}
        }
    }

    /// A stage host started: it is sent the clock and every picture again.
    pub(super) fn resend_pictures(&mut self) {
        for picture in std::mem::take(&mut self.pictures.lost) {
            self.picture(ToStage::Unload { picture });
        }
        if self.pictures.live.is_empty() {
            return;
        }
        for l in self.pictures.live.values_mut() {
            l.opened = false;
            l.plain = None;
        }
        self.pictures.clock_sent = None;
        self.picture_clock(true);
        let messages: Vec<ToStage> = (self.pictures.live.values())
            .filter(|l| !l.held_back)
            .flat_map(Live::messages)
            .collect();
        for m in messages {
            self.picture(m);
        }
    }

    /// The stage host has `picture`'s file open; `true` if it was opened ahead (the docs then
    /// open their next).
    pub(super) fn picture_opened(&mut self, picture: u64, file: Option<FileId>) -> bool {
        if self.prime_opened(picture, file) {
            return true;
        }
        if let Some(l) = self.pictures.live.get_mut(&picture) {
            l.opened = true;
            l.shows = file;
        }
        false
    }

    /// The stage host stopped. Only a crash of its own (`crashed`: not a kill by the
    /// supervisor or from outside) can have been caused by a picture's file, and only by one
    /// it was opening or decoding then: one not yet open, or a movie playing (a still once open,
    /// and a movie paused or not yet played, have no decoder running). Those are suspects.
    /// - One tried alone after a hold-back (`trial`) when the crash came is the culprit, its
    ///   cue breaks, if nothing else was opening or decoding then (a GO meanwhile, a picture
    ///   opened ahead); else it is a suspect with the others.
    /// - A suspect at a second crash within `SUSPECT_WINDOW_S`, if it is the only one, is the
    ///   culprit too. If several are, they are held back (kept off the stage host, their cues
    ///   running unseen) and tried again one at a time, the earliest suspected last
    ///   (`try_held_back_pictures`), so the bad file ends up alone and only its cue breaks.
    /// - Everything else is sent to the next stage host.
    /// - A picture being opened ahead at the crash is a suspect too, counted by its file with
    ///   the runs' (`suspects.rs`). A file opened ahead that is the only repeat suspect is not opened ahead again; with others, the running ones are
    ///   tried alone and nothing is opened ahead meanwhile, so it ends up alone too.
    /// - A picture or prime this stage host reported failed, or a picture dropped before it
    ///   answered its open (`let_go`), is gone from the engine, but its decoder may still be
    ///   running there, stuck past its limit. After one, no
    ///   running picture is the culprit of a crash, alone or on trial: those suspected twice
    ///   are tried alone on the next stage host, which has no such decoder.
    pub(super) fn pictures_host_stopped(&mut self, crashed: bool) {
        let ahead = self.primes_host_stopped(crashed);
        let let_go = std::mem::take(&mut self.pictures.let_go);
        for l in self.pictures.live.values_mut() {
            l.trial = l.trial.filter(|_| crashed);
        }
        if !crashed {
            return;
        }
        let now = self.now();
        let probation = seconds_to_samples(PROBATION_S, self.rate);
        let on_trial: Vec<u64> = self
            .pictures
            .live
            .iter()
            .filter(|(_, l)| l.trial.is_some_and(|t| now.saturating_sub(t) < probation))
            .map(|(id, _)| *id)
            .collect();
        // The pictures on trial are the culprit only if nothing else was opening or decoding
        // (a GO meanwhile, or a picture opened ahead): else they are suspects with the rest.
        let others = ahead.is_some()
            || let_go
            || (self.pictures.live.iter())
                .any(|(id, l)| !on_trial.contains(id) && !l.held_back && decoding(l));
        if !on_trial.is_empty() && !others {
            for picture in on_trial {
                if let Some(opens) = self.pictures.live.get(&picture).map(Live::opens) {
                    self.bar(&opens);
                }
                self.picture_failed(
                    picture,
                    "the video output crashed while it played this file".to_owned(),
                );
            }
            return;
        }
        let mut open = Vec::new();
        for l in self.pictures.live.values_mut() {
            l.trial = None;
            if decoding(l) && !l.held_back {
                open.push((l.opens(), true));
            }
        }
        open.extend(ahead.into_iter().map(|o| (o, false)));
        let repeat = self.stages.suspects.count(open, true, now, self.rate);
        let of = |o: &Opens| -> Vec<u64> {
            (self.pictures.live.iter())
                .filter(|(_, l)| decoding(l) && !l.held_back && same_opens(&l.opens(), o))
                .map(|(id, _)| *id)
                .collect()
        };
        let playing: Vec<(&Opens, Vec<u64>)> = (repeat.iter())
            .map(|o| (o, of(o)))
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        match (playing.as_slice(), repeat.as_slice()) {
            (_, []) => {}
            ([], [ahead, ..]) => self.bar_prime_file(&ahead.0),
            ([(culprit, ids)], [_]) if !let_go => {
                self.bar(culprit);
                for picture in ids {
                    self.picture_failed(
                        *picture,
                        "the video output crashed twice while it played this file".to_owned(),
                    );
                }
            }
            (several, _) => {
                for id in several.iter().flat_map(|(_, ids)| ids) {
                    if let Some(l) = self.pictures.live.get_mut(id) {
                        l.held_back = true;
                    }
                }
            }
        }
    }

    /// `opens` is why a stage host crashed: no cue and no audition plays it for a while, and it is
    /// not opened ahead again.
    fn bar(&mut self, opens: &Opens) {
        let now = self.now();
        self.stages.suspects.bar(opens, now);
        self.pictures.primes.keep_from(opens.0.clone());
    }

    /// A stage host stopped (`why`) with the auditions' pictures `lost` on it: the one place that
    /// says whose doing that is (the rule at the top of `suspects.rs`). With nothing of the show's
    /// there that may be why (`shared`) a crash counts against their files as against those of the
    /// show, one at its second barred if it is the only one that may be why; else they are kept from
    /// auditions alone. So is one shown with effects: they may be why, and no other cue of its file
    /// need have them. A hang is a picture's only by its effects.
    pub(super) fn suspect_auditions(&mut self, lost: Lost, why: Why, shared: bool) {
        let now = self.now();
        let for_show = why.crashed && !shared && lost.shown.is_empty();
        let open = lost.open.into_iter().filter(|_| why.crashed);
        let open = open.chain(lost.shown).map(|o| (o, true));
        let repeat = (self.stages.suspects).count(open, for_show, now, self.rate);
        if let ([culprit], false) = (repeat.as_slice(), lost.let_go) {
            self.bar(culprit);
        }
    }

    /// Each tick: a picture held back after crashes is sent again alone once the stage host
    /// is up and no other is on trial, the latest suspected first; one whose trial passed
    /// without a crash is cleared.
    pub(super) fn try_held_back_pictures(&mut self, now: SampleTime) {
        let probation = seconds_to_samples(PROBATION_S, self.rate);
        let mut trying = false;
        for l in self.pictures.live.values_mut() {
            match l.trial {
                Some(t) if now.saturating_sub(t) >= probation => {
                    l.trial = None;
                    self.stages.suspects.forget(&l.opens());
                }
                Some(_) => trying = true,
                None => {}
            }
        }
        if trying || !self.stages.link.up {
            return;
        }
        let next = self
            .pictures
            .live
            .iter()
            .filter(|(_, l)| l.held_back)
            .max_by_key(|(id, l)| (self.stages.suspects.since(&l.opens()), **id))
            .map(|(id, _)| *id);
        let Some(id) = next else { return };
        let Some(l) = self.pictures.live.get_mut(&id) else {
            return;
        };
        l.held_back = false;
        l.trial = Some(now);
        l.opened = false;
        let messages = l.messages();
        self.picture_clock(true);
        for m in messages {
            self.picture(m);
        }
    }

    /// Whether the pictures tried alone after crashes are all done since the last call (passed
    /// or broken): pictures may be opened ahead again.
    pub(super) fn trials_ended(&mut self) -> bool {
        let on = self.pictures_on_trial();
        let ended = self.pictures.on_trial && !on;
        self.pictures.on_trial = on;
        ended
    }

    /// Pictures are being tried alone after crashes (held back, or on trial): nothing is
    /// opened ahead meanwhile, so a crash names the picture on trial.
    fn pictures_on_trial(&self) -> bool {
        (self.pictures.live.values()).any(|l| l.held_back || l.trial.is_some())
    }

    /// What the stage host said of a picture on the video clock, kept for its doc's next tick:
    /// only the latest (a loss is never replaced), so a flood of reports holds nothing more.
    pub(super) fn picture_paced(&mut self, picture: u64, news: PaceNews) {
        if let Some(p) = (self.pictures.live.get_mut(&picture)).and_then(|l| l.paced.as_mut())
            && !p.lost
            && !matches!(p.news, Some(PaceNews::Lost { .. }))
        {
            p.news = Some(news);
        }
    }

    /// Test support: as [`super::Control::fake_pace_report`], on sample `at`.
    #[cfg(feature = "test-support")]
    pub(super) fn fake_pace_report(
        &mut self,
        cue: CueId,
        at: SampleTime,
        off: f64,
        stale: bool,
        lost: bool,
    ) {
        let rate = self.rate.get();
        let found = self
            .pictures
            .live
            .iter()
            .find_map(|(id, l)| match (&l.now, &l.plan) {
                (Some(ToStage::Play { at: from, .. }), Some(plan)) if l.cue == cue => {
                    let into = seconds(plan.into + at.saturating_sub(plan.at), rate) + off;
                    Some((*id, *from, into))
                }
                _ => None,
            });
        let Some((id, from, into)) = found else {
            return;
        };
        let from = if stale { from.saturating_sub(1) } else { from };
        let news = if lost {
            PaceNews::Lost {
                from,
                at,
                into,
                reason: "a test said so".into(),
            }
        } else {
            PaceNews::At { from, at, into }
        };
        self.picture_paced(id, news);
    }

    /// The stage host reported a picture or prime failed: a crash of it from now on may be that
    /// picture's decoder, let go there (`pictures_host_stopped`).
    pub(super) fn picture_let_go(&mut self) {
        self.pictures.let_go = true;
    }

    /// Takes `picture` from the pictures up. One whose open the stage host up has not answered
    /// leaves its decoder there, maybe stuck past its limit and let go: a crash of that stage
    /// host may be that decoder's (`let_go`, as for a failure the stage host reports).
    fn drop_live(&mut self, picture: u64) -> Option<Live> {
        let l = self.pictures.live.remove(&picture)?;
        if !l.opened && !l.held_back && self.stages.link.up {
            self.pictures.let_go = true;
        }
        Some(l)
    }

    /// The stage host could not decode or draw `picture`: its cue breaks at its doc's next
    /// tick.
    pub(super) fn picture_failed(&mut self, picture: u64, reason: String) {
        if let Some(l) = self.drop_live(picture) {
            let waited = l.wait.is_some();
            self.pictures
                .failed
                .push((l.doc, l.cue, l.run, reason, waited));
        }
    }

    /// Sends a stop held with a sequence (`ToStage::Stop`, its date and fade as it goes). The
    /// picture leaves the stage host when that stop is over, so its end moves there: it is
    /// kept, and the clock kept going, until the stage host is told a clock past it.
    fn send_held_stop(&mut self, stop: ToStage) {
        if let ToStage::Stop {
            picture, at, fade, ..
        } = &stop
            && let Some(l) = self.pictures.live.get_mut(picture)
        {
            let end = at.saturating_add(*fade);
            l.ends = Some(l.ends.map_or(end, |e| e.max(end)));
            // A new stage host is sent it as it went.
            l.stop = Some(stop.clone());
        }
        self.picture(stop);
    }

    /// Pictures whose stop is over by the clock the stage host draws by (heard, so after the
    /// engine's own clock by the device's latency) are forgotten. One whose stop is still held
    /// stays: its stop has yet to go, and the clock must reach that stop's end. Whether any was:
    /// its cue may be opened ahead again.
    pub(super) fn prune_pictures(&mut self) -> bool {
        if self.pictures.live.is_empty() {
            return false;
        }
        let now = self.picture_sample();
        let before = self.pictures.live.len();
        let held = self.pictures.sequence.held_pictures();
        let over: Vec<u64> = (self.pictures.live.iter())
            .filter(|(id, l)| !held.contains(id) && l.ends.is_some_and(|end| end < now))
            .map(|(id, _)| *id)
            .collect();
        for picture in over {
            self.drop_live(picture);
        }
        // The clock past their ends, so the stage host drops them now: with no picture left up
        // no more clocks go, and one held short of an end would keep its last frame drawn.
        let gone = self.pictures.live.len() < before;
        if gone {
            self.picture(ToStage::Clock {
                sample: now,
                rate: self.rate.get(),
            });
            self.pictures.clock_sent = Some(now);
        }
        gone
    }

    /// A doc closed: its pictures go.
    pub(super) fn drop_doc_pictures(&mut self, doc: DocId) {
        self.drop_doc_primes(doc);
        let gone: Vec<u64> = self
            .pictures
            .live
            .iter()
            .filter(|(_, l)| l.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        for picture in gone {
            self.drop_live(picture);
            self.picture(ToStage::Unload { picture });
        }
        self.pictures.held.retain(|h| h.doc != doc);
        self.pictures.sequence.drop_doc(doc);
    }

    /// Test support: the stage host is told the clock now, before it draws for a probe.
    #[cfg(feature = "test-support")]
    pub(super) fn picture_clock_now(&mut self) {
        let now = self.picture_sample();
        self.pictures.clock_sent = Some(now);
        self.picture(ToStage::Clock {
            sample: now,
            rate: self.rate.get(),
        });
    }

    /// The cue of one of `doc`'s pictures up (or stopping) on `stage`: the stage its load
    /// put it on, whatever stage the cue has been aimed at since.
    pub(super) fn cue_with_picture_on(&self, doc: DocId, stage: StageId) -> Option<CueId> {
        self.pictures
            .live
            .values()
            .find(|l| {
                l.doc == doc && matches!(&l.load, ToStage::Load { stage: s, .. } if *s == stage)
            })
            .map(|l| l.cue)
    }

    /// Pictures up, every doc's (tests).
    pub(super) fn pictures_live(&self) -> usize {
        self.pictures.live.len()
    }

    /// Progress of this doc's Video cues whose picture has played: (cue, elapsed seconds into
    /// the action, remaining seconds if it has an end, seconds into a video's file). Elapsed
    /// follows the engine clock from the picture's play (its load-to-time offset included)
    /// and holds while paused; a still with no duration has no end, as any cue without one.
    pub(super) fn picture_progress(
        &self,
        doc: DocId,
        rendered: SampleTime,
    ) -> Vec<(CueId, f64, Option<f64>, Option<f64>)> {
        self.pictures.progress(doc, rendered, self.rate.get())
    }

    /// Where in its file each Video cue's picture that is loaded and not yet played stands (the
    /// frame it opens on, seconds), for a loaded cue's position line. A still has none.
    pub(super) fn loaded_pictures(&self, doc: DocId) -> Vec<(CueId, f64)> {
        self.pictures
            .live
            .values()
            .filter(|l| l.doc == doc && l.motion.is_none() && !l.still && l.wait.is_none())
            .filter_map(|l| match &l.load {
                ToStage::Load { offset, .. } => Some((l.cue, *offset)),
                _ => None,
            })
            .collect()
    }

    /// Pictures up whose file the stage host has open (tests).
    pub(super) fn pictures_opened(&self) -> usize {
        self.pictures.live.values().filter(|l| l.opened).count()
    }

    /// Pictures being tried alone after crashes (tests).
    pub(super) fn picture_trials(&self) -> usize {
        self.pictures
            .live
            .values()
            .filter(|l| l.trial.is_some())
            .count()
    }

    /// Starts waiting for their picture's open, not paused (tests).
    pub(super) fn pictures_waiting(&self) -> usize {
        self.pictures.waiting() + self.audition_pictures_waiting()
    }

    /// Whether a start may wait for its picture's open: a stage host is up that draws
    /// pictures, or the auditions' is on its way. Otherwise nothing would answer, and the cue plays
    /// unseen as it would anyway.
    fn opens_pictures(&self) -> bool {
        let link = &self.stages.link;
        (link.host.is_some() && link.up && link.video == Some(true)) || self.stage_host_starting()
    }

    /// Picture `picture` cannot stay on its stage host: its cue breaks as for a failure there.
    pub(super) fn fail_and_unload(&mut self, picture: u64, reason: String) {
        self.picture_failed(picture, reason);
        self.picture(ToStage::Unload { picture });
    }
}

/// Whether two pictures open one file, unchanged between them, or neither opens any (Text cues).
fn same_file(a: Option<&Arc<PictureReady>>, b: Option<&Arc<PictureReady>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same_file(b),
        (None, None) => true,
        _ => false,
    }
}

/// Whether the stage host has a decoder running for `l`: opening it, or a movie playing (a
/// still once open, and a movie paused or not yet played, have none).
fn decoding(l: &Live) -> bool {
    !l.opened || (!l.still && matches!(l.motion, Some((Some(_), _))))
}

/// Whether `l` is up with a blend mode or effects that are seen.
fn shows_effects(l: &Live) -> bool {
    l.motion.is_some() && matches!(&l.load, ToStage::Load { look, .. } if look.is_seen())
}

/// `x` less a lateness of `late` frames (more for a negative one), never below 0.
fn less_late(x: SampleTime, late: i64) -> SampleTime {
    if late >= 0 {
        x.saturating_sub(late.unsigned_abs())
    } else {
        x.saturating_add(late.unsigned_abs())
    }
}

/// `x` plus a lateness of `late` frames (less for a negative one), never below 0.
fn plus_late(x: SampleTime, late: i64) -> SampleTime {
    if late >= 0 {
        x.saturating_add(late.unsigned_abs())
    } else {
        x.saturating_sub(late.unsigned_abs())
    }
}

/// A movie's `fades` once it plays `table` (frames at `rate`, its file at `speed`): its action ends with the
/// table, and its fade out falls to the end of the table's last entry in the file (the end
/// time, or where a moved end put it). Where its fades lie never depends on how often a slice
/// plays, so a loop or a slice played again replays them, as its sound does.
fn fades_for(fades: &PictureFades, table: &[Slice], speed: Speed, rate: u32) -> PictureFades {
    let end = total_frames(table).map(|t| seconds(t, rate).min(openlab_core::MAX_TIME));
    let to = table
        .last()
        .map(|s| speed.in_file(seconds(s.start.saturating_add(s.frames), rate)))
        .map(|t| t.min(openlab_core::MAX_TIME));
    PictureFades {
        end,
        file: fades.file.map(|f| FileFades {
            to: to.unwrap_or(f.to),
            ..f
        }),
        ..*fades
    }
}

fn seconds(samples: SampleTime, rate: u32) -> f64 {
    samples as f64 / f64::from(rate.max(1))
}

impl DocCx<'_> {
    /// What `cue` plays, if it is a Video cue whose file has been probed and plays.
    /// `run`: for a run of it, at the rate that one was set to live.
    fn plays(&self, cue: CueId, run: Option<RunId>) -> Result<Plays, Refused> {
        // A Text cue has no file to probe: the stage host draws its text. One that cannot be a
        // picture (its size is beyond any stage) is the cue's own problem and never gets here.
        if let Some(CueKind::Text {
            geometry, style, ..
        }) = self.cue(cue).map(|c| &c.kind)
            && let Some(stage) = self.shown_on(cue)
        {
            let text = TextPicture::of(style).ok_or(Refused::Failed("invalid size"))?;
            return Ok(Plays {
                path: String::new(),
                file: None,
                still: true,
                stage,
                geometry: *geometry,
                length: None,
                still_fades: PictureFades::NONE,
                movie: None,
                text: Some(Box::new(text)),
            });
        }
        let Some(CueKind::Video {
            media: Some(media), ..
        }) = (self.cue(cue).map(|c| &c.kind)).filter(|_| self.shown_on(cue).is_some())
        else {
            return Err(Refused::Failed("the cue has no file or stage"));
        };
        let key = media.as_str();
        let Some(ready) = self.doc.media.picture(key) else {
            // Not probed yet, or being probed again after it failed (the file came back, or
            // was changed): the answer decides.
            return Err(match self.doc.media.picture_state(key) {
                None | Some(Probe::Pending) => Refused::Pending,
                Some(_) if self.doc.media.probing(key) => Refused::Pending,
                Some(_) => Refused::Failed("its file cannot be played"),
            });
        };
        self.plays_file(cue, run, ready)
    }

    /// What `cue`, a Video cue on a stage, plays of the file `ready`; `run` as for [`Self::plays`].
    fn plays_file(
        &self,
        cue: CueId,
        run: Option<RunId>,
        ready: &Arc<PictureReady>,
    ) -> Result<Plays, Refused> {
        let (
            Some(CueKind::Video {
                duration,
                geometry,
                timing,
                sound,
                ..
            }),
            Some(stage),
        ) = (self.cue(cue).map(|c| &c.kind), self.shown_on(cue))
        else {
            return Err(Refused::Failed("the cue has no file or stage"));
        };
        let path = ready
            .path
            .to_str()
            .ok_or(Refused::Failed("its file's path is not valid Unicode"))?
            .to_owned();
        let file = Some(Arc::clone(ready));
        let live = run.and_then(|run| self.doc.model.engine().live_rate(cue, run));
        let movie_timing = VideoTiming {
            rate: live.unwrap_or(timing.rate),
            ..(**timing).clone()
        };
        Ok(match ready.report {
            ProbeReport::Video { duration: d, .. } => Plays {
                path,
                file,
                still: false,
                stage,
                geometry: *geometry,
                length: None,
                still_fades: PictureFades::NONE,
                movie: Some((
                    (ready.sound_track(sound.audio_track)).map_or_else(
                        || picture_info(d, self.eng.rate),
                        |(_, t)| t.ready.probed.info,
                    ),
                    movie_timing,
                )),
                text: None,
            },
            ProbeReport::Still { .. } => Plays {
                path,
                file,
                still: true,
                stage,
                geometry: *geometry,
                length: *duration,
                still_fades: PictureFades {
                    fade_in: timing.fade_in,
                    fade_out: timing.fade_out,
                    end: duration.map(|d| d.min(openlab_core::MAX_TIME)),
                    file: None,
                },
                movie: None,
                text: None,
            },
            ProbeReport::Missing | ProbeReport::Unsupported { .. } => {
                return Err(Refused::Failed("its file cannot be played"));
            }
        })
    }

    /// What picture `id` of `cue` plays on: of the file it was loaded from, which it holds open,
    /// whatever has become of that file at its path since. A Text cue's has none.
    fn run_plays(&self, id: u64, cue: CueId) -> Result<Plays, Refused> {
        let live = self.eng.pictures.live.get(&id);
        let run = live.map(|l| l.run);
        match live.map(|l| &l.file) {
            Some(Some(file)) => self.plays_file(cue, run, file),
            _ => self.plays(cue, run),
        }
    }

    /// The times a Video cue's movie plays by, as the cue has them now.
    fn movie_timing(&self, cue: CueId) -> Option<&openlab_core::VideoTiming> {
        match &self.cue(cue)?.kind {
            CueKind::Video { timing, .. } => Some(timing),
            _ => None,
        }
    }

    /// Whether the watch found another file at Video cue `cue`'s path and the probe of it is
    /// still to answer. Until then what is open, picture and sound, is of the file before, and
    /// what would be opened is of the new one: only a cue with both open plays.
    pub(super) fn file_changing(&self, cue: CueId) -> bool {
        matches!(self.cue(cue).map(|c| &c.kind),
            Some(CueKind::Video { media: Some(m), .. })
                if self.doc.media.picture_changing(m.as_str()))
    }

    /// This doc's cues with a run waiting for its file's probe.
    pub(super) fn held_picture_cues(&self) -> Vec<CueId> {
        (self.eng.pictures.held.iter())
            .filter(|h| h.doc == self.doc.id)
            .map(|h| h.cue)
            .collect()
    }

    /// The file run `run`'s picture was loaded from (none for a Text cue, or no picture).
    pub(super) fn picture_file(&self, run: RunId) -> Option<&Arc<PictureReady>> {
        let id = self.eng.pictures.find(self.doc.id, run)?;
        self.eng.pictures.live.get(&id)?.file.as_ref()
    }

    /// What the sound of run `run` of `cue` goes on with: the track its cue chooses now, of the
    /// file the run's sound started with. `None` if it has not started.
    pub(super) fn picture_sound(&self, cue: CueId, run: RunId) -> Option<Arc<Source>> {
        let id = self.eng.pictures.find(self.doc.id, run)?;
        let live = self.eng.pictures.live.get(&id)?;
        let started = live.sound.as_ref()?;
        match self.cue(cue).map(|c| &c.kind) {
            Some(CueKind::Video { sound, .. }) => {
                started.of_track(live.file.as_ref()?, sound.audio_track)
            }
            _ => Some(Arc::clone(started)),
        }
    }

    /// Whether `cue`'s picture and, if it has one, its sound are both open ahead for a start
    /// `offset` into its action that loads `load` of `file`.
    fn stands_by(
        &mut self,
        cue: CueId,
        offset: SampleTime,
        load: &ToStage,
        file: Option<&Arc<PictureReady>>,
    ) -> bool {
        offset == 0
            && self.eng.picture_prime_open(self.doc.id, cue, load, file)
            && (self.sound_info(cue).is_none() || self.sound_prime_open(cue))
    }

    /// Whether `action` is a voice action of a Video cue's run (carried out here, not by the
    /// mixer's voices).
    pub(super) fn is_picture_action(&self, action: &Action) -> bool {
        let cue = match action {
            Action::LoadVoice { cue, .. }
            | Action::UnloadVoice { cue, .. }
            | Action::StartVoice { cue, .. }
            | Action::SeekVoice { cue, .. }
            | Action::StopVoice { cue, .. }
            | Action::SetSpeed { cue, .. }
            | Action::PreviewStart { cue, .. }
            | Action::PreviewStop { cue, .. }
            | Action::PauseVoice { cue, .. }
            | Action::ResumeVoice { cue, .. }
            | Action::Ramp { cue, .. }
            | Action::Picture { cue, .. }
            | Action::SetEffects { cue, .. }
            | Action::SwitchEffect { cue, .. }
            | Action::DuckVoice { cue, .. }
            | Action::CrossVoice { cue, .. }
            | Action::DevampVoice { cue, .. } => *cue,
            _ => return false,
        };
        // A run whose picture is up (or waits) stays one even if its cue was edited into
        // another kind.
        self.picture_of_cue(cue).is_some()
            || self
                .eng
                .pictures
                .held
                .iter()
                .any(|h| h.doc == self.doc.id && h.cue == cue)
            || matches!(
                self.cue(cue).map(|c| &c.kind),
                Some(CueKind::Video { .. } | CueKind::Text { .. })
            )
    }

    /// Whether `cue` is a Video cue on the video clock (QLab 5 manual p. 211).
    fn on_video_clock(&self, cue: CueId) -> bool {
        matches!(
            self.cue(cue).map(|c| &c.kind),
            Some(CueKind::Video { sound, .. }) if sound.clock == VideoClock::Video
        )
    }

    /// Whether pictures go to displays, whose clocks may pace them: a window's never do.
    fn has_display(&self) -> bool {
        matches!(self.eng.place(), Place::Show | Place::Outputs)
    }

    /// `cue` in the workspace, found through the media catalog's cue index (not a walk of
    /// every cue: this runs for every voice action).
    pub(super) fn cue(&self, cue: CueId) -> Option<&openlab_core::Cue> {
        let ws = self.doc.model.ws();
        let index = self.doc.media.index();
        if index.contains(cue) {
            index.locate(ws, cue)
        } else {
            None
        }
    }

    /// After an edit: each of this doc's pictures whose cue's geometry, blend mode or effects
    /// changed is sent them as they are now, so the stage follows at once without restarting the
    /// picture (VID-04, VID-10), loaded, playing or a preview alike. Its `load` is kept up to
    /// date too, so a stage host that starts again draws it so. This is the one comparison: the
    /// cue engine's word of an edited effect (`picture_action`) only says what its Fades hold.
    /// Costs one index lookup per picture up, whatever the show's size.
    pub(super) fn follow_picture_geometry(&mut self) {
        let doc = self.doc.id;
        let changed: Vec<(u64, VideoGeometry, PictureLook)> = self
            .eng
            .pictures
            .live
            .iter()
            .filter(|(_, l)| l.doc == doc)
            .filter_map(|(id, l)| {
                let ToStage::Load {
                    geometry: sent,
                    look: was,
                    ..
                } = &l.load
                else {
                    return None;
                };
                let (CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. }) =
                    &self.cue(l.cue)?.kind
                else {
                    return None;
                };
                let look = self.drawn_look(l.cue);
                (geometry != sent || look != *was).then_some((*id, *geometry, look))
            })
            .collect();
        for (picture, geometry, mut look) in changed {
            let clock = self.eng.pictures.clock_told;
            let Some(cue) = self.eng.pictures.live.get(&picture).map(|l| l.cue) else {
                continue;
            };
            let ramps = self.side_fade_ramps(cue, clock);
            let Some(live) = self.eng.pictures.live.get_mut(&picture) else {
                continue;
            };
            let mut again = Vec::new();
            if let ToStage::Load {
                geometry: sent,
                look: was,
                ..
            } = &mut live.load
            {
                *sent = geometry;
                let was = std::mem::replace(was, look.clone());
                // Another list of effects: the stage host drops the ramps of the one before, so
                // it is sent again, at once, those that go on (the cue engine's own word of the
                // new list is dated ahead). The look has them where they are, or a frame drawn
                // between the two lines would show the cue's own values.
                if !was.same_effects(&look) {
                    let held: Vec<LevelParam> = ramps.iter().map(|l| l.param).collect();
                    live.ramps.retain(|param, _| {
                        param.picture().is_some()
                            || held.contains(param) && effects::same_value(&was, &look, *param)
                    });
                    for (&param, ramp) in &live.ramps {
                        if effects::set_value(&mut look, param, ramp.value(clock)) {
                            again.extend(effects::ramp_message(picture, param, ramp.clone()));
                        }
                    }
                }
            }
            if !live.held_back {
                self.eng.picture(ToStage::Geometry {
                    picture,
                    geometry,
                    look,
                });
                for message in again {
                    self.eng.picture(message);
                }
            }
        }
    }

    /// Whether a picture of `cue` is up.
    pub(super) fn has_picture(&self, cue: CueId) -> bool {
        self.picture_of_cue(cue).is_some()
    }

    fn picture_of_cue(&self, cue: CueId) -> Option<u64> {
        let doc = self.doc.id;
        self.eng
            .pictures
            .live
            .iter()
            .find(|(_, l)| l.doc == doc && l.cue == cue)
            .map(|(id, _)| *id)
    }

    /// Carries out a Video cue run's voice action on the stage host.
    pub(super) fn picture_action(&mut self, action: &Action, fx: &mut Effects) {
        let rate = self.eng.rate.get();
        let doc = self.doc.id;
        // Kept for its sound though that has no voice yet.
        let (now, floor) = (self.now(), self.stop_floor());
        self.doc.voices.follow_cross(action, now, floor);
        match *action {
            // A Video cue's preview plays through the stage as its run does, from its start;
            // its run id is the preview's own, so it is no show run and ends on its own length
            // (the cue engine's timed preview).
            Action::PreviewStart { cue, run, at } => {
                let start = Action::StartVoice {
                    cue,
                    run,
                    at,
                    offset: 0,
                };
                self.picture_action(&start, fx)
            }
            Action::PreviewStop { cue, run, at, fade } => {
                let stop = Action::StopVoice {
                    cue,
                    run,
                    at,
                    fade,
                    ring: false,
                };
                self.picture_action(&stop, fx)
            }
            Action::LoadVoice { cue, run, offset } => match self.load_picture(cue, run, offset) {
                Ok(()) => self.load_sound(cue, run, offset, fx),
                Err(Refused::Pending) => self.eng.pictures.held.push(Held {
                    doc,
                    cue,
                    run,
                    offset,
                    start: None,
                    place: None,
                    since: None,
                    paused: false,
                    group: None,
                }),
                Err(Refused::Failed(why)) => self.picture_refused(cue, run, why, false, fx),
            },
            Action::StartVoice {
                cue,
                run,
                at,
                offset,
            } => {
                let group = self.eng.pictures.sequence.batch();
                let place = self.eng.pictures.place(at);
                let start = Start { at, offset, place };
                if let Some(h) = self.eng.pictures.held_mut(doc, run) {
                    h.start = Some(start);
                    h.group = group;
                    return self.hold_start(cue, run, fx);
                }
                // A picture loaded on a file that has changed since (relinked, replaced, or
                // probed again) is let go and loaded afresh, waiting for the probe if need be.
                let loaded = self.eng.pictures.find(doc, run);
                if let Some(id) = loaded
                    && !self.still_plays(id, cue)
                {
                    self.eng.drop_live(id);
                    self.eng.picture(ToStage::Unload { picture: id });
                    self.sound_action(&Action::UnloadVoice { cue, run }, fx);
                }
                let loaded = self.eng.pictures.find(doc, run).is_some();
                if !loaded {
                    match self.load_picture(cue, run, offset) {
                        Ok(()) => {}
                        Err(Refused::Pending) => {
                            self.eng.pictures.held.push(Held {
                                doc,
                                cue,
                                run,
                                offset,
                                start: Some(start),
                                place: None,
                                since: None,
                                paused: false,
                                group,
                            });
                            return self.hold_start(cue, run, fx);
                        }
                        Err(Refused::Failed(why)) => {
                            return self.picture_refused(cue, run, why, true, fx);
                        }
                    }
                }
                // A cue loaded beforehand loaded its sound with its picture.
                self.start_or_wait(cue, run, start, offset, !loaded, fx);
            }
            Action::ResumeVoice {
                cue,
                run,
                paused,
                at,
                offset,
            } => {
                // A start paused before it showed anything keeps its place.
                let place = self.eng.pictures.place(at);
                if let Some(h) = self.eng.pictures.held_mut(doc, paused) {
                    h.run = run;
                    h.paused = false;
                    let place = h.place.take().unwrap_or(place);
                    h.start = Some(Start { at, offset, place });
                    return;
                }
                let Some(id) = self.eng.pictures.find(doc, paused) else {
                    return;
                };
                let now = self.now();
                let mut waits = false;
                if let Some(l) = self.eng.pictures.live.get_mut(&id) {
                    l.run = run;
                    // Paused before its picture opened: it waits again, from where its action
                    // is now, its sound loaded under the new run.
                    if let Some(w) = l.wait.as_mut() {
                        (w.at, w.offset) = (at, offset);
                        (w.since, w.paused) = (now, false);
                        waits = true;
                    }
                }
                if waits {
                    self.sound_action(&Action::UnloadVoice { cue, run: paused }, fx);
                    let from = self.picture_wait(id).map_or(offset, |w| w.from);
                    self.load_sound(cue, run, from, fx);
                    self.start_if_open(id, fx);
                    return;
                }
                // As its sound: not before its pause, which may still be ahead, nor in the past, as
                // what was worked out late is. It is that much later then.
                let mut on = match self.stop_floor() {
                    None => at.max(now),
                    Some(_) => at,
                };
                if let Some(l) = self.eng.pictures.live.get_mut(&id) {
                    if let Some(ToStage::Pause { at: held, .. }) = l.now {
                        on = on.max(held);
                    }
                    l.add_late(signed(on, at));
                }
                let into = offset.saturating_add(on - at);
                // Without sound there is no stream to read: at the fade's rate to the sample.
                if !self.run_has_sound(cue, run) {
                    self.take_up_glide(run, on, 0.001, fx);
                }
                self.play_picture(cue, run, on, into, 0, false, fx);
                // Its sound resumes on the same sample (a picture that could not play on has
                // failed or waits, and its cue's end takes the sound).
                if self.eng.pictures.find(doc, run).is_some() {
                    self.sound_action(action, fx);
                }
            }
            Action::PauseVoice {
                run, at, offset, ..
            } => {
                // An edit waiting for its sound is followed from where the pause holds both, a
                // glide planned from there for the resume.
                let glide = self.hand_back_run(run, true, fx);
                if let Some(h) = self.eng.pictures.held_mut(doc, run) {
                    h.paused = true;
                    h.offset = offset;
                    h.place = h.start.take().map(|s| s.place).or(h.place);
                    return;
                }
                if let Some(id) = self.eng.pictures.find(doc, run) {
                    // A start still waiting for its open has shown and sounded nothing: it
                    // waits on, paused.
                    if let Some(w) =
                        (self.eng.pictures.live.get_mut(&id)).and_then(|l| l.wait.as_mut())
                    {
                        w.paused = true;
                        return;
                    }
                    // Its sound first: that may be held on another sample than `at` (a start
                    // still ahead, its own or that of a cue paused with it), and the picture
                    // stands where it does. The difference is lateness, as a sound's is.
                    self.sound_action(action, fx);
                    let held = self.doc.voices.held_on(run);
                    let Some(l) = self.eng.pictures.live.get_mut(&id) else {
                        return;
                    };
                    let on = held.unwrap_or_else(|| {
                        let began = l.motion.and_then(|(from, _)| from).unwrap_or(0);
                        at.max(began).max(self.doc.voices.hold())
                    });
                    l.add_late(signed(at, on));
                    // A movie holds where its plan is then; a still has no position.
                    let late = l.late();
                    // The picture's own time: the action's less its lateness.
                    let own = seconds(less_late(offset, late), rate);
                    let at_file = l.plan.as_ref().map_or(own, |p| p.position(own));
                    let message = ToStage::Pause {
                        picture: id,
                        at: on,
                        offset: at_file.min(openlab_core::MAX_TIME),
                        action: own.min(openlab_core::MAX_TIME),
                    };
                    l.now = Some(message.clone());
                    // Held at the frame it pauses on.
                    l.motion = Some((None, own));
                    self.eng.picture(message);
                    self.doc.voices.hold_cross(run, on);
                    if let Some(ask) = glide {
                        self.glide_picture(run, ask, false, fx);
                    }
                }
            }
            Action::SeekVoice {
                cue,
                run,
                from,
                at,
                position,
                // Its time is its action's, a pass of a loop turned into that (`scrub_point`).
                of: _,
            } => {
                // An edit waiting for its sound is followed from the point after the seek, a glide
                // from there.
                let glide = self.hand_back_run(from, true, fx);
                self.seek_picture(cue, run, from, at, position, fx);
                if let Some(ask) = glide {
                    self.glide_picture(run, ask, false, fx);
                }
            }
            Action::StopVoice {
                cue, run, at, fade, ..
            } => {
                self.hand_back_run(run, false, fx);
                let frames = fade.map_or(0, |f| f.frames);
                self.sound_action(action, fx);
                self.eng.pictures.take_held(doc, run);
                // The stop (its fade, if any) is over on this sample, as a mixer voice's is; an
                // action that ends sooner (its range's end, or a pending devamp's stop) ends
                // picture, sound and cue there.
                let mut end = at.saturating_add(frames);
                if let Some(id) = self.eng.pictures.find(doc, run) {
                    end = self.stop_picture(id, at, frames);
                }
                let ended = Input::ActionEnded { cue, run, at: end };
                fx.pictured.push((Some(end), ended));
            }
            Action::UnloadVoice { run, .. } => {
                self.hand_back_run(run, false, fx);
                self.sound_action(action, fx);
                self.eng.pictures.take_held(doc, run);
                if let Some(id) = self.eng.pictures.find(doc, run) {
                    self.eng.drop_live(id);
                    self.eng.picture(ToStage::Unload { picture: id });
                }
            }
            Action::DevampVoice { cue, run, at, stop } => {
                // The voice that sounds leaves its loop with the picture; an edit waiting for
                // that sound is followed after the devamp, from the devamped plan, a glide
                // planned again from it.
                let glide = self.hand_back_run(run, true, fx);
                // A start waiting for its open is devamped once it plays.
                let waiting = (self.eng.pictures.find(doc, run))
                    .and_then(|id| self.eng.pictures.live.get_mut(&id))
                    .and_then(|l| l.wait.as_mut());
                if let Some(w) = waiting {
                    w.devamp = Some(stop);
                    return;
                }
                self.devamp_picture(cue, run, at, stop, fx);
                // Its sound leaves the loop with it: only a devamp the picture carried out.
                let carried = (self.eng.pictures.find(doc, run))
                    .and_then(|id| self.eng.pictures.live.get(&id))
                    .and_then(|l| l.plan.as_ref())
                    .is_some_and(|p| matches!(p.devamp, Some((s, _)) if s == stop));
                if carried {
                    self.sound_action(action, fx);
                }
                if let Some(ask) = glide {
                    self.glide_picture(run, ask, false, fx);
                }
            }
            // By the medium of its kind, never its id: a sound's effect may have the same one.
            Action::Ramp {
                run,
                at,
                param,
                gain,
                frames,
                ref curve,
                ..
            } if effects::is_drawn(param) => self.ramp_picture(
                run,
                param,
                (at, frames),
                (None, f64::from(gain)),
                curve.clone(),
                (None, None),
            ),
            Action::Picture {
                run,
                at,
                param,
                from,
                to,
                frames,
                ref curve,
                turn,
                ref path,
                ..
            } => self.ramp_picture(
                run,
                LevelParam::Picture(param),
                (at, frames),
                (Some(f64::from(from)), f64::from(to)),
                curve.clone(),
                (turn, path.clone()),
            ),
            // A Fade cue's rate fade moves picture and sound together.
            Action::Ramp {
                run,
                at,
                param: LevelParam::Rate,
                gain,
                frames,
                ref curve,
                ..
            } => {
                // It takes over from an edit still waiting, but for the pitch.
                let keep = (self.eng.pictures.find(doc, run))
                    .and_then(|id| self.eng.pictures.live.get_mut(&id))
                    .and_then(|l| {
                        let waits = l.hand_over.as_ref().and_then(|h| h.ask.as_ref());
                        let keep = waits.and_then(|a| a.keep);
                        l.speed_edit.take().map(|e| e.keep).or(keep)
                    });
                let ask = RateAsk {
                    at,
                    to: f64::from(gain),
                    frames,
                    curve: curve.clone(),
                    keep,
                };
                self.glide_picture(run, ask, true, fx);
            }
            Action::SetSpeed {
                run,
                at,
                rate,
                keep_pitch,
                ..
            } => {
                let edit = SpeedEdit {
                    rate,
                    keep: keep_pitch,
                    after: at,
                };
                self.edit_picture_speed(run, edit, fx);
            }
            // The picture has the list, its ticks and its values from the edit itself, which also
            // ended the ramps of the list before (`follow_picture_geometry`); the ramps that
            // follow this take over those that go on.
            Action::SetEffects {
                list: Medium::Picture,
                ..
            } => {}
            Action::SwitchEffect { kind, .. } if kind.medium() == Medium::Picture => {}
            // Levels, ducks and the sound's effects act on its sound.
            _ => self.sound_action(action, fx),
        }
    }

    /// Where in its action (seconds) a Video cue's plan first stands at `file` seconds into its
    /// movie, for a seek: `None` for a cue that is not a probed movie (a still has no timeline;
    /// a file not probed has no plan) or a point that is not a time.
    pub(super) fn video_seek_point(&self, cue: CueId, file: f64) -> Option<f64> {
        if !file.is_finite() {
            return None;
        }
        let up = (self.side_run_of(cue)).and_then(|run| self.eng.pictures.find(self.doc.id, run));
        let plays = match up {
            Some(id) => self.run_plays(id, cue),
            None => self.plays(cue, None),
        };
        let (info, timing) = plays.ok()?.movie?;
        let (top, _) = movie_table(&info, &timing, self.eng.rate).ok()?;
        Some(action_at(
            &passes(&top, speed_of(&timing), self.eng.rate.get()),
            file.max(0.0),
        ))
    }

    /// Where in the action of the playing Video cue `cue` the pass it is in at `own` seconds began.
    pub(super) fn pass_start(&self, cue: CueId, own: f64) -> Option<f64> {
        let run = self.side_run_of(cue)?;
        let live = (self.eng.pictures.live).get(&self.eng.pictures.find(self.doc.id, run)?)?;
        let (plan, rate) = (live.plan.as_ref()?, self.eng.rate.get());
        let at = plan.plan_of(frames_of(own, rate), rate);
        let into = plan_point(&plan.passes, seconds(at, rate))?.into;
        let began = at.saturating_sub(frames_of(into, rate));
        Some(seconds(plan.own_of(began, rate), rate))
    }

    /// A Video cue's run moved to `position` samples into its action (`Action::SeekVoice`) and
    /// goes on as `run`. A picture waiting for its probe takes the point; a paused one is held
    /// on the frame there; a playing one plays on from it on sample `at`, its plan as it was.
    /// From the point on the cue engine counts the action as the picture's own time, so a late
    /// start before the seek is behind it. Its sound goes on from the same point of the same
    /// plan, as a voice of its own if the old one has ended (hold at end); a point past the
    /// plan's end leaves it nothing to play.
    fn seek_picture(
        &mut self,
        cue: CueId,
        run: RunId,
        from: RunId,
        at: SampleTime,
        position: SampleTime,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        let rate = self.eng.rate.get();
        if let Some(h) = self.eng.pictures.held_mut(doc, from) {
            h.run = run;
            h.offset = position;
            if let Some(s) = h.start.as_mut() {
                (s.at, s.offset) = (at, position);
            }
            return;
        }
        let Some(id) = self.eng.pictures.find(doc, from) else {
            return;
        };
        if let Some(w) = self.picture_wait(id) {
            return self.seek_waiting_picture(id, cue, (run, from), at, position, w, fx);
        }
        let Some(live) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        live.run = run;
        let paused = matches!(live.motion, Some((None, _)));
        if let Some(p) = live.plan.as_mut() {
            p.late = 0;
            p.followed = 0;
        }
        if let Some(p) = live.paced.as_mut() {
            p.pictured = 0;
        }
        live.still_late = 0;
        let own = seconds(position, rate);
        if paused {
            let file = live.plan.as_ref().map_or(own, |p| p.position(own));
            let message = ToStage::Pause {
                picture: id,
                at,
                offset: file.min(openlab_core::MAX_TIME),
                action: own.min(openlab_core::MAX_TIME),
            };
            live.now = Some(message.clone());
            live.motion = Some((None, own));
            self.eng.picture(message);
        } else {
            self.play_picture(cue, run, at, position, 0, false, fx);
        }
        // What the picture plays from the point (a paused one, from its resume): nothing if it
        // could not play on (it failed, or waits for its file again and starts its sound then).
        let rest = (self.eng.pictures.find(doc, run))
            .and_then(|id| self.eng.pictures.live.get(&id))
            .and_then(|l| l.plan.as_ref())
            .and_then(|p| {
                let (table, into) = if paused {
                    (p.settled(position), position)
                } else {
                    (p.table.as_slice(), p.into)
                };
                let point = p.plan_of(into, rate);
                let line = (p.warp.as_ref()).map(|w| Arc::new(w.line_from(seconds(into, rate))));
                Some((rest_of_table(table, &[], false, point)?, p.speed, line))
            });
        let (rest, speed, line) = rest.unwrap_or((Vec::new(), Speed::ONE, None));
        let to = SeekTo::Plan {
            table: rest,
            rate,
            offset: position,
            paused,
            planned: None,
            speed,
            line,
            hand_over: None,
        };
        self.sound_seek(cue, (run, from), at, to, fx);
    }

    /// A start waits for its file's probe: said once, and the hold limit starts.
    fn hold_start(&mut self, cue: CueId, run: RunId, fx: &mut Effects) {
        let now = self.now();
        let Some(h) = self.eng.pictures.held_mut(self.doc.id, run) else {
            return;
        };
        if h.since.is_some() {
            return;
        }
        h.since = Some(now);
        fx.notices.push((
            "probe_wait",
            "a cue waits for its video file to be read; it starts once it is".to_owned(),
            Some(cue),
        ));
    }

    /// Starts the run's picture and its sound as `start` says, from `from` into its action: at
    /// once if the stage host has its file open (or nothing would open it), else once it has
    /// (`start_waiting_pictures`), its sound loaded meanwhile when `load_sound` (a cue loaded
    /// beforehand loaded it with its picture).
    fn start_or_wait(
        &mut self,
        cue: CueId,
        run: RunId,
        start: Start,
        from: SampleTime,
        load_sound: bool,
        fx: &mut Effects,
    ) {
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let since = self.now();
        // Started with others (one GO's sequence): they start together once every picture
        // among them is open, which the batch's end decides (`end_sequence`).
        let group = self.eng.pictures.sequence.batch();
        if let Some(l) = self.eng.pictures.live.get_mut(&id) {
            l.wait = Some(Wait {
                at: start.at,
                offset: start.offset,
                place: start.place,
                from,
                since,
                paused: false,
                devamp: None,
                glide: None,
                group,
            });
        }
        let started = group.is_none() && self.start_if_open(id, fx);
        if !started && load_sound {
            self.load_sound(cue, run, from, fx);
        }
    }

    /// Plays the run's picture and sound from `wait.from` into its action on sample `on` (not
    /// before `wait.at`): the action was `wait.offset` into its time on `wait.at`, so what it has
    /// run past `from` by then is late, counted into its length. A devamp and a rate Fade asked
    /// while it waited follow.
    fn play_from(&mut self, cue: CueId, run: RunId, wait: Wait, on: SampleTime, fx: &mut Effects) {
        let Wait {
            at,
            offset,
            from,
            devamp,
            glide,
            place,
            ..
        } = wait;
        if let Some(l) = (self.eng.pictures.find(self.doc.id, run))
            .and_then(|id| self.eng.pictures.live.get_mut(&id))
        {
            l.place = Some(place);
        }
        let on = on.max(at);
        let late = offset.saturating_add(on - at).saturating_sub(from);
        self.play_picture(cue, run, on, from, late, true, fx);
        self.take_live_rate(cue, run, fx);
        if late > 0 {
            fx.notices.push((
                "cold_start",
                "a cue started late: its video file had to be read first".to_owned(),
                Some(cue),
            ));
        }
        if let Some(stop) = devamp
            && self.eng.pictures.find(self.doc.id, run).is_some()
        {
            let devamp = Action::DevampVoice {
                cue,
                run,
                at: on,
                stop,
            };
            self.picture_action(&devamp, fx);
        }
        if let Some(ask) = glide
            && self.eng.pictures.find(self.doc.id, run).is_some()
        {
            self.glide_picture(run, ask, true, fx);
        }
    }

    /// A run just started takes up the rate it was set to live, if its sound had no stream at that
    /// rate to start on.
    fn take_live_rate(&mut self, cue: CueId, run: RunId, fx: &mut Effects) {
        let own = self.cue(cue).and_then(|c| c.kind.playback());
        let live = self.doc.model.engine().live_rate(cue, run);
        let (Some(rate), Some(own)) = (live, own) else {
            return;
        };
        let edit = SpeedEdit {
            rate: Some(rate),
            keep: own.keep_pitch,
            after: self.now(),
        };
        self.edit_picture_speed(run, edit, fx);
    }

    /// Loads the sound of a run loaded, or waiting for its picture's open, so its stream fills
    /// meanwhile: on its primed stream from the top, if it has one (it may be of the file its
    /// picture was opened ahead from, which another has replaced since).
    fn load_sound(&mut self, cue: CueId, run: RunId, from: SampleTime, fx: &mut Effects) {
        if from == 0 && self.load_primed_sound(cue, run, fx) {
            return;
        }
        self.sound_action(
            &Action::LoadVoice {
                cue,
                run,
                offset: from,
            },
            fx,
        );
    }

    fn picture_wait(&self, id: u64) -> Option<Wait> {
        self.eng.pictures.live.get(&id).and_then(|l| l.wait.clone())
    }

    /// A seek of a start still waiting for its picture's open: the picture is loaded again at
    /// the point and the run waits for that open from there (or stays paused), its sound
    /// loaded there; what it waited before is behind it.
    #[allow(clippy::too_many_arguments)]
    fn seek_waiting_picture(
        &mut self,
        id: u64,
        cue: CueId,
        (run, from): (RunId, RunId),
        at: SampleTime,
        position: SampleTime,
        wait: Wait,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        let start = Start {
            at,
            offset: position,
            place: wait.place,
        };
        self.eng.drop_live(id);
        self.eng.picture(ToStage::Unload { picture: id });
        self.sound_action(&Action::UnloadVoice { cue, run: from }, fx);
        match self.load_picture(cue, run, position) {
            Ok(()) => {}
            Err(Refused::Pending) => {
                self.eng.pictures.held.push(Held {
                    doc,
                    cue,
                    run,
                    offset: position,
                    start: (!wait.paused).then_some(start),
                    place: Some(wait.place),
                    since: None,
                    paused: wait.paused,
                    group: None,
                });
                if !wait.paused {
                    self.hold_start(cue, run, fx);
                }
                return;
            }
            Err(Refused::Failed(why)) => return self.picture_refused(cue, run, why, true, fx),
        }
        if wait.paused {
            let since = self.now();
            if let Some(l) = (self.eng.pictures.find(doc, run))
                .and_then(|id| self.eng.pictures.live.get_mut(&id))
            {
                l.wait = Some(Wait {
                    at,
                    offset: position,
                    from: position,
                    since,
                    ..wait
                });
            }
            return;
        }
        self.start_or_wait(cue, run, start, position, true, fx);
        // What was asked while it waited goes with it: kept while it waits on, else done now.
        let waiting = (self.eng.pictures.find(doc, run))
            .and_then(|id| self.eng.pictures.live.get_mut(&id))
            .and_then(|l| l.wait.as_mut());
        if let Some(w) = waiting {
            (w.devamp, w.glide) = (wait.devamp, wait.glide);
            return;
        }
        if let Some(stop) = wait.devamp {
            self.picture_action(&Action::DevampVoice { cue, run, at, stop }, fx);
        }
        if let Some(ask) = wait.glide {
            self.glide_picture(run, ask, true, fx);
        }
    }

    /// Each tick: a start waiting for its picture's open plays once the stage host has the file
    /// open, or at once when the stage host is down or the picture is held back after crashes
    /// (it plays unseen, as those do); one still waiting `OPEN_WAIT_LIMIT_S` after it began
    /// breaks its cue (the stage host never answered), as a start that failed: nothing was seen
    /// or heard.
    pub(super) fn start_waiting_pictures(&mut self, now: SampleTime, fx: &mut Effects) {
        self.start_lone_sounds(fx);
        let doc = self.doc.id;
        let limit = seconds_to_samples(OPEN_WAIT_LIMIT_S, self.eng.rate);
        let mut waiting: Vec<(u64, Wait)> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc)
            .filter_map(|(id, l)| Some((*id, l.wait.clone().filter(|w| !w.paused)?)))
            .collect();
        waiting.sort_by_key(|(_, w)| (w.at, w.place));
        for (id, Wait { since, .. }) in waiting {
            // Gone, or started with its sequence by another's open since the list was made.
            if self.picture_wait(id).is_none_or(|w| w.paused) {
                continue;
            }
            if self.start_if_open(id, fx) || now < since.saturating_add(limit) {
                continue;
            }
            let Some(l) = self.eng.drop_live(id) else {
                continue;
            };
            let (cue, run) = (l.cue, l.run);
            self.eng.picture(ToStage::Unload { picture: id });
            let why = format!("its file took longer than {OPEN_WAIT_LIMIT_S} s to open");
            self.log(
                LogLevel::Warn,
                format!("a Video cue's picture failed: {why}"),
            );
            fx.notices.push((
                "video_decode_failed",
                format!("the Video cue's picture failed: {why}"),
                Some(cue),
            ));
            fx.feedback.push(Input::StartFailed {
                cue,
                run,
                reason: BrokenReason::DecodeFailed,
            });
        }
    }

    /// Picture `id`'s start, if it waits (not paused) and its file is open, or nothing would
    /// open it (the stage host down, the picture held back after crashes: it plays unseen, as
    /// those do), plays now. `false` while it still waits.
    fn start_if_open(&mut self, id: u64, fx: &mut Effects) -> bool {
        let opens = self.eng.opens_pictures();
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return false;
        };
        let go = l.opened || l.held_back || !opens;
        let Some(group) = l.wait.as_ref().filter(|w| !w.paused).map(|w| w.group) else {
            return false;
        };
        if let Some(group) = group {
            return self.start_sequence_if_open(group, fx);
        }
        if !go {
            return false;
        }
        if self.mixed(id) && self.open_again(id, fx) {
            return false;
        }
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return false;
        };
        let Some(w) = l.wait.take() else {
            return false;
        };
        let (cue, run) = (l.cue, l.run);
        let on = w.at.max(self.now());
        self.play_from(cue, run, w, on, fx);
        self.hold_to_one_file(id, fx);
        true
    }

    /// The probe of `key` answered: the runs of this doc that waited for it load, and start if
    /// they were started (late, from their head, as a held audio start does); a file that
    /// cannot play breaks them.
    pub(super) fn release_pictures(&mut self, key: &str, now: SampleTime, fx: &mut Effects) {
        let doc = self.doc.id;
        let mut waiting: Vec<&Held> = (self.eng.pictures.held.iter())
            .filter(|h| h.doc == doc)
            .filter(|h| {
                matches!(
                    self.cue(h.cue).map(|c| &c.kind),
                    Some(CueKind::Video { media: Some(m), .. }) if m.as_str() == key
                )
            })
            .collect();
        waiting.sort_by_key(|h| h.order());
        let waiting: Vec<RunId> = waiting.into_iter().map(|h| h.run).collect();
        for run in waiting {
            let Some(h) = self.eng.pictures.take_held(doc, run) else {
                continue;
            };
            match self.load_picture(h.cue, h.run, h.offset) {
                Ok(()) => self.go_on_held(h, now, fx),
                Err(Refused::Pending) => self.eng.pictures.held.push(h),
                Err(Refused::Failed(why)) => {
                    self.picture_refused(h.cue, h.run, why, h.start.is_some(), fx);
                }
            }
        }
    }

    /// The run `h`, its picture loaded now, goes on as it was asked to while it waited: its start
    /// waits in its sequence, which the tick starts with the others that can go
    /// (`start_waiting_pictures`), in their order whichever file's answer came first.
    fn go_on_held(&mut self, h: Held, now: SampleTime, fx: &mut Effects) {
        if let (Some(start), false) = (h.start, h.paused) {
            // From its head, as a held audio start: what it waited is late.
            let was = self.eng.pictures.sequence.set_batch(h.group);
            self.start_or_wait(h.cue, h.run, start, start.offset, true, fx);
            self.eng.pictures.sequence.set_batch(was);
        } else if h.paused && h.since.is_some() {
            // A start paused before its file was known waits, paused, for its open: the
            // resume plays it from where its action stood once the file is open.
            let place = (h.place).unwrap_or_else(|| self.eng.pictures.place(now));
            let live = (self.eng.pictures.find(self.doc.id, h.run))
                .and_then(|id| self.eng.pictures.live.get_mut(&id));
            if let Some(l) = live {
                l.wait = Some(Wait {
                    at: now,
                    place,
                    offset: h.offset,
                    from: h.offset,
                    since: now,
                    paused: true,
                    devamp: None,
                    glide: None,
                    group: None,
                });
            }
        }
    }

    /// Starts that have waited for their file's probe since before `now - limit`: one whose file
    /// played at its last answer plays now, picture and sound opened together from what is
    /// there; any other fails: the cue goes broken instead of showing as running with nothing
    /// on stage.
    pub(super) fn expire_held_pictures(
        &mut self,
        now: SampleTime,
        limit: SampleTime,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        let mut expired: Vec<&Held> = (self.eng.pictures.held.iter())
            .filter(|h| h.doc == doc)
            .filter(|h| h.since.is_some_and(|t| now >= t.saturating_add(limit)))
            .collect();
        expired.sort_by_key(|h| h.order());
        let expired: Vec<RunId> = expired.into_iter().map(|h| h.run).collect();
        for run in expired {
            let Some(h) = self.eng.pictures.take_held(doc, run) else {
                continue;
            };
            // Whatever is open of the file before goes: only what is there now is opened.
            self.eng.let_go_primes_of(doc, h.cue);
            self.doc.voices.drop_prime(h.cue);
            if self.load_picture_now(h.cue, h.run, h.offset).is_ok() {
                self.log(
                    LogLevel::Warn,
                    "a video file that has changed is still being read: its cue plays it as it \
                     was last read"
                        .to_owned(),
                );
                self.go_on_held(h, now, fx);
                continue;
            }
            fx.feedback.push(Input::StartFailed {
                cue: h.cue,
                run: h.run,
                reason: BrokenReason::DecodeFailed,
            });
            fx.notices.push((
                "probe_timeout",
                "a cue's video file could not be read in time; the cue did not play".to_owned(),
                Some(h.cue),
            ));
        }
    }

    /// What `cue`'s picture loads `offset` into its action (picture id 0), and what it plays (its
    /// path and text gone into the load); `run` as for [`Self::plays`].
    fn picture_load(
        &self,
        cue: CueId,
        run: Option<RunId>,
        offset: SampleTime,
    ) -> Result<(ToStage, Plays), Refused> {
        let mut plays = self.plays(cue, run)?;
        let rate = self.eng.rate.get();
        // A movie opens on the frame its plan is at there (inside its trims and loops).
        let at_file = match &plays.movie {
            Some((file, timing)) => {
                let (top, _) = movie_table(file, timing, self.eng.rate).map_err(Refused::Failed)?;
                position_in(&passes(&top, speed_of(timing), rate), seconds(offset, rate))
            }
            None => seconds(offset, rate),
        };
        let load = ToStage::Load {
            picture: 0,
            stage: plays.stage,
            file: std::mem::take(&mut plays.path),
            still: plays.still,
            offset: at_file.min(openlab_core::MAX_TIME),
            geometry: plays.geometry,
            text: plays.text.take(),
            look: self.drawn_look(cue),
            guest: self.eng.place() == Place::Outputs,
            shed: false,
        };
        Ok((load, plays))
    }

    /// Loads the run's picture `offset` into its action. While its file is probed again only a
    /// cue whose picture and sound both stand by loads, on those; any other waits for the answer,
    /// as one of a file never probed does.
    fn load_picture(&mut self, cue: CueId, run: RunId, offset: SampleTime) -> Result<(), Refused> {
        if self.file_changing(cue) {
            let (load, Plays { file, .. }) = self.picture_load(cue, Some(run), offset)?;
            if !self.stands_by(cue, offset, &load, file.as_ref()) {
                return Err(Refused::Pending);
            }
        }
        self.load_picture_now(cue, run, offset)
    }

    /// Whether the stage host of the side turned to may open `load` of `file`: not one with no
    /// video for auditions in windows, and not what crashed a stage host twice.
    fn may_open(&self, load: &ToStage, file: Option<&Arc<PictureReady>>) -> Result<(), Refused> {
        let place = self.eng.place();
        if place == Place::Nowhere {
            return Ok(());
        }
        if place == Place::Windows && self.eng.windows_unusable() {
            return Err(Refused::Failed("audition windows have no video output"));
        }
        let opens = (
            primes::prime_key(load).unwrap_or_default(),
            file.map(Arc::clone),
        );
        let audition = place != Place::Show;
        let (now, rate) = (self.now(), self.eng.rate);
        if (self.eng.stages.suspects).refuses(&opens, audition, now, rate) {
            return Err(Refused::Failed(
                "the video output crashed twice while it played this, so it is not opened again \
                 within a minute",
            ));
        }
        Ok(())
    }

    /// Loads the run's picture `offset` into its action from its file as last probed: the cue's
    /// picture opened ahead if it opens the same point, else a new one.
    fn load_picture_now(
        &mut self,
        cue: CueId,
        run: RunId,
        offset: SampleTime,
    ) -> Result<(), Refused> {
        let (
            mut load,
            Plays {
                file,
                length,
                still,
                ..
            },
        ) = self.picture_load(cue, Some(run), offset)?;
        self.may_open(&load, file.as_ref())?;
        let primed = self.take_picture_prime(cue, &load, file.as_ref());
        let (id, opened, shows) = match &primed {
            Some((id, p)) => (*id, p.opened, p.shows),
            None => {
                self.eng.pictures.next += 1;
                (self.eng.pictures.next, false, None)
            }
        };
        if let ToStage::Load { picture, .. } = &mut load {
            *picture = id;
        }
        self.eng.pictures.live.insert(
            id,
            Live {
                doc: self.doc.id,
                cue,
                run,
                load: load.clone(),
                file,
                sound: None,
                first: None,
                place: None,
                now: None,
                stop: None,
                hush: None,
                ramps: BTreeMap::new(),
                cross: None,
                ends: None,
                opened,
                shows,
                held_back: false,
                trial: None,
                wait: None,
                hand_over: None,
                fading: None,
                speed_edit: None,
                replan: false,
                motion: None,
                length,
                still,
                still_late: 0,
                plan: None,
                paced: (!still && self.on_video_clock(cue) && self.has_display())
                    .then(Paced::default),
                plain: None,
                told: Vec::new(),
            },
        );
        match primed.map(|(_, p)| p.load) {
            // Already on the stage host: only what was edited since it was opened goes.
            Some(ToStage::Load {
                geometry: was,
                look: seen,
                ..
            }) => {
                if let ToStage::Load { geometry, look, .. } = load
                    && (geometry != was || look != seen)
                {
                    self.eng.picture(ToStage::Geometry {
                        picture: id,
                        geometry,
                        look,
                    });
                }
            }
            _ => self.eng.picture(load),
        }
        if self.doc.voices.is_hushed(cue, run) {
            let now = self.now();
            self.eng.hush_picture(id, now, 0);
        }
        self.seed_picture_ramps(id, cue);
        self.cross_pictures();
        Ok(())
    }

    /// The stage host is told what a playlist's crossfade does to this doc's pictures where that is
    /// not what it was last told: before the first play of one that rises, and whenever its sound's
    /// gains change (`voices/playlist.rs`), so the two move together.
    pub(super) fn cross_pictures(&mut self) {
        if !self.doc.voices.has_crosses() {
            return;
        }
        let doc = self.doc.id;
        let mut news = Vec::new();
        for (&id, l) in (self.eng.pictures.live.iter_mut()).filter(|(_, l)| l.doc == doc) {
            let cross = self.doc.voices.picture_cross(l.run, id);
            if cross.is_none() || cross == l.cross {
                continue;
            }
            l.cross = cross;
            if !l.held_back {
                news.extend(l.cross.clone());
            }
        }
        for message in news {
            self.eng.picture(message);
        }
    }

    /// A Fade cue, or an edit, moves one of the run's picture values (VID-05), a number of one of
    /// its effects among them (VID-10): from `from` (none: where it is on `at`, the last ramp's
    /// value then, else the cue's own) to `to` over `frames` with `curve`; a turn's angle
    /// (`Rotation`) turns its `turn`. A run whose picture waits for its probe has none yet: it is
    /// given the Fade's values when it loads (`seed_picture_ramps`). An effect's switch or choice
    /// has no ramp: it goes with the edit.
    fn ramp_picture(
        &mut self,
        run: RunId,
        param: LevelParam,
        (at, frames): (SampleTime, SampleTime),
        (from, to): (Option<f64>, f64),
        curve: RampCurve,
        (turn, path): (Option<openlab_core::Turn>, Option<openlab_core::PathRamp>),
    ) {
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let Some(live) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        let Some(own) = effects::own_value(&live.load, param) else {
            return;
        };
        let last = live.ramps.get(&param);
        // The edit itself has brought an effect's number to its new value, unless a ramp holds it.
        if last.is_none() && param.picture().is_none() && to as f32 == own as f32 {
            return;
        }
        let from = from.unwrap_or_else(|| last.map_or(own, |r| r.value(at)));
        // Within range on the link whatever the arithmetic: a value out of it is refused there.
        let (Some(from), Some(to)) = (effects::within(param, from), effects::within(param, to))
        else {
            return;
        };
        let ramp = PictureRamp {
            from,
            to,
            at,
            frames,
            curve,
            turn,
            path,
        };
        live.ramps.insert(param, ramp.clone());
        if !live.held_back
            && let Some(message) = effects::ramp_message(id, param, ramp)
        {
            self.eng.picture(message);
        }
    }

    /// A picture loaded for a run that Fade cues have already moved (one that waited for its
    /// probe, or loaded again on a changed file) starts with the values they gave it, each still
    /// moving to where it is going by its end.
    fn seed_picture_ramps(&mut self, id: u64, cue: CueId) {
        let now = self.now();
        let ramps: Vec<(LevelParam, PictureRamp)> = self
            .side_fade_ramps(cue, now)
            .into_iter()
            .filter_map(|l| {
                let moving = l.end > now;
                Some((
                    l.param,
                    PictureRamp {
                        from: effects::within(l.param, f64::from(l.value))?,
                        to: effects::within(l.param, f64::from(l.to))?,
                        at: now,
                        frames: if moving { l.end - now } else { 0 },
                        curve: l.curve,
                        turn: l.turn,
                        path: l.path,
                    },
                ))
            })
            .collect();
        let Some(live) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        live.ramps.extend(ramps.iter().cloned());
        if live.held_back {
            return;
        }
        for message in (ramps.into_iter()).filter_map(|(p, r)| effects::ramp_message(id, p, r)) {
            self.eng.picture(message);
        }
    }

    /// Whether picture `id`, loaded for `cue`, is what a start of it plays now: the same file,
    /// probed and playable (one replaced under the same name since it was loaded is not), or the
    /// same text. While that file is probed again it is, once picture and sound are both open.
    fn still_plays(&self, id: u64, cue: CueId) -> bool {
        let Some(l) = self.eng.pictures.live.get(&id) else {
            return false;
        };
        let ToStage::Load { text, .. } = &l.load else {
            return false;
        };
        let open =
            l.opened && (self.sound_info(cue).is_none() || self.doc.voices.loaded_open(l.run));
        (open || !self.file_changing(cue))
            && matches!(self.plays(cue, None), Ok(p)
                if same_file(l.file.as_ref(), p.file.as_ref()) && p.text == *text)
    }

    /// Plays the run's picture from sample `at`, `offset` into its action; `late` is how much
    /// later than the engine dated it the start is (a start held by its probe), counted into
    /// the action's length. A movie follows its plan (trims, slices and loops) from `offset`
    /// with its integrated fades: a `fresh` start plans it from the model, a resume plays on
    /// with the run's plan as its last devamp left it. With hold at end the cue is told no length. Never
    /// silent: a cue whose file is no longer playable fails, one whose file is being probed
    /// again waits for the answer as a start does.
    #[allow(clippy::too_many_arguments)]
    fn play_picture(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        offset: SampleTime,
        late: SampleTime,
        fresh: bool,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        let rate = self.eng.rate.get();
        let Some(id) = self.eng.pictures.find(doc, run) else {
            return;
        };
        let mut plays = match self.run_plays(id, cue) {
            Ok(p) => p,
            // Nothing waits for a probe here: a run goes by the file it holds, a text has none.
            Err(Refused::Pending) => {
                return self.picture_refused(cue, run, "its file is not known", fresh, fx);
            }
            Err(Refused::Failed(why)) => return self.picture_refused(cue, run, why, fresh, fx),
        };
        // As its sound starts, which may not have a stream at a live rate yet (`play_from` then
        // takes both to it).
        if let (true, Some((_, timing))) = (fresh, &mut plays.movie)
            && let Some(speed) = self.sound_start_speed(cue, run)
        {
            (timing.rate, timing.preserve_pitch) = (speed.rate(), speed.preserve_pitch());
        }
        let action = seconds(offset, rate).min(openlab_core::MAX_TIME);
        // A still keeps its start's delay for a resume, as a movie's plan does: its own time
        // runs that far behind the action's.
        let still_late = if fresh {
            i64::try_from(late).unwrap_or(i64::MAX)
        } else {
            self.eng.pictures.live.get(&id).map_or(0, |l| l.still_late)
        };
        let still_own = if fresh {
            action
        } else {
            seconds(less_late(offset, still_late), rate).min(openlab_core::MAX_TIME)
        };
        // (the file position then, the plan, the fades, the action's end in the picture's time
        // if it ends, and whether the cue is told that end)
        let (position, plan, fades, length, ends) = match &plays.movie {
            Some((file, timing)) => {
                let kept = if fresh {
                    None
                } else {
                    self.eng
                        .pictures
                        .live
                        .get(&id)
                        .and_then(|l| l.plan.as_ref())
                };
                // A resume keeps a devamp already carried out; one still pending is dropped,
                // for the cue engine to ask again.
                let (top, late, followed, planned, speed, warp) = match kept {
                    Some(p) => (
                        p.settled(less_late(offset, p.late)).to_vec(),
                        p.late,
                        p.followed,
                        p.planned.clone(),
                        // A run keeps the speed it has, or its glide (a Fade cue's or an edit's).
                        p.speed,
                        p.warp.clone(),
                    ),
                    None => match movie_table(file, timing, self.eng.rate) {
                        Ok((top, _)) => (
                            top,
                            i64::try_from(late).unwrap_or(i64::MAX),
                            0,
                            Some(Planned::of(&movie_spec(timing), *file)),
                            speed_of(timing),
                            None,
                        ),
                        Err(why) => return self.picture_refused(cue, run, why, fresh, fx),
                    },
                };
                // A fresh start plays from its head at `offset`; a resume is dated in the
                // action's time, which runs `late` ahead of the picture's.
                let into = if fresh {
                    offset
                } else {
                    less_late(offset, late)
                };
                let sent = passes(&top, speed, rate);
                // The fades lie in the file, as its sound's: from the start time to the end of
                // what the plan plays.
                let file = FileFades {
                    from: timing.start_time.clamp(0.0, openlab_core::MAX_TIME),
                    to: 0.0,
                };
                let fades = fades_for(
                    &PictureFades {
                        fade_in: timing.fade_in,
                        fade_out: timing.fade_out,
                        end: None,
                        file: Some(file),
                    },
                    &top,
                    speed,
                    rate,
                );
                let plan = RunPlan {
                    table: top.clone(),
                    top,
                    at,
                    into,
                    late,
                    followed,
                    passes: sent,
                    speed,
                    fades,
                    devamp: None,
                    planned,
                    warp,
                };
                let position = plan.position(seconds(into, rate));
                let end = plan.total_own(rate).map(|t| seconds(t, rate));
                let ends = !timing.hold_at_end;
                (position, Some(plan), fades, end, ends)
            }
            None => (still_own, None, plays.still_fades, plays.length, true),
        };
        // The picture's own time at `at` (a still has no plan: its action time less its delay).
        let into = plan.as_ref().map_or(still_own, |p| seconds(p.into, rate));
        let paced = (self.eng.pictures.live.get(&id)).is_some_and(|l| on_display_clock(&l.paced));
        let place = (self.eng.pictures.live.get(&id).and_then(|l| l.place))
            .unwrap_or_else(|| self.eng.pictures.place(at));
        let message = ToStage::Play {
            picture: id,
            place,
            at,
            offset: position.min(openlab_core::MAX_TIME),
            action: into.min(openlab_core::MAX_TIME),
            plan: plan.as_ref().map(|p| p.passes.clone()).unwrap_or_default(),
            into: into.min(openlab_core::MAX_TIME),
            fades,
            paced,
            glide: plan.as_ref().and_then(RunPlan::glide),
        };
        let late = plan.as_ref().map_or(still_late, |p| p.late);
        let plan_start = plan.as_ref().map(|p| p.into);
        let mut first = false;
        if let Some(l) = self.eng.pictures.live.get_mut(&id) {
            l.place = Some(place);
            l.now = Some(message.clone());
            l.motion = Some((Some(at), into));
            l.length = length.filter(|_| ends);
            l.still_late = if plan.is_none() { still_late } else { 0 };
            l.plan = plan;
            if l.first.is_none() {
                l.first = Some(message.clone());
                first = true;
            }
        }
        // A picture starting on a stage arms its black for after it (if it keeps black).
        if first && self.has_display() {
            self.eng.arm_stage(plays.stage);
        }
        self.eng.picture_clock(true);
        self.eng.picture(message);
        // Its sound starts on the same sample, as far into the same plan.
        if let (true, Some(p)) = (fresh, plan_start) {
            let start = Action::StartVoice {
                cue,
                run,
                at,
                offset: p,
            };
            self.sound_action(&start, fx);
            let source = self.doc.voices.source_of(run);
            if let Some(l) = self.eng.pictures.live.get_mut(&id) {
                l.sound = source;
            }
        }
        // The action's length from its start: a movie's plan, a still's duration; none while
        // it loops for ever or holds its last frame. A late start is counted in.
        if let (Some(length), true) = (length, ends) {
            let frames = plus_late(seconds_to_samples(length, self.eng.rate), late);
            fx.picture_says(Input::ActionLength { cue, run, frames });
        }
    }

    /// A devamp of a movie run's picture (CT-16, VID-07): the loop under way at `at` is left at
    /// the end of its pass, as an Audio cue's voice leaves it. The plan is sent again from the
    /// same start with that pass the loop's last (and, with `stop`, nothing after it: the
    /// picture stops there), so what plays before the seam is unchanged. Said again for the
    /// same devamp while it is pending; once the picture has left that loop the devamp is done
    /// and a later one is of the loop under way then. A different one while one is pending, a
    /// still, a paused picture, a slice that does not loop, or a plan already over is ignored, as the mixer ignores it.
    fn devamp_picture(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        stop: bool,
        fx: &mut Effects,
    ) {
        let rate = self.eng.rate.get();
        let ignored = Input::DevampIgnored { cue, run };
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return fx.picture_says(ignored);
        };
        let hold = matches!(&self.run_plays(id, cue), Ok(Plays { movie: Some((_, t)), .. }) if t.hold_at_end);
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return fx.picture_says(ignored);
        };
        // A stopping picture is going whatever its plan.
        let playing = matches!(l.motion, Some((Some(_), _))) && l.ends.is_none();
        let Some(plan) = l.plan.as_mut().filter(|_| playing) else {
            return fx.picture_says(ignored);
        };
        // Samples into the table: where the plan was at its play, and since.
        let elapsed = plan.into.saturating_add(at.saturating_sub(plan.at));
        match plan.devamp {
            // Its loop is left: that devamp is done, and this one is of what plays now.
            Some((_, leaves)) if at >= leaves => {
                plan.top = plan.table.clone();
                plan.devamp = None;
            }
            Some((same, leaves)) if same == stop => {
                return fx.picture_says(Input::DevampScheduled {
                    cue,
                    run,
                    at: leaves,
                });
            }
            Some(_) => return fx.picture_says(ignored),
            None => {}
        }
        let point = plan.plan_of(elapsed, rate);
        if !loops_at(&plan.table, point, plan.planned.as_ref(), self.eng.rate) {
            return fx.picture_says(ignored);
        }
        let Some((table, leaves)) = devamped(&plan.table, point, stop) else {
            return fx.picture_says(ignored);
        };
        let leaves = plan.own_of(leaves, rate);
        let leaves_at = plan.at.saturating_add(leaves.saturating_sub(plan.into));
        plan.devamp = Some((stop, leaves_at));
        plan.passes = passes(&table, plan.speed, rate);
        plan.table = table;
        // The picture's end, in its own time and in the action's (a late start counted in).
        let total = plan.total_own(rate).map(|t| plus_late(t, plan.late));
        let Some(ToStage::Play {
            offset,
            action,
            fades,
            into,
            ..
        }) = l.now.clone()
        else {
            return fx.picture_says(ignored);
        };
        // The fades stay where they are in the file; the action ends with the new table.
        let fades = fades_for(&fades, &plan.table, plan.speed, rate);
        plan.fades = fades;
        let message = ToStage::Play {
            picture: id,
            place: l.place.unwrap_or_default(),
            at: plan.at,
            offset,
            action,
            plan: plan.passes.clone(),
            into,
            fades,
            paced: on_display_clock(&l.paced),
            glide: plan.glide(),
        };
        let ends = stop || !hold;
        l.length = total.map(|t| seconds(t, rate)).filter(|_| ends);
        l.now = Some(message.clone());
        if l.first
            .as_ref()
            .is_some_and(|f| matches!(f, ToStage::Play { at, .. } if *at == plan.at))
        {
            l.first = Some(message.clone());
        }
        // With `stop` the plan sent ends where the loop is left, and so does the action: the
        // cue ends there and its end takes the picture (`end_pictures`). No stop is dated
        // ahead for it, so a pause before then keeps the picture and the resume moves the end.
        let held_back = l.held_back;
        if !held_back {
            self.eng.picture(message);
        }
        fx.picture_says(Input::DevampScheduled {
            cue,
            run,
            at: leaves_at,
        });
        if let (Some(frames), true) = (total, ends) {
            fx.picture_says(Input::ActionLength { cue, run, frames });
        }
    }

    /// `cue`'s content was edited: a movie run's picture planned with another end time than the
    /// cue has now ends at the new one, as its sound does (`Voices::follow_end_time`): its plan
    /// is cut there and sent again from the same play sample, so nothing before the new end
    /// changes, and the cue is told its new length (at once if the picture is past the new end:
    /// it holds there until its cue's end takes it). A paused picture keeps the cut plan for its
    /// resume, which tells the length. A plan that cannot follow (the new end falls in a slice
    /// that loops, or past a marker) is kept until the cue starts again; a stopping picture is
    /// left to its stop.
    pub(super) fn follow_picture_end(&mut self, cue: CueId, now: SampleTime, fx: &mut Effects) {
        let rate = self.eng.rate;
        let doc = self.doc.id;
        // A picture whose action the cue engine has ended (dated within the lookahead) is left
        // to that end.
        let engine = self.doc.model.engine();
        let ids: Vec<u64> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && l.cue == cue && l.ends.is_none() && l.plan.is_some())
            .filter(|(_, l)| engine.runs_action(cue, l.run))
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let Some((end, hold)) = (self.movie_timing(cue)).map(|t| (t.end_time, t.hold_at_end))
        else {
            return;
        };
        for id in ids {
            let Some(l) = self.eng.pictures.live.get_mut(&id) else {
                continue;
            };
            let Some(plan) = l.plan.as_mut() else {
                continue;
            };
            let Some(last) = (plan.planned.as_ref())
                .filter(|p| p.end_time() != end)
                .and_then(|p| p.last_slice(end, rate))
            else {
                continue;
            };
            let grow = plan.planned.as_ref().is_some_and(Planned::grows);
            let Some(cut) = new_end(&plan.table, last, grow) else {
                continue;
            };
            if let Some(p) = plan.planned.as_mut() {
                p.ended(end, cut, plan.table.len());
            }
            cut.cut(&mut plan.table);
            if let Some(top_cut) = new_end(&plan.top, last, grow) {
                top_cut.cut(&mut plan.top);
            }
            plan.passes = passes(&plan.table, plan.speed, rate.get());
            let total = plan.total_own(rate.get());
            let playing = matches!(l.motion, Some((Some(_), _)));
            // Where the picture is in its own time now, and in the action's.
            let elapsed = plan.into.saturating_add(now.saturating_sub(plan.at));
            // Its fade out falls to the new end in the file, as its sound's does.
            plan.fades = fades_for(&plan.fades, &plan.table, plan.speed, rate.get());
            let length = total.map(|t| plus_late(t, plan.late));
            let reached = plus_late(elapsed, plan.late);
            l.length = length.map(|t| seconds(t, rate.get())).filter(|_| !hold);
            if !playing {
                continue;
            }
            let Some(ToStage::Play {
                offset,
                action,
                into,
                ..
            }) = l.now.clone()
            else {
                continue;
            };
            let message = ToStage::Play {
                picture: id,
                place: l.place.unwrap_or_default(),
                at: plan.at,
                offset,
                action,
                plan: plan.passes.clone(),
                into,
                fades: plan.fades,
                paced: on_display_clock(&l.paced),
                glide: plan.glide(),
            };
            l.now = Some(message.clone());
            if l.first
                .as_ref()
                .is_some_and(|f| matches!(f, ToStage::Play { at, .. } if *at == plan.at))
            {
                l.first = Some(message.clone());
            }
            let run = l.run;
            if !l.held_back {
                self.eng.picture(message);
            }
            if let (Some(length), false) = (length, hold) {
                fx.picture_says(Input::ActionLength {
                    cue,
                    run,
                    frames: length.max(reached),
                });
            }
        }
    }

    /// `cue`'s slice markers or play counts may have been edited (VID-07, Q886): each of its
    /// movie runs' pictures playing an older plan of them follows the new one from where it
    /// is, as an Audio cue's voice does, and hands its sound the same plan, so picture and
    /// sound go on in one plan ([`Self::follow_run_plan`]).
    pub(super) fn follow_picture_plan(&mut self, cue: CueId, now: SampleTime, fx: &mut Effects) {
        let doc = self.doc.id;
        let ids: Vec<u64> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && l.cue == cue && l.run.0 < PREVIEW_RUN_BASE)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.follow_run_plan(id, now, true, fx);
        }
    }

    /// The hand-overs whose sound's stream was late on their swap are planned again a lead from
    /// now (each tick, before the seeks are moved on), and an edit of a rate that waited is taken
    /// up.
    pub(super) fn follow_late_hand_overs(&mut self, now: SampleTime, fx: &mut Effects) {
        let doc = self.doc.id;
        let late: Vec<(u64, RunId, Option<RateAsk>)> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc)
            .filter_map(|(id, l)| {
                let h = l.hand_over.as_ref().filter(|h| h.late)?;
                Some((*id, l.run, h.ask.clone()))
            })
            .collect();
        for (id, run, ask) in late {
            match ask {
                Some(_) if self.take_speed_edit(id, now, false, fx) => {}
                Some(ask) => self.glide_picture(run, ask, false, fx),
                None => self.follow_run_plan(id, now, false, fx),
            }
        }
        let replan: Vec<u64> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && l.replan && l.hand_over.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in replan {
            self.follow_run_plan(id, now, true, fx);
        }
        let edited: Vec<u64> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && l.speed_edit.is_some() && l.hand_over.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in edited {
            self.take_speed_edit(id, now, true, fx);
        }
    }

    /// Picture `id` follows its cue's edited slices or counts, if it plays an older plan of
    /// them (`fresh`: just edited; else planned again for a sound late to take it over).
    ///
    /// A playing picture takes the new plan over [`MOVE_LEAD`] from now, or on the end of the
    /// pass under way if that comes within a crossfade after it (the sound's old and new voices
    /// then play the same frames while they crossfade): what it has played to that point, then
    /// the new plan from there, so the stage host meets the new plan's first jump as any seam.
    /// A devamp under way still leaves at the end of its pass (in the table it plays; the plan
    /// from the top a resume falls back on keeps the loop, as a resume drops a pending devamp).
    ///
    /// With a sound playing, picture and sound change plan on one sample or not at all: the
    /// sound is handed the rest of the new plan for that sample (`SeekTo::Plan`'s `hand_over`)
    /// and the picture keeps its own plan ([`HandOverPlan`]) until the sound's swap is in the
    /// mixer ([`HandOver::Swapped`]), then takes the new one there. A stream not ready by then
    /// moves the hand-over on by a lead for both ([`HandOver::Late`]), planned again from where
    /// they are then, until [`SEEK_PRIME_WAIT`] past the first swap (later while the cue is
    /// edited again); then both play on with their old plan and the edit is tried again later
    /// ([`HandOver::Dropped`]), as when the sound's stream cannot be made at all. A hand-over
    /// waiting is let go before anything else changes its picture's plan (a pause, a seek, a
    /// devamp, a stop), and planned again after it.
    ///
    /// A paused picture is planned anew from where it froze, for its resume, and its sound with
    /// it; so is a playing one without a sound to wait for. The cue is told the new length (none
    /// while it loops for ever). A run whose cue now names another file, a stopping picture,
    /// one waiting for its open, one its cue engine no longer runs, and one the new plan cannot
    /// take over (nothing of it left past the point, or a table too long) keep their plan.
    fn follow_run_plan(&mut self, id: u64, now: SampleTime, fresh: bool, fx: &mut Effects) {
        let rate = self.eng.rate;
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        // A change of its rate waiting for its sound is made first, and the slices followed from
        // the plan it leaves.
        l.replan = (l.hand_over.as_ref()).is_some_and(|h| h.ask.is_some());
        if l.replan {
            return;
        }
        let cue = l.cue;
        let plays = self.run_plays(id, cue);
        let spec = match &plays {
            Ok(Plays {
                movie: Some((_, timing)),
                ..
            }) => Some(movie_spec(timing)),
            _ => None,
        };
        // A hand-over already waiting for this very plan is left to its sound (a retry due
        // elsewhere follows every sounding cue's plan again).
        let waits = (self.eng.pictures.live.get(&id)).is_some_and(|l| {
            let planned = l.plan.as_ref().and_then(|p| p.planned.as_ref());
            match (&l.hand_over, planned, &spec) {
                (Some(h), Some(old), Some(spec)) => old.edited(spec) == h.planned,
                _ => false,
            }
        });
        if fresh && waits {
            return;
        }
        // Any other hand-over still waiting is planned afresh (or not followed at all) here.
        let earlier = self.picture_hand_back(id, false, fx);
        let Some(run) = (self.eng.pictures.live.get(&id))
            .filter(|l| l.ends.is_none() && l.wait.is_none() && l.plan.is_some())
            .map(|l| l.run)
        else {
            return;
        };
        if !self.doc.model.engine().runs_action(cue, run) {
            return;
        }
        let (
            Ok(Plays {
                movie: Some((_, timing)),
                ..
            }),
            Some(spec),
        ) = (&plays, spec)
        else {
            return;
        };
        let sound = self.run_has_sound(cue, run);
        let hands_over = sound && self.sound_can_hand_over(run);
        let named = match self.cue(cue).map(|c| &c.kind) {
            Some(CueKind::Video { media: Some(m), .. }) => self.doc.media.path(m.as_str()),
            _ => None,
        };
        // Never inside the commit window, so a hand-over's stream always has a tick to be ready.
        let lead = seconds_to_samples(MOVE_LEAD, rate).max(self.eng.block);
        let crossfade = seconds_to_samples(SEEK_CROSSFADE, rate);
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        // Pointed at another file since it started: it plays its own to its end.
        if l.file.as_ref().map(|f| &f.path) != named.as_ref() {
            return;
        }
        let (paused, held) = match l.motion {
            Some((from, held)) => (from.is_none(), held),
            None => return,
        };
        let Some(plan) = l.plan.as_mut() else {
            return;
        };
        let Some(old) = (plan.planned.as_ref()).filter(|p| !p.same_slices(&spec)) else {
            return;
        };
        let edited = old.edited(&spec);
        let Some(new_top) = edited.top(rate).filter(|t| !t.is_empty()) else {
            return;
        };
        // The sample the new plan takes over on, and how far into the table that is.
        let (swap, played) = if paused {
            (now, seconds_to_samples(held, rate))
        } else {
            let swap = now.saturating_add(lead).max(plan.at);
            let played = plan.into.saturating_add(swap - plan.at);
            // A pass's end is found in the tables, and its time back in the run's own.
            let point = plan.plan_of(played, rate.get());
            match to_pass_end(&plan.table, point) {
                Some(left) if left <= crossfade => {
                    let ends = plan.own_of(point.saturating_add(left), rate.get());
                    let left = ends.saturating_sub(played);
                    (swap.saturating_add(left), played.saturating_add(left))
                }
                _ => (swap, played),
            }
        };
        let point = plan.plan_of(played, rate.get());
        // A devamp not reached yet leaves the loop at the end of its pass still; a paused
        // picture's resume drops one, for the cue engine to ask again.
        let pending = plan.devamp.filter(|&(_, leaves)| !paused && swap < leaves);
        let cut = pending.map(|(stop, leaves)| {
            let at = plan.into.saturating_add(leaves.saturating_sub(plan.at));
            (plan.plan_of(at, rate.get()), stop)
        });
        let base = match cut {
            Some(_) => &plan.top,
            None if paused => plan.settled(played),
            None => &plan.table,
        };
        let edit = (point, Some(old), new_top.as_slice(), rate);
        let Some((top, table)) = edited_plans(base, cut, edit) else {
            return;
        };
        // Its sound plays the same plan from the point.
        let rest = match rest_of_table(&table, &[], false, point) {
            Some(rest) if rest.len() <= openlab_audio::MAX_SLICES => Some(rest),
            _ if sound => return,
            _ => None,
        };
        let ends = !timing.hold_at_end || pending.is_some_and(|(stop, _)| stop);
        let (late, speed, warp) = (plan.late, plan.speed, plan.warp.clone());
        let line = (warp.as_ref()).map(|w| Arc::new(w.line_from(seconds(played, rate.get()))));
        if hands_over && !paused {
            let fresh_limit = swap.saturating_add(seconds_to_samples(SEEK_PRIME_WAIT, rate));
            let limit = match (fresh, earlier) {
                (true, Some(e)) => e.max(fresh_limit),
                (false, Some(e)) => e,
                (_, None) => fresh_limit,
            };
            l.hand_over = Some(Box::new(HandOverPlan {
                swap,
                played,
                speed,
                warp,
                ask: None,
                top,
                table,
                planned: edited.clone(),
                ends,
                limit,
                late: false,
            }));
            if let Some(rest) = rest {
                let to = SeekTo::Plan {
                    table: rest,
                    rate: rate.get(),
                    offset: plus_late(played, late),
                    paused,
                    planned: Some(edited),
                    speed,
                    line,
                    hand_over: Some(limit),
                };
                self.sound_seek(cue, (run, run), swap, to, fx);
            }
            return;
        }
        plan.passes = passes(&table, plan.speed, rate.get());
        plan.top = top;
        plan.table = table;
        plan.planned = Some(edited.clone());
        let total = plan.total_own(rate.get());
        // Its fades stay where they are in the file, as its sound's do.
        plan.fades = fades_for(&plan.fades, &plan.table, plan.speed, rate.get());
        if sound {
            // The moved sound's drift is counted afresh from its start, and its slips.
            plan.followed = 0;
            if let Some(p) = l.paced.as_mut() {
                p.pictured = 0;
            }
        }
        let (at, passes, fades, glide) = (plan.at, plan.passes.clone(), plan.fades, plan.glide());
        l.length = total.map(|t| seconds(t, rate.get())).filter(|_| ends);
        if !paused
            && let Some(ToStage::Play {
                offset,
                action,
                into,
                ..
            }) = l.now.clone()
        {
            let message = ToStage::Play {
                picture: id,
                place: l.place.unwrap_or_default(),
                at,
                offset,
                action,
                plan: passes,
                into,
                fades,
                paced: on_display_clock(&l.paced),
                glide,
            };
            l.now = Some(message.clone());
            if (l.first.as_ref())
                .is_some_and(|f| matches!(f, ToStage::Play { at: first, .. } if *first == at))
            {
                l.first = Some(message.clone());
            }
            if !l.held_back {
                self.eng.picture(message);
            }
        }
        if ends {
            fx.picture_says(length_input(cue, run, total, late));
        }
        if let (true, Some(rest)) = (sound, rest) {
            let to = SeekTo::Plan {
                table: rest,
                rate: rate.get(),
                offset: plus_late(played, late),
                paused,
                planned: Some(edited),
                speed,
                line,
                hand_over: None,
            };
            self.sound_seek(cue, (run, run), swap, to, fx);
        }
    }

    /// A Fade cue moves the rate of Video cue run `run` (AUD-13, QLab 5 manual p. 203): its
    /// picture and its sound go along one line ([`Glide`]) from where they are, from the rate
    /// it plays at to the Fade's over the Fade's time along its curve, then hold that rate. A
    /// later Fade takes over from where the rate stands.
    ///
    /// Playing, the glide begins [`MOVE_LEAD`] from now (or on the Fade's own sample, if later),
    /// as an Audio cue's does, and lasts the Fade's whole time. With a sound playing it is a
    /// hand-over as a slice edit's ([`Self::follow_run_plan`]): the sound is handed the rest of
    /// the plan, at 1 along the line, for that sample, and the picture takes the glide when the
    /// sound has swapped, never apart from it; a stream late for it plans both again a lead later
    /// (`ask`), and one given up leaves both at the rate they play. Without a sound to wait for
    /// the picture takes it at once; paused, it is planned from where the picture froze for its
    /// resume, its sound with it, and again as the fade goes on ([`Self::take_up_glide`]).
    ///
    /// Its tables go to frames at 1 and its own time is turned into theirs by the glide, so a
    /// devamp, an edit, a pause, a seek, a late sound and its length all go on from there; one
    /// of those before the sound has taken the glide over plans it again from where the run is
    /// after it. A start waiting for its open keeps the latest asked and glides once it plays
    /// (`play_from`). A run whose picture is not up and playing a movie's plan otherwise (a
    /// still, a stopping picture) keeps its rate.
    fn glide_picture(&mut self, run: RunId, ask: RateAsk, fresh: bool, fx: &mut Effects) {
        self.glide_from(run, ask, None, fresh, fx);
    }

    /// [`Self::glide_picture`] from the rate `from` (`None`: the one the run has).
    fn glide_from(
        &mut self,
        run: RunId,
        ask: RateAsk,
        from: Option<f64>,
        fresh: bool,
        fx: &mut Effects,
    ) {
        let rate = self.eng.rate;
        let now = self.now();
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let Some(cue) = self.eng.pictures.live.get(&id).map(|l| l.cue) else {
            return;
        };
        // A hand-over waiting gives way: an earlier glide's to this one, a slice edit's to be
        // planned again on the next tick from the plan this leaves.
        let earlier = match self
            .eng
            .pictures
            .live
            .get_mut(&id)
            .and_then(|l| l.hand_over.take())
        {
            Some(h) => {
                self.withdraw_sound_hand_over(run, h.ask.is_none(), fx);
                Some(h.limit)
            }
            None => None,
        };
        if !self.doc.model.engine().runs_action(cue, run) {
            return;
        }
        // A start waiting for its open glides once it plays: the latest Fade asked is the one.
        if let Some(w) = (self.eng.pictures.live.get_mut(&id))
            .filter(|l| l.ends.is_none())
            .and_then(|l| l.wait.as_mut())
        {
            w.glide = Some(ask);
            return;
        }
        let hold = matches!(&self.run_plays(id, cue), Ok(Plays { movie: Some((_, t)), .. }) if t.hold_at_end);
        let sound = self.run_has_sound(cue, run);
        let hands_over = sound && self.sound_can_hand_over(run);
        let lead = seconds_to_samples(MOVE_LEAD, rate).max(self.eng.block);
        let Some(l) =
            (self.eng.pictures.live.get_mut(&id)).filter(|l| l.ends.is_none() && l.wait.is_none())
        else {
            return;
        };
        let Some((moving, held)) = l.motion else {
            return;
        };
        let paused = moving.is_none();
        let Some(plan) = l.plan.as_mut() else {
            return;
        };
        let Some(mut planned) = plan.planned.clone() else {
            return;
        };
        // Where it takes the glide: the sample, and how far into its own time that is.
        let (swap, played) = if paused {
            (now, seconds_to_samples(held, rate))
        } else {
            let swap = ask.at.max(now.saturating_add(lead)).max(plan.at);
            (swap, plan.into.saturating_add(swap - plan.at))
        };
        let own = seconds(played, rate.get());
        let keep = ask.keep.unwrap_or(plan.speed.preserve_pitch());
        let speed = Speed::new(1.0, keep);
        // Its tables at 1: as they are while it glides already.
        let (top, table) = if plan.warp.is_some() {
            (plan.top.clone(), plan.table.clone())
        } else {
            let was = plan.speed.rate();
            planned.set_speed(speed);
            let total = planned.frames_at(rate.get());
            let cuts = (plan.planned.as_ref())
                .map_or_else(Vec::new, |p| p.cuts_at(speed, rate, rate.get()));
            (
                respeed(&plan.top, (was, 1.0), total, &cuts),
                respeed(&plan.table, (was, 1.0), total, &cuts),
            )
        };
        // Paused, an earlier fade has gone on meanwhile.
        let gone_on = l.fading.as_ref().filter(|_| paused).map(|w| w.rate(swap));
        let taken_up = from.is_some();
        let from = from.or(gone_on).unwrap_or_else(|| plan.rate_at(own));
        let glide = Glide {
            own,
            plan: plan
                .warp
                .as_ref()
                .map_or(own * plan.speed.rate(), |w| w.plan_at(own)),
            from,
            to: Speed::new(ask.to, keep).rate(),
            lasts: seconds(ask.frames, rate.get()),
            curve: ask.curve.clone(),
        };
        if !glide.ok() {
            return;
        }
        // A fade taken up again (`take_up_glide`) stays the one it was.
        if taken_up {
            if let Some(w) = l.fading.as_mut() {
                w.keep = keep;
            }
        } else {
            l.fading = Some(Wish {
                from,
                to: glide.to,
                start: ask.at.max(swap),
                frames: ask.frames,
                curve: ask.curve.clone(),
                keep,
            });
        }
        let warp = glide.warp();
        let point = frames_of(glide.plan, rate.get());
        // Its sound goes on from the point, at 1 along the line from there.
        let rest = match rest_of_table(&table, &[], false, point) {
            Some(rest) if rest.len() <= openlab_audio::MAX_SLICES => Some(rest),
            _ if sound => return,
            _ => None,
        };
        let line = Some(Arc::new(warp.line_from(own)));
        // A devamp not reached yet still leaves its loop where it did in the file, now reached
        // along the glide.
        let pending = plan.devamp.filter(|&(_, leaves)| !paused && swap < leaves);
        let ends = !hold || pending.is_some_and(|(stop, _)| stop);
        let late = plan.late;
        if hands_over && !paused {
            let fresh_limit = swap.saturating_add(seconds_to_samples(SEEK_PRIME_WAIT, rate));
            let limit = match (fresh, earlier) {
                (true, Some(e)) => e.max(fresh_limit),
                (false, Some(e)) => e,
                (_, None) => fresh_limit,
            };
            l.hand_over = Some(Box::new(HandOverPlan {
                swap,
                played,
                speed,
                warp: Some(warp),
                ask: Some(ask),
                top,
                table,
                planned: planned.clone(),
                ends,
                limit,
                late: false,
            }));
            if let Some(rest) = rest {
                let to = SeekTo::Plan {
                    table: rest,
                    rate: rate.get(),
                    offset: plus_late(played, late),
                    paused,
                    planned: Some(planned),
                    speed,
                    line,
                    hand_over: Some(limit),
                };
                self.sound_seek(cue, (run, run), swap, to, fx);
            }
            return;
        }
        // Taken at once, from the swap on: what played before it stays as it was.
        let devamp_at = pending.map(|(_, leaves)| {
            let at = plan.into.saturating_add(leaves.saturating_sub(plan.at));
            plan.plan_of(at, rate.get())
        });
        if !paused {
            plan.shift(swap, 0);
        }
        plan.speed = speed;
        plan.warp = Some(warp);
        plan.top = top;
        plan.table = table;
        plan.planned = Some(planned.clone());
        plan.passes = passes(&plan.table, speed, rate.get());
        plan.fades = fades_for(&plan.fades, &plan.table, speed, rate.get());
        let devamp = devamp_at.map(|point| {
            let leaves = plan.own_of(point, rate.get());
            let at = plan.at.saturating_add(leaves.saturating_sub(plan.into));
            plan.devamp = plan.devamp.map(|(stop, _)| (stop, at));
            at
        });
        let total = plan.total_own(rate.get());
        l.length = total.map(|t| seconds(t, rate.get())).filter(|_| ends);
        if !paused {
            let message = ToStage::Play {
                picture: id,
                place: l.place.unwrap_or_default(),
                at: swap,
                offset: plan.position(own).min(openlab_core::MAX_TIME),
                action: own.min(openlab_core::MAX_TIME),
                plan: plan.passes.clone(),
                into: own.min(openlab_core::MAX_TIME),
                fades: plan.fades,
                paced: on_display_clock(&l.paced),
                glide: plan.glide(),
            };
            l.now = Some(message.clone());
            l.motion = Some((Some(swap), own));
            if !l.held_back {
                self.eng.picture_clock(true);
                self.eng.picture(message);
            }
        }
        if let Some(at) = devamp {
            fx.picture_says(Input::DevampScheduled { cue, run, at });
        }
        if ends {
            fx.picture_says(length_input(cue, run, total, late));
        }
        if let (true, Some(rest)) = (sound, rest) {
            let to = SeekTo::Plan {
                table: rest,
                rate: rate.get(),
                offset: plus_late(played, late),
                paused,
                planned: Some(planned),
                speed,
                line,
                hand_over: None,
            };
            self.sound_seek(cue, (run, run), swap, to, fx);
        }
    }

    /// The cue of run `run` was edited to play at another rate, or its pitch to be kept or not
    /// ([`Action::SetSpeed`]): picture and sound take it up together, as a rate fade over at once
    /// ([`Self::glide_picture`]). One that comes while a change of the rate before it waits for
    /// its sound is taken up after that one, the newest only, so a number dragged is heard to
    /// move and never keeps putting its own change off.
    fn edit_picture_speed(&mut self, run: RunId, edit: SpeedEdit, fx: &mut Effects) {
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        // It starts as its cue is when its file is open; a rate Fade asked before gives way.
        if let Some(w) = l.wait.as_mut() {
            if edit.rate.is_some() {
                w.glide = None;
            } else if let Some(ask) = w.glide.as_mut() {
                ask.keep = Some(edit.keep);
            }
            return;
        }
        let rate = edit.rate.or(l.speed_edit.and_then(|e| e.rate));
        l.speed_edit = Some(SpeedEdit { rate, ..edit });
        if !(l.hand_over.as_ref()).is_some_and(|h| h.ask.is_some()) {
            let now = self.now();
            self.take_speed_edit(id, now, true, fx);
        }
    }

    /// Picture `id` takes up the edit of its rate that waits, if one does and its time has come;
    /// whether it did. `fresh`: as for [`Self::glide_picture`].
    fn take_speed_edit(&mut self, id: u64, now: SampleTime, fresh: bool, fx: &mut Effects) -> bool {
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return false;
        };
        let Some(edit) = l.speed_edit.take_if(|e| e.after <= now) else {
            return false;
        };
        let run = l.run;
        let Some(plan) = l.plan.as_mut() else {
            return false;
        };
        let fading = (l.fading.as_ref()).filter(|w| w.frames > 0).and_then(|w| {
            let left = w.start.saturating_add(w.frames).saturating_sub(now);
            (left > 0).then(|| (w.rate(now), w.to, left, w.curve.clone()))
        });
        let ends_at = (plan.warp.as_ref()).map_or(plan.speed.rate(), |w| w.ends_at());
        let ask = |to, frames, curve| RateAsk {
            at: now,
            to,
            frames,
            curve,
            keep: Some(edit.keep),
        };
        let (from, ask) = match (edit.rate, fading) {
            (Some(to), _) => (None, ask(to, 0, RampCurve::LINEAR)),
            // A Fade cue has the rate: only the pitch is another.
            (None, Some((from, to, left, curve))) => (Some(from), ask(to, left, curve)),
            // The rate last asked for, which it may still wait to take.
            (None, None) => {
                let to = l.fading.as_ref().map_or(ends_at, |w| w.to);
                (None, ask(to, 0, RampCurve::LINEAR))
            }
        };
        // Put back before it was taken up, or a switch with nothing to hear at the rate recorded.
        // While a change waits for the sound, what plays is not what was last asked for.
        let as_played = plan.speed.preserve_pitch() == edit.keep;
        let waits = (l.hand_over.as_ref()).is_some_and(|h| h.ask.is_some());
        if !waits
            && from.is_none()
            && ask.to == ends_at
            && l.fading.as_ref().is_none_or(|w| w.to == ask.to)
        {
            if as_played {
                return false;
            }
            if plan.warp.is_none() && plan.speed.is_one() {
                plan.speed = Speed::new(1.0, edit.keep);
                if let Some(w) = l.fading.as_mut() {
                    w.keep = edit.keep;
                }
                return false;
            }
        }
        self.glide_from(run, ask, from, fresh, fx);
        true
    }

    /// Paused run `run` takes a rate fade that goes on while it is held up where it is on sample
    /// `at`, to glide from the rate the fade has then over the time it has left; `close`: not if
    /// it is as close as that to it already.
    fn take_up_glide(&mut self, run: RunId, at: SampleTime, close: f64, fx: &mut Effects) {
        let live = (self.eng.pictures.find(self.doc.id, run))
            .and_then(|id| self.eng.pictures.live.get(&id));
        let Some(l) = live.filter(|l| l.ends.is_none()) else {
            return;
        };
        let (Some(w), Some(plan), Some((None, held))) = (&l.fading, &l.plan, l.motion) else {
            return;
        };
        let Some((from, frames)) = w.left(at, plan.rate_at(held), close) else {
            return;
        };
        let ask = RateAsk {
            at,
            to: w.to,
            frames,
            curve: w.curve.clone(),
            keep: Some(w.keep),
        };
        self.glide_from(run, ask, Some(from), false, fx);
    }

    /// Each paused run with sound whose rate a fade moves on meanwhile is made ready for its
    /// resume as an Audio cue's voice is (`Voices::follow_rates`), each tick: its sound's stream
    /// is read ahead, no faster than a cue's seeks, so picture and sound resume at once.
    pub(super) fn follow_held_glides(&mut self, now: SampleTime, fx: &mut Effects) {
        let doc = self.doc.id;
        let held: Vec<(CueId, RunId)> = (self.eng.pictures.live.values())
            .filter(|l| l.doc == doc && l.fading.is_some())
            .filter(|l| matches!(l.motion, Some((None, _))) && l.wait.is_none())
            .map(|l| (l.cue, l.run))
            .collect();
        for (cue, run) in held {
            if self.run_has_sound(cue, run) && self.doc.voices.seek_gate_open(cue, now) {
                self.take_up_glide(run, now, 0.02, fx);
            }
        }
    }

    /// `cue`'s end time may have been edited: a hand-over of its pictures to an edited plan
    /// that is waiting for its sound is let go first, so the end is followed by the plan that
    /// plays (picture and sound), and the edit's plan is then planned again from it. Returns the
    /// changes of rate among them, for the caller to ask again once the end is followed
    /// ([`Self::ask_rates_again`]).
    pub(super) fn hand_back_for_end(
        &mut self,
        cue: CueId,
        fx: &mut Effects,
    ) -> Vec<(RunId, RateAsk)> {
        let Some(end) = self.movie_timing(cue).map(|t| t.end_time) else {
            return Vec::new();
        };
        let doc = self.doc.id;
        let runs: Vec<RunId> = (self.eng.pictures.live.iter())
            .filter(|(_, l)| l.doc == doc && l.cue == cue && l.hand_over.is_some())
            .filter(|(_, l)| {
                (l.plan.as_ref().and_then(|p| p.planned.as_ref()))
                    .is_some_and(|p| p.end_time() != end)
            })
            .map(|(_, l)| l.run)
            .collect();
        (runs.into_iter())
            .filter_map(|run| Some((run, self.hand_back_run(run, false, fx)?)))
            .collect()
    }

    /// The changes of rate [`Self::hand_back_for_end`] let go of are planned again.
    pub(super) fn ask_rates_again(&mut self, asked: &[(RunId, RateAsk)], fx: &mut Effects) {
        for (run, ask) in asked {
            self.glide_picture(*run, ask.clone(), true, fx);
        }
    }

    /// Lets go of the hand-over waiting for run `run`'s sound, if it has one
    /// ([`Self::picture_hand_back`]). Returns a rate glide's request, for the caller to plan
    /// again from where the run is after what made it let go (a retry follows only a slice edit),
    /// with the newer edit of the rate or the pitch switch that waited for it.
    fn hand_back_run(&mut self, run: RunId, retry: bool, fx: &mut Effects) -> Option<RateAsk> {
        let id = self.eng.pictures.find(self.doc.id, run)?;
        let ask = (self.eng.pictures.live.get_mut(&id)).and_then(|l| {
            let mut ask = l.hand_over.as_ref()?.ask.clone()?;
            if let Some(edit) = l.speed_edit.take() {
                ask.keep = Some(edit.keep);
                if let Some(to) = edit.rate {
                    (ask.to, ask.frames) = (to, 0);
                }
            }
            Some(ask)
        });
        self.picture_hand_back(id, retry && ask.is_none(), fx);
        ask
    }

    /// Lets go of picture `id`'s hand-over waiting for its sound, if it has one: the sound's
    /// waiting voice goes and the voice it was to take over from keeps the run, picture and
    /// sound on their old plan; their cue's edit is followed again on the next tick if `retry`.
    /// Returns the hand-over's limit.
    fn picture_hand_back(&mut self, id: u64, retry: bool, fx: &mut Effects) -> Option<SampleTime> {
        let l = self.eng.pictures.live.get_mut(&id)?;
        let h = l.hand_over.take()?;
        let run = l.run;
        self.withdraw_sound_hand_over(run, retry, fx);
        Some(h.limit)
    }

    /// What became of the hand-over of run `run`'s sound to its edited plan: swapped in, its
    /// picture takes the plan on that sample; late, it is planned again on the next tick; given
    /// up, the picture keeps its old plan as its sound does. News of a hand-over replaced
    /// since (another swap sample) is no one's.
    pub(super) fn picture_hand_over(
        &mut self,
        run: RunId,
        news: HandOver,
        feedback: &mut Vec<Input>,
    ) {
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        let retry = seconds_to_samples(4.0 * SEEK_PRIME_WAIT, self.eng.rate);
        let swap = match news {
            HandOver::Swapped(at) | HandOver::Late(at) | HandOver::Dropped(at) => at,
        };
        let Some(h) = l.hand_over.as_mut().filter(|h| h.swap == swap) else {
            return;
        };
        match news {
            HandOver::Late(_) => h.late = true,
            HandOver::Dropped(at) => {
                // An edit of the cue's rate or pitch switch is tried again, but for what a newer
                // one that waits has changed.
                let given_up = (h.ask.as_ref()).and_then(|ask| {
                    Some(SpeedEdit {
                        rate: (ask.frames == 0).then_some(ask.to),
                        keep: ask.keep?,
                        after: at.saturating_add(retry),
                    })
                });
                l.hand_over = None;
                l.speed_edit = match (l.speed_edit, given_up) {
                    (Some(new), Some(old)) => Some(SpeedEdit {
                        rate: new.rate.or(old.rate),
                        ..new
                    }),
                    (new, old) => new.or(old),
                };
            }
            HandOver::Swapped(at) => {
                if let Some(h) = l.hand_over.take() {
                    self.take_hand_over(id, at, *h, feedback);
                }
            }
        }
    }

    /// Picture `id` takes the edited plan `h` on sample `at`, where its sound's moved voice
    /// swapped in `h.played` samples into the new table: from there it plays the new table, in
    /// step with that voice (the sound is the clock: by as much as the old voice's sound was
    /// late or early on the swap, which the picture followed, the plan is put on or back).
    /// Nothing before the swap changes: the play is dated on it, and its fades stay where they
    /// are in the file, as the voice's do, so picture and sound never fall apart.
    fn take_hand_over(
        &mut self,
        id: u64,
        at: SampleTime,
        h: HandOverPlan,
        feedback: &mut Vec<Input>,
    ) {
        let rate = self.eng.rate.get();
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        let (cue, run) = (l.cue, l.run);
        // A stopping picture ends with its sound whatever the plan; a paused one let its
        // hand-over go.
        if l.ends.is_some() || !matches!(l.motion, Some((Some(_), _))) {
            return;
        }
        let Some(plan) = l.plan.as_mut() else {
            return;
        };
        // A devamp not reached yet leaves its loop at the same place in the tables, which a
        // glide reaches at another time.
        let glides = h.ask.is_some();
        let devamp = (plan.devamp)
            .filter(|&(_, leaves)| glides && at < leaves)
            .map(|(_, leaves)| {
                let own = plan.into.saturating_add(leaves.saturating_sub(plan.at));
                plan.plan_of(own, rate)
            });
        let stands = plan.shift(at, 0);
        plan.shift(at, signed(stands, h.played));
        (plan.speed, plan.warp) = (h.speed, h.warp);
        if let Some(point) = devamp {
            let leaves = plan.own_of(point, rate);
            let leaves = plan.at.saturating_add(leaves.saturating_sub(plan.into));
            plan.devamp = plan.devamp.map(|(stop, _)| (stop, leaves));
            feedback.push(Input::DevampScheduled {
                cue,
                run,
                at: leaves,
            });
        }
        plan.passes = passes(&h.table, plan.speed, rate);
        plan.top = h.top;
        plan.table = h.table;
        plan.planned = Some(h.planned);
        let total = plan.total_own(rate);
        // The moved sound's drift is counted afresh from its start, and its slips.
        plan.followed = 0;
        if let Some(p) = l.paced.as_mut() {
            p.pictured = 0;
        }
        let own = seconds(h.played, rate).min(openlab_core::MAX_TIME);
        plan.fades = fades_for(&plan.fades, &plan.table, plan.speed, rate);
        let message = ToStage::Play {
            picture: id,
            place: l.place.unwrap_or_default(),
            at,
            offset: plan.position(own).min(openlab_core::MAX_TIME),
            action: own,
            plan: plan.passes.clone(),
            into: own,
            fades: plan.fades,
            paced: on_display_clock(&l.paced),
            glide: plan.glide(),
        };
        let late = plan.late;
        l.length = total.map(|t| seconds(t, rate)).filter(|_| h.ends);
        l.now = Some(message.clone());
        l.motion = Some((Some(at), own));
        if !l.held_back {
            self.eng.picture_clock(true);
            self.eng.picture(message);
        }
        if h.ends {
            feedback.push(length_input(cue, run, total, late));
        }
    }

    /// The run's sound plays on from sample `at`, `frames` later than planned (starved by the
    /// disk, or on a device whose clock runs slow; negative: earlier, on one whose clock runs
    /// fast): its picture is put back (or on) by as much from there (the sound is the clock),
    /// and the run's end moves with them. A devamp's leave sample moves too, so the pass under
    /// way is played whole (with a stop, the cue is told the later end). A paused picture (the
    /// pause came before this report was read) is held that much earlier and its plan counts
    /// the lateness, so the resume plays both on together and tells the later end. A stopping
    /// picture is left as it is: it ends with its sound on the stop's sample whatever the plan.
    pub(super) fn picture_late(
        &mut self,
        run: RunId,
        at: SampleTime,
        frames: i64,
        feedback: &mut Vec<Input>,
    ) {
        let rate = self.eng.rate.get();
        let Some(id) = self.eng.pictures.find(self.doc.id, run) else {
            return;
        };
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        let cue = l.cue;
        let (Some(plan), Some((moving, held))) = (l.plan.as_mut(), l.motion) else {
            return;
        };
        if moving.is_none() {
            if l.ends.is_some() {
                return;
            }
            // Paused: the resume plays from the action's place less `late`.
            plan.late = plan.late.saturating_add(frames);
            let own = seconds(
                less_late(seconds_to_samples(held, self.eng.rate), frames),
                rate,
            )
            .min(openlab_core::MAX_TIME);
            let Some(ToStage::Pause { at: since, .. }) = l.now else {
                return;
            };
            let message = ToStage::Pause {
                picture: id,
                at: since,
                offset: plan.position(own).min(openlab_core::MAX_TIME),
                action: own,
            };
            l.now = Some(message.clone());
            l.motion = Some((None, own));
            if !l.held_back {
                self.eng.picture(message);
            }
            return;
        }
        if l.ends.is_some() {
            return;
        }
        let fades = plan.fades;
        let into = plan.shift(at, frames);
        let own = seconds(into, rate).min(openlab_core::MAX_TIME);
        let message = ToStage::Play {
            picture: id,
            place: l.place.unwrap_or_default(),
            at,
            offset: plan.position(own).min(openlab_core::MAX_TIME),
            action: own,
            plan: plan.passes.clone(),
            into: own,
            fades,
            paced: on_display_clock(&l.paced),
            glide: plan.glide(),
        };
        let total = plan.total_own(rate).map(|t| plus_late(t, plan.late));
        let ends = l.length.is_some();
        l.now = Some(message.clone());
        l.motion = Some((Some(at), own));
        let held_back = l.held_back;
        if !held_back {
            self.eng.picture_clock(true);
            self.eng.picture(message);
        }
        if let (Some(frames), true) = (total, ends) {
            feedback.push(Input::ActionLength { cue, run, frames });
        }
    }

    /// The run's sound goes on from sample `at`, `own` frames into the action's own time, wherever
    /// the plan has its picture by then: it goes on from there with it. What a picture on the
    /// video clock was moved by its display since is its own; its sound is slipped to it.
    pub(super) fn picture_began(
        &mut self,
        run: RunId,
        at: SampleTime,
        own: SampleTime,
        feedback: &mut Vec<Input>,
    ) {
        let id = self.eng.pictures.find(self.doc.id, run);
        let Some(l) = id.and_then(|id| self.eng.pictures.live.get(&id)) else {
            return;
        };
        let (Some(plan), Some((Some(_), _))) = (&l.plan, l.motion) else {
            return;
        };
        let pictured = l.paced.as_ref().map_or(0, |p| p.pictured);
        let ahead = signed(plan.into, own)
            .saturating_add(signed(at, plan.at))
            .saturating_add(pictured);
        if ahead != 0 {
            self.picture_late(run, at, ahead, feedback);
        }
    }

    /// Each of this doc's playing pictures follows its sound's clock (the sound is the clock): a
    /// voice on a device other than the primary plays as much more (or less) than the master
    /// clock counts as that device's clock drifts from the master's, so once the drift its
    /// picture has not followed reaches [`DRIFT_STEP_US`] the picture is put on (or back) by it
    /// from `now`, as for a sound the disk made late. A picture whose sound moved to another
    /// device since follows that one from where the first one's drift had taken it (the moved
    /// sound goes on from there). Dated
    /// `now` (a lookahead ahead): an underrun reported in the block after is counted back from it.
    ///
    /// A picture on the video clock is the clock instead (QLab 5 manual p. 211): its sound is
    /// slipped by varispeed to where its display's clock has taken the picture, less its own
    /// device's drift, once that is [`DRIFT_STEP_US`] from where it was slipped to. The slip
    /// moves at most one frame in [`openlab_audio::SLIP_EVERY`], ten times the drift of the
    /// clocks it follows, so the sound stays within about that step of its picture.
    pub(super) fn follow_sound_clocks(&mut self, now: SampleTime, fx: &mut Effects) {
        let step = (u64::from(self.eng.rate.get()) * DRIFT_STEP_US / 1_000_000).max(1);
        let lag = f64::from(self.eng.rate.get()) * PACE_LAG_US as f64 / 1e6;
        let lag_gap = u64::from(self.eng.rate.get()) / 10;
        let slip_every = openlab_audio::SLIP_EVERY as f64;
        let doc = self.doc.id;
        let mut slips = Vec::new();
        let mut behind = Vec::new();
        for l in self.eng.pictures.live.values_mut() {
            if l.doc != doc || l.ends.is_some() || !matches!(l.motion, Some((Some(_), _))) {
                continue;
            }
            let (Some(plan), Some(voice)) = (l.plan.as_mut(), self.doc.voices.playing(l.run))
            else {
                continue;
            };
            // Saturating: no clock drifts this far, and the step stays far below the limit.
            let drift = (self.eng.outputs.drift(voice).round() as i64)
                .saturating_add(self.doc.voices.carried_drift(voice));
            if let Some(p) = l.paced.as_mut().filter(|p| !p.lost) {
                // A hand-over's new voice may play a tick before the picture takes its plan:
                // it starts where the picture is, slips and all, so the slips counted against
                // the old voice are not its to make (nor to owe) until then.
                if l.hand_over.is_some() {
                    continue;
                }
                let to = (plan.followed)
                    .saturating_sub(drift)
                    .saturating_sub(p.pictured);
                let by = to.saturating_sub(self.doc.voices.slipped(voice));
                // What the mixer still owes, drained at its rate since the last tick (a gap
                // of over a tenth of a second is a pause or a stall: nothing slipped in it); a
                // new voice owes nothing, its start placed where the slips asked put it.
                let owed = match p.owed {
                    Some((v, last, owed)) if v == voice => {
                        let gap = now.saturating_sub(last);
                        let made = if gap > lag_gap {
                            0.0
                        } else {
                            gap as f64 / slip_every
                        };
                        owed.signum() * (owed.abs() - made).max(0.0)
                    }
                    _ => 0.0,
                };
                let asked = if by.unsigned_abs() >= step {
                    slips.push((voice, by));
                    by as f64
                } else {
                    0.0
                };
                let owed = owed + asked;
                p.owed = Some((voice, now, owed));
                if owed.abs() > lag {
                    behind.push((l.cue, l.run));
                }
                continue;
            }
            let ahead = drift.saturating_sub(plan.followed);
            if ahead.unsigned_abs() < step {
                continue;
            }
            plan.followed = drift;
            fx.late.push((l.run, now, ahead.saturating_neg()));
        }
        for (voice, by) in slips {
            self.doc.voices.slip(voice, by, now, fx);
        }
        for (cue, run) in behind {
            let reason =
                "its display's clock runs further from the audio clock than its sound can follow";
            self.lose_pace_now(cue, run, reason, now, fx);
        }
    }

    /// Run `run`'s picture goes back to the audio clock from `now` though the stage host still
    /// paces it: its plan stays where the engine has it, and a play sent at once tells the
    /// stage host so.
    fn lose_pace_now(
        &mut self,
        cue: CueId,
        run: RunId,
        reason: &str,
        now: SampleTime,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        if let Some(id) = self.eng.pictures.find(doc, run)
            && let Some(p) = (self.eng.pictures.live.get_mut(&id)).and_then(|l| l.paced.as_mut())
        {
            p.lost = true;
        }
        self.pace_lost(cue, run, reason, fx);
        fx.late.push((run, now, 0));
    }

    /// What the stage host said of this doc's pictures on the video clock since the last tick.
    /// A position on the play the engine last sent moves the picture's plan there from its
    /// sample (as a late sound does, `picture_late`: the cue's elapsed time and end follow), and
    /// counts it for its sound to follow (`follow_sound_clocks`); one of an earlier play is
    /// stale and dropped, a loss too (the stage host paces the play sent since afresh). A loss
    /// puts the run on the audio clock from there for good: logged, and told the operator (a
    /// warning, the show plays on), its sound followed by its device's drift from where it and
    /// the picture are. A position further from the engine's than any display's clock takes
    /// it (`PACE_SLACK` and `PACE_MOST_DRIFT` of the play) is not taken: the run goes back to
    /// the audio clock from where the engine has it, and the stage host is told at once.
    pub(super) fn follow_paces(&mut self, now: SampleTime, fx: &mut Effects) {
        let doc = self.doc.id;
        let rate = self.eng.rate;
        let mut lost = Vec::new();
        let mut refused = Vec::new();
        for l in self.eng.pictures.live.values_mut() {
            if l.doc != doc {
                continue;
            }
            let Some(p) = l.paced.as_mut() else {
                continue;
            };
            let Some(news) = p.news.take() else {
                continue;
            };
            let (from, at, into, reason) = match news {
                PaceNews::At { from, at, into } => (from, at, into, None),
                PaceNews::Lost {
                    from,
                    at,
                    into,
                    reason,
                } => (from, at, into, Some(reason)),
            };
            let sent = match &l.now {
                Some(ToStage::Play { at, .. }) => Some(*at),
                _ => None,
            };
            let Some(plan) = l.plan.as_ref() else {
                continue;
            };
            if p.lost
                || sent != Some(from)
                || at < plan.at
                || at > now
                || l.ends.is_some()
                || !matches!(l.motion, Some((Some(_), _)))
            {
                continue;
            }
            let expected = i128::from(plan.into) + i128::from(at - plan.at);
            let reported = i128::from(seconds_to_samples(into, rate));
            let span = (at - plan.at) as f64 / f64::from(rate.get());
            let most = (PACE_SLACK + PACE_MOST_DRIFT * span) * f64::from(rate.get());
            if (expected - reported).unsigned_abs() as f64 > most {
                refused.push((l.cue, l.run));
                continue;
            }
            let frames = i64::try_from(expected - reported).unwrap_or(0);
            if frames != 0 {
                p.pictured = p.pictured.saturating_add(frames);
                fx.late.push((l.run, at, frames));
            }
            if let Some(reason) = reason {
                p.lost = true;
                lost.push((l.cue, l.run, reason));
            }
        }
        for (cue, run, reason) in lost {
            self.pace_lost(cue, run, &reason, fx);
        }
        for (cue, run) in refused {
            let reason = "its stage host gave a place no display's clock could";
            self.lose_pace_now(cue, run, reason, now, fx);
        }
    }

    /// Run `run`'s picture lost its display's clock: from here its plan follows its sound's
    /// device's drift (`follow_sound_clocks`), counted from where the slips left the sound and
    /// the picture together.
    fn pace_lost(&mut self, cue: CueId, run: RunId, reason: &str, fx: &mut Effects) {
        let doc = self.doc.id;
        if let Some(id) = self.eng.pictures.find(doc, run)
            && let Some(l) = self.eng.pictures.live.get_mut(&id)
            && let (Some(plan), Some(p)) = (l.plan.as_mut(), l.paced.as_ref())
        {
            let slipped = (self.doc.voices.playing(run)).map_or(0, |v| self.doc.voices.slipped(v));
            plan.followed = (plan.followed)
                .saturating_sub(p.pictured)
                .saturating_sub(slipped);
        }
        self.log(
            LogLevel::Warn,
            format!("a Video cue on the video clock follows the audio clock: {reason}"),
        );
        fx.notices.push((
            "video_clock_lost",
            format!("the Video cue follows the audio clock from here: {reason}"),
            Some(cue),
        ));
    }

    /// The run `from` of a Video cue goes on as `run`: its sound moved to the device its patch
    /// plays on now (`Action::RelocateVoice`). The picture plays on untouched under the new
    /// id, so what the cue engine asks of that run next finds it. A playing one tells its
    /// length again: the cue engine dropped it for the moved voice to tell, and a Video cue's
    /// length is its picture's to tell.
    pub(super) fn relocate_picture(&mut self, run: RunId, from: RunId, fx: &mut Effects) {
        let doc = self.doc.id;
        if let Some(h) = self.eng.pictures.held_mut(doc, from) {
            h.run = run;
        }
        let Some(id) = self.eng.pictures.find(doc, from) else {
            return;
        };
        let Some(l) = self.eng.pictures.live.get_mut(&id) else {
            return;
        };
        l.run = run;
        let playing = matches!(l.motion, Some((Some(_), _)));
        let rate = self.eng.rate.get();
        let total = (l.plan.as_ref()).and_then(|p| p.total_own(rate).map(|t| plus_late(t, p.late)));
        if let (true, Some(_), Some(frames)) = (playing, l.length, total) {
            let cue = l.cue;
            fx.picture_says(Input::ActionLength { cue, run, frames });
        }
    }

    /// Stops picture `id` from sample `at`, fading out over `frames`, and returns the sample it
    /// is gone on. A playing picture whose action ends before that fade is over (its range's
    /// end, or the end of the pass a devamp stops it at) fades with its sound until then and
    /// is cut there, as its sound is, and its cue ends there too: a picture held on its last
    /// frame would be the action's end drawn on. A stop made by a call that starts pictures, or
    /// while a start waits to show one on its stage, is held with them (`hold_stop`).
    fn stop_picture(&mut self, id: u64, at: SampleTime, frames: SampleTime) -> SampleTime {
        let rate = self.eng.rate.get();
        let mut end = at.saturating_add(frames);
        let mut cut = None;
        let mut shown = true;
        let mut stage = None;
        if let Some(l) = self.eng.pictures.live.get_mut(&id) {
            stage = l.stage();
            let playing = matches!(l.motion, Some((Some(_), _)));
            // Its plan's end on the engine's clock; none while it loops for ever or holds its
            // last frame (hold at end with no devamp to stop it).
            let plan_end = (l.plan.as_ref())
                .filter(|_| playing && l.length.is_some())
                .and_then(|p| {
                    let total = p.total_own(rate)?;
                    Some(p.at.saturating_add(total.saturating_sub(p.into)))
                });
            if let Some(plan_end) = plan_end
                && at < plan_end
                && plan_end < end
            {
                (end, cut) = (plan_end, Some(plan_end));
            }
            // A start still waiting for its open has drawn nothing: its stop is never held.
            shown = l.wait.take().is_none();
            if l.ends.is_some_and(|e| e <= end) {
                return end;
            }
            l.ends = Some(end);
        }
        let stop = ToStage::Stop {
            picture: id,
            at,
            fade: frames,
            cut,
        };
        // Stopped by a GO that starts other pictures: it leaves the stage after they play (a
        // new stage host is sent the stop only once it went, as it went).
        if !shown || !self.hold_stop(&stop, stage) {
            if let Some(l) = self.eng.pictures.live.get_mut(&id) {
                l.stop = Some(stop.clone());
            }
            self.eng.picture(stop);
        }
        end
    }

    /// A picture that cannot be loaded: the cue breaks, as a stream that cannot be opened does
    /// (`started`: at its start, so it was only skipped).
    fn picture_refused(
        &mut self,
        cue: CueId,
        run: RunId,
        why: &str,
        started: bool,
        fx: &mut Effects,
    ) {
        fx.notices.push((
            "video_unplayable",
            format!("the Video cue's picture cannot be shown: {why}"),
            Some(cue),
        ));
        let reason = BrokenReason::DecodeFailed;
        fx.feedback.push(if started {
            Input::StartFailed { cue, run, reason }
        } else {
            Input::ActionFailed { cue, run, reason }
        });
    }

    /// The pictures of cues whose action is over (`StateChanged` to idle, loaded, post-wait or
    /// broken) go on that sample, unless a stop with a fade already takes them.
    pub(super) fn end_pictures(&mut self, actions: &[Action]) {
        if self.eng.pictures.held.is_empty() && self.eng.pictures.live.is_empty() {
            return;
        }
        for action in actions {
            let Action::StateChanged { cue, state, at } = *action else {
                continue;
            };
            // A cue its sound's device left (shown paused, owning nothing) loses its picture
            // too, as an Audio cue on that device stops.
            let lost = state == CueState::Paused
                && self.eng.place() == Place::Show
                && self.doc.model.engine().is_lost(cue);
            if !lost
                && !matches!(
                    state,
                    CueState::Idle | CueState::PostWaiting | CueState::Broken
                )
            {
                continue;
            }
            let doc = self.doc.id;
            self.eng
                .pictures
                .held
                .retain(|h| !(lost && h.doc == doc && h.cue == cue));
            // The run the cue has now, if its action is under way again.
            let over = matches!(
                self.side_state(cue),
                CueState::Idle | CueState::PostWaiting | CueState::Broken
            );
            let current = self.side_run_of(cue).filter(|_| !over);
            let ids: Vec<u64> = self
                .eng
                .pictures
                .live
                .iter()
                .filter(|(_, l)| l.doc == doc && l.cue == cue && l.ends.is_none())
                // Not the picture of a run the cue started since (a GO in its panic fade).
                .filter(|(_, l)| lost || current != Some(l.run))
                // A preview's picture is no part of the show run that ended: it ends on its own
                // length or its Stop Preview.
                .filter(|(_, l)| l.run.0 < PREVIEW_RUN_BASE)
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                let _ = self.stop_picture(id, at, 0);
            }
        }
    }

    /// Pictures of this doc the stage host reported failed: each breaks its cue, with a
    /// notice, and nothing else (#643: a decode failure mid-show stops only that cue). What each
    /// is to do, for the caller to carry out in turn.
    pub(super) fn picture_failures(&mut self) -> Vec<Effects> {
        let doc = self.doc.id;
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.eng.pictures.failed)
            .into_iter()
            .partition(|(d, ..)| *d == doc);
        self.eng.pictures.failed = others;
        let mut failures = Vec::new();
        for (_, cue, run, reason, waited) in mine {
            self.log(
                LogLevel::Warn,
                format!("a Video cue's picture failed: {reason}"),
            );
            let mut fx = Effects::default();
            fx.notices.push((
                "video_decode_failed",
                format!("the Video cue's picture failed: {reason}"),
                Some(cue),
            ));
            // A start that waited for its open showed and sounded nothing: only skipped.
            let reason = BrokenReason::DecodeFailed;
            fx.feedback.push(if waited {
                Input::StartFailed { cue, run, reason }
            } else {
                Input::ActionFailed { cue, run, reason }
            });
            failures.push(fx);
        }
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice(index: u32, start: u64, frames: u64, plays: Passes) -> Slice {
        Slice {
            index,
            start,
            frames,
            plays,
        }
    }

    fn plan_at(at: SampleTime, into: SampleTime) -> RunPlan {
        RunPlan {
            top: Vec::new(),
            table: Vec::new(),
            at,
            into,
            late: 0,
            followed: 0,
            passes: Vec::new(),
            speed: Speed::ONE,
            fades: PictureFades::NONE,
            devamp: None,
            planned: None,
            warp: None,
        }
    }

    /// A move of the plan dated before the sample it was last moved on (an underrun ending in
    /// the block after a drift step dated a lookahead ahead) is counted back from there: the
    /// plan stands where it was at that sample less what the sound missed, never on by the
    /// difference. Moving it the other way (a sound early) puts it on.
    #[test]
    fn a_shift_dated_before_the_last_one_counts_back_from_it() {
        // Moved on sample 1 000, 500 into the table (a drift step dated `now`).
        let mut plan = plan_at(1_000, 500);
        // The sound missed 10 frames, reported on sample 936 (rendered, a block before).
        assert_eq!(plan.shift(936, 10), 426);
        assert_eq!((plan.at, plan.late), (936, 10));
        // From there on as the clock goes; a sound 4 frames early puts it on by 4.
        assert_eq!(plan.shift(1_036, -4), 530);
        assert_eq!((plan.at, plan.late), (1_036, 6));
        // Never before the table's top.
        assert_eq!(plan.shift(0, 0), 0);
    }

    /// A seek's file time is counted through the plan: into a pass, the first play of a pass that
    /// repeats, the nearest trim for a point before the plan or in a gap, the end of the last
    /// pass's first play past it, and one play into a loop that never ends.
    #[test]
    fn a_file_time_is_placed_in_the_plan_at_its_first_play() {
        let pass = |from, length, plays| PlanPass {
            from,
            length,
            plays,
            speed: 1.0,
        };
        // 1..3 twice, a gap, 5..6 once.
        let plan = [pass(1.0, 2.0, 2), pass(5.0, 1.0, 1)];
        assert_eq!(
            action_at(&plan, 0.2),
            0.0,
            "before the first pass: its start"
        );
        assert_eq!(action_at(&plan, 1.5), 0.5);
        assert_eq!(
            action_at(&plan, 2.9),
            1.9,
            "the first play of a repeated pass"
        );
        assert_eq!(
            action_at(&plan, 4.0),
            4.0,
            "in the gap: the next pass's start"
        );
        assert_eq!(action_at(&plan, 5.25), 4.25);
        assert_eq!(
            action_at(&plan, 9.0),
            5.0,
            "past the end: the last pass played once"
        );
        let twice = [pass(1.0, 2.0, 2)];
        assert_eq!(
            action_at(&twice, 9.0),
            2.0,
            "past the end: the end of the first play, the other to come"
        );
        let endless = [pass(0.0, 2.0, 0), pass(2.0, 1.0, 1)];
        assert_eq!(action_at(&endless, 1.0), 1.0);
        assert_eq!(
            action_at(&endless, 2.5),
            2.0,
            "past a loop that never ends: after one play"
        );
        assert_eq!(action_at(&[], 3.0), 0.0, "no plan");
    }

    /// A devamp leaves the loop at the end of the pass under way: the loop's entry keeps the
    /// passes played so far plus this one, the slices after it follow; with `stop` nothing
    /// follows. A loop split by a start part way in (its rest of a pass, then its passes) is
    /// left at the end of whichever play is under way, its later entry dropped.
    #[test]
    fn a_devamp_cuts_the_loop_after_the_pass_under_way() {
        let table = [
            slice(0, 0, 10, Passes::Times(1)),
            slice(1, 10, 20, Passes::Infinite),
            slice(2, 30, 5, Passes::Times(1)),
        ];
        // 10 + 2 passes + 5 into the third: leaves after the third pass, at 70.
        let (t, leaves) = devamped(&table, 55, false).unwrap();
        assert_eq!(leaves, 70);
        assert_eq!(t[1].plays, Passes::Times(3));
        assert_eq!(t[2], table[2]);
        let (t, leaves) = devamped(&table, 55, true).unwrap();
        assert_eq!((t.len(), leaves), (2, 70));
        // In the bridge before the loop: it ends there, the loop still to come.
        let (t, leaves) = devamped(&table, 3, false).unwrap();
        assert_eq!(leaves, 10);
        assert_eq!(t[0].plays, Passes::Times(1));
        assert_eq!(t[1], table[1], "the loop after it is kept");
        // A start inside the loop split it: devamped in that first part, the rest is dropped.
        let split = [
            slice(1, 15, 15, Passes::Times(1)),
            slice(1, 10, 20, Passes::Infinite),
            slice(2, 30, 5, Passes::Times(1)),
        ];
        let (t, leaves) = devamped(&split, 4, false).unwrap();
        assert_eq!(leaves, 15);
        assert_eq!(t, vec![split[0], split[2]]);
        // Past the end of a finite table there is nothing to leave.
        let finite = [slice(0, 0, 10, Passes::Times(2))];
        assert!(devamped(&finite, 20, false).is_none());
        assert!(devamped(&[], 0, false).is_none());
    }

    /// Only a slice that loops is left by a devamp, in any pass of it, its last included.
    #[test]
    fn a_picture_devamp_needs_a_slice_that_loops() {
        let rate = std::num::NonZeroU32::new(100).unwrap();
        let table = [
            slice(0, 0, 10, Passes::Times(1)),
            slice(1, 10, 20, Passes::Times(2)),
            slice(2, 30, 5, Passes::Times(1)),
        ];
        let loops = [
            (0, false),
            (9, false),
            (10, true),
            (49, true),
            (50, false),
            (55, false),
        ];
        for (point, want) in loops {
            assert_eq!(loops_at(&table, point, None, rate), want, "at {point}");
        }
    }

    /// A slice edit taking over a movie run's plan part way through (Q886): what was played to
    /// the point stays as it was, the pass under way is one pass across the point, and the new
    /// plan follows from there; a devamp under way still leaves at the end of its pass.
    #[test]
    fn an_edited_table_keeps_what_was_played_and_follows_the_new_plan_from_the_point() {
        let rate = std::num::NonZeroU32::new(100).unwrap();
        let once = Passes::Times(1);
        let looping = [slice(0, 0, 100, Passes::Infinite), slice(1, 100, 100, once)];
        // The loop's marker removed in its third pass: two passes, then on forward from 0 to
        // 200 as one pass (the third), and nothing after.
        let merged = [slice(0, 0, 200, once)];
        let t = edited_table((&looping, &[], false), 250, None, &merged, rate).unwrap();
        assert_eq!(
            t,
            vec![slice(0, 0, 100, Passes::Times(2)), slice(0, 0, 200, once)]
        );
        assert_eq!(total_frames(&t), Some(400));
        // A marker added after the loop while a devamp leaves it at the end of the third pass
        // (table frame 300): the pass plays out, then the new slices after it; with a stop,
        // nothing after it.
        let marked = [
            slice(0, 0, 100, Passes::Infinite),
            slice(1, 100, 50, once),
            slice(2, 150, 50, once),
        ];
        let t = edited_table((&looping, &[300], false), 250, None, &marked, rate).unwrap();
        assert_eq!(
            t,
            vec![
                slice(0, 0, 100, Passes::Times(2)),
                slice(0, 0, 100, once),
                slice(1, 100, 50, once),
                slice(2, 150, 50, once),
            ]
        );
        let t = edited_table((&looping, &[300], true), 250, None, &marked, rate).unwrap();
        assert_eq!(total_frames(&t), Some(300));
        // At the very start nothing was played: the new plan from the point.
        let t = edited_table((&looping, &[], false), 0, None, &merged, rate).unwrap();
        assert_eq!(t, vec![slice(0, 0, 200, once)]);
        // Past the end of what plays there is nothing to follow.
        let short = [slice(0, 0, 50, once)];
        assert_eq!(
            edited_table((&looping, &[], false), 280, None, &short, rate),
            None
        );
        // A table longer than the stage host takes is not followed: the last of the most slices
        // a table has, in its first pass, set to play three times instead of twice.
        let many: Vec<Slice> = (0..MAX_PLAN_PASSES as u32)
            .map(|i| slice(i, u64::from(i) * 10, 10, Passes::Times(2)))
            .collect();
        let mut more = many.clone();
        if let Some(last) = more.last_mut() {
            last.plays = Passes::Times(3);
        }
        let point = (MAX_PLAN_PASSES as u64 - 1) * 20 + 5;
        assert_eq!(
            edited_table((&many, &[], false), point, None, &more, rate),
            None
        );
        // Set to once instead: the pass under way is its last, and the table fits.
        if let Some(last) = more.last_mut() {
            last.plays = once;
        }
        let t = edited_table((&many, &[], false), point, None, &more, rate).unwrap();
        assert_eq!(t.len(), MAX_PLAN_PASSES);
        assert_eq!(t.last(), Some(&slice(255, 2550, 10, once)));
    }

    /// A slice edit while a devamp is under way (Q886): the table the picture plays leaves the
    /// loop at the end of the pass under way, while the plan from the top a resume falls back
    /// on keeps the loop (a resume drops a pending devamp, which the cue engine asks again).
    #[test]
    fn a_devamp_under_way_is_cut_into_the_edited_table_but_not_its_plan_from_the_top() {
        let rate = std::num::NonZeroU32::new(100).unwrap();
        let once = Passes::Times(1);
        let looping = [slice(0, 0, 100, Passes::Infinite), slice(1, 100, 100, once)];
        let marked = [
            slice(0, 0, 100, Passes::Infinite),
            slice(1, 100, 50, once),
            slice(2, 150, 50, once),
        ];
        // In the loop's third pass, the devamp leaving it at that pass's end (table frame 300).
        let edit = (250, None, marked.as_slice(), rate);
        let (top, table) = edited_plans(&looping, Some((300, false)), edit).unwrap();
        assert_eq!(
            table,
            vec![
                slice(0, 0, 100, Passes::Times(2)),
                slice(0, 0, 100, once),
                slice(1, 100, 50, once),
                slice(2, 150, 50, once),
            ]
        );
        assert_eq!(
            top,
            vec![
                slice(0, 0, 100, Passes::Times(2)),
                slice(0, 0, 100, once),
                slice(0, 0, 100, Passes::Infinite),
                slice(1, 100, 50, once),
                slice(2, 150, 50, once),
            ]
        );
        // With no devamp under way both are the same.
        let (top, table) = edited_plans(&looping, None, edit).unwrap();
        assert_eq!(top, table);
        assert_eq!(total_frames(&table), None);
    }

    #[test]
    fn played_part_and_pass_end_follow_the_passes_of_a_table() {
        let table = [
            slice(0, 0, 100, Passes::Times(3)),
            slice(1, 100, 50, Passes::Times(1)),
        ];
        assert_eq!(played_part(&table, 0), vec![]);
        assert_eq!(
            played_part(&table, 250),
            vec![
                slice(0, 0, 100, Passes::Times(2)),
                slice(0, 0, 50, Passes::Times(1))
            ]
        );
        assert_eq!(
            played_part(&table, 320),
            vec![table[0], slice(1, 100, 20, Passes::Times(1))]
        );
        assert_eq!(played_part(&table, 900), table.to_vec());
        assert_eq!(to_pass_end(&table, 250), Some(50));
        assert_eq!(to_pass_end(&table, 300), Some(50));
        assert_eq!(to_pass_end(&table, 350), None);
    }
}
