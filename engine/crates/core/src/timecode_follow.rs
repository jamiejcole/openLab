// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue list following incoming timecode (TRG-04; QLab 5 manual pp. 129, 134-135, 167): the
//! clock it reads, and which of its cues start, pause, stop or resume as the code runs, jumps,
//! drops out and returns. Pure: readings and the audio clock's sample come in, decisions go
//! out; the binary reads LTC or MTC into [`TimecodeReading`]s and carries the decisions out.
//!
//! **Lock.** A reading names a frame (an index at the list's labels) and the sample of the
//! audio clock it began on. Readings of consecutive frames about a frame apart lock the clock
//! after [`LOCK_FRAMES`] (LTC) or [`MTC_LOCK_FRAMES`] (MTC, whose readings come whole frames at
//! a time); from then on the clock runs on the audio clock between readings, each reading
//! pulling it gently towards itself, so the time read between frames is smooth. A reading
//! more than a frame and a half off the clock is not followed; [`JUMP_FRAMES`] consecutive such
//! readings are a jump. No reading that agrees for [`LOSS_FRAMES`] frames of what the source
//! has delivered is a dropout, and neither for that and [`STALL_SECONDS`] more of the audio
//! clock (a source that stopped delivering at all).
//!
//! **A pass.** From the lock until the code stops, each cue's trigger is taken once (as the
//! list stood at the lock: a trigger set while code runs counts from the next start, manual
//! p. 129). A cue starts when the clock reaches its frame, at most once per pass through it,
//! late by at most the time to the next wake and then from where it would be by then, so its
//! sound lines up with the code. The code's run is counted from its first frame, not from the
//! lock or jump a few frames later: cues from that frame on start as the clock reaches them,
//! and the list's on-start choice decides, measured from that frame, which cues before it
//! start (at the lock and after a jump forward), each from where it would be; a jump back
//! re-arms the cues from the frame it landed on and stops none. A cue already active (playing,
//! paused, started by another) is never started again, as a start would be its second
//! trigger: the pass takes it as its own. The day runs from 0:00:00:00 to its last frame: a
//! trigger is earlier or later than the code by its time of day, and a lookback stops at
//! 0:00:00:00. Code that runs on through midnight starts a new day: the old day's last cues
//! start, then every cue is armed again from 0:00:00:00. A dropout freewheels: the
//! clock runs on for the list's freewheel time, and code that returns within it changes
//! nothing; once it has passed, the cues the pass started are paused, stopped or left as the
//! on-stop choice says, and the list waits. Code that returns resumes the cues it paused when
//! it returns where they stood (from the frame the code stopped at to where the freewheel had
//! run, within [`RESUME_FRAMES`]), and otherwise stops them so the on-start choice decides
//! again.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    CueId, CueList, CueListId, SampleTime, TimecodeFormat, TimecodeStart, TimecodeStop,
    TimecodeSync,
};

/// Consecutive LTC frames that lock the clock.
pub const LOCK_FRAMES: u32 = 5;
/// Consecutive MTC frame readings that lock it.
pub const MTC_LOCK_FRAMES: u32 = 2;
/// Consecutive readings off the clock that are a jump.
pub const JUMP_FRAMES: u32 = 2;
/// Frames without a reading that agrees that are a dropout.
pub const LOSS_FRAMES: f64 = 3.0;
/// How far behind the audio clock a source's delivery may run before its silence is a dropout
/// whatever it delivered: more than an input's largest callback twice over.
pub const STALL_SECONDS: f64 = 0.25;
/// A paused cue is resumed when the code returns within this many frames of where it stood.
pub const RESUME_FRAMES: f64 = 2.0;
/// How far a reading may be from the clock and still agree, frames.
const AGREE_FRAMES: f64 = 1.5;
/// Code that comes back this close to where it last was has stalled there (a stutter, a dropout), and
/// a trigger that fired less than [`REPEAT_SECONDS`] ago does not fire again as it runs on: a GO or
/// a message already sent is not sent twice. Code that lands this little further on has run over the
/// frames between, so what is due on them fires, cue or list. Code that comes back anywhere else was moved there (a
/// rewind, a loop) and fires everything it reaches.
const STALL_FRAMES: f64 = 10.0;
const REPEAT_SECONDS: f64 = 2.0;
/// How much of its difference from the clock each agreeing reading pulls the clock by.
const PULL: f64 = 0.1;

/// One reading of incoming code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimecodeReading {
    /// The frame now beginning, as an index at the list's labels.
    pub frame: u32,
    /// The audio clock's sample it began on.
    pub at: SampleTime,
    /// The stream's frame length, samples of the audio clock.
    pub frame_samples: f64,
    /// The stream's labels: 24, 25 or 30 frames a second and the drop-frame flag, when the
    /// stream says (`None`: not told).
    pub stream: Option<(u32, bool)>,
    /// The stream says it moved here (an MTC full frame): followed at once.
    pub jump: bool,
    /// Frames the code took to arrive: the reading names the frame `frame - ahead` (an LTC
    /// word the one before, an MTC set of quarter frames the frame its set began), so the
    /// code has been running since then.
    pub ahead: u32,
}

/// What the list is doing with its code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FollowState {
    /// No code, or not locked yet.
    Waiting,
    /// Locked and running.
    Running,
    /// The code dropped out; the clock runs on until `until` (a sample of the audio clock).
    Freewheel { until: SampleTime },
}

/// What a step decided, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FollowAction {
    /// Start the cue `offset` seconds into its timeline (0: from its top).
    Start {
        cue: CueId,
        offset: f64,
    },
    /// Start the list itself: its own trigger's frame has come.
    StartList {
        list: CueListId,
    },
    Pause {
        cue: CueId,
    },
    Stop {
        cue: CueId,
    },
    Resume {
        cue: CueId,
    },
}

/// Where the cues stand, as the binary knows it.
pub trait FollowCues {
    /// The cue's sequence span, seconds (pre-wait and action through its chain); `None`
    /// when unknown or endless.
    fn span(&self, cue: CueId) -> Option<f64>;
    /// Whether it is active (pre-waiting, running, post-waiting, fading, paused).
    fn active(&self, cue: CueId) -> bool;
    /// Whether it is paused.
    fn paused(&self, cue: CueId) -> bool;
}

#[derive(Clone, Debug)]
enum Clock {
    Waiting,
    Locking {
        /// The frame the run of readings began on.
        first: u32,
        last: TimecodeReading,
        count: u32,
    },
    Running {
        /// The clock's frame at sample `at`, and its frame length.
        frame: f64,
        at: SampleTime,
        frame_samples: f64,
        /// The last reading that agreed.
        agreed: SampleTime,
        /// Readings off the clock in a row: the first's frame, the last, how many.
        off: Option<(u32, TimecodeReading, u32)>,
    },
}

/// A pass of running code: from the lock until the freewheel after a dropout ends. Frames are
/// of the day, 0 to its last.
#[derive(Clone, Debug, Default)]
struct Pass {
    /// Each enabled trigger of the list at the lock: frame and cue, in frame order.
    triggers: Vec<(f64, CueId)>,
    fired: BTreeSet<CueId>,
    /// Cues the pass started (or found already active at their trigger).
    started: BTreeSet<CueId>,
    /// The furthest frame the clock has reached since the lock, the last jump or midnight.
    reached: f64,
    /// Begun while held: the code runs, and no cue of it has been judged yet.
    unjudged: bool,
    freewheel: Option<SampleTime>,
    /// Frames a day.
    day: f64,
    /// The list's own trigger, while it is on: its frame and the list. It fires as the code runs
    /// over the frame, and only then: the on-start choice says from where a cue whose time has
    /// gone would be playing, which a GO has no such thing as.
    list: Option<(f64, CueListId)>,
    list_fired: bool,
}

impl Pass {
    /// The clock has run from `self.reached` on to `u`, frames from the start of the day it
    /// reached them in (past the day's end when it ran through midnight): the cues on the way
    /// start, and past midnight a new day begins with every cue armed again.
    fn run_to(
        &mut self,
        u: f64,
        fps: f64,
        members: &mut Members<'_>,
        cues: &impl FollowCues,
        out: &mut Vec<FollowAction>,
    ) {
        reach(self, u, fps, members, cues, out);
        if u >= self.day {
            self.fired.clear();
            self.list_fired = false;
            self.reached = 0.0;
            let p = (u - self.day).min(self.day - 1.0);
            reach(self, p, fps, members, cues, out);
        }
    }
}

/// `d` frames, wrapped to the nearest way round a day of `day`.
fn nearest(d: f64, day: f64) -> f64 {
    d - day * (d / day).round()
}

/// One list's follower.
#[derive(Clone, Debug)]
pub struct TimecodeFollower {
    lock_frames: u32,
    /// Frames a day at the list's labels.
    day: u32,
    clock: Clock,
    pass: Option<Pass>,
    /// Cues the code's stop paused, and the frames the code stopped at and the clock had
    /// freewheeled to when they paused.
    paused: BTreeMap<CueId, (f64, f64)>,
    /// The labels the stream last said it has.
    stream: Option<(u32, bool)>,
    /// Where the code last was.
    last_code: Option<f64>,
    /// The furthest frame the last pass reached.
    left: Option<f64>,
    /// When each trigger last fired, the list's own as `None`, while that was less than
    /// [`REPEAT_SECONDS`] ago and the code has not been moved since.
    due: BTreeMap<Option<CueId>, SampleTime>,
    /// Switched off (Override Controls): the clock follows the code and no cue is judged.
    held: bool,
    /// The code ran held, and the pass has not caught up with it.
    behind: bool,
    /// The dropout under way began while held: it runs no on-stop.
    unseen_stop: bool,
    /// The earliest frame the code was moved to since the pass was last caught up; a stall
    /// ([`STALL_FRAMES`]) is no move.
    landing: Option<f64>,
    /// How far the code has run while held, as a pass that judged it would have reached.
    trail: Option<f64>,
    /// When the source last delivered code it could not date yet ([`Self::note_undated`]).
    undated: Option<SampleTime>,
}

impl TimecodeFollower {
    /// A follower of LTC (`mtc` false) or MTC.
    pub fn new(mtc: bool) -> Self {
        Self {
            lock_frames: if mtc { MTC_LOCK_FRAMES } else { LOCK_FRAMES },
            day: TimecodeFormat::default().labels().frames_per_day(),
            clock: Clock::Waiting,
            pass: None,
            paused: BTreeMap::new(),
            stream: None,
            last_code: None,
            left: None,
            due: BTreeMap::new(),
            held: false,
            behind: false,
            unseen_stop: false,
            landing: None,
            trail: None,
            undated: None,
        }
    }

    /// Holds the cues off the code, or lets them see it again. Held, [`Self::step`] decides
    /// nothing. Released with the code never stopped, what the pass has taken is kept: the
    /// cues the code passed meanwhile follow the on-start choice, once, and none taken before
    /// fires again; the list's own trigger, which only code running over it fires, does not for a
    /// frame passed meanwhile. Once the code has stopped, the next code is a new pass, as never held.
    pub fn set_held(&mut self, held: bool) {
        self.held = held;
    }

    /// The source delivered at `now`, but what it carries can only be dated, and read here, a
    /// little later: until then that delivery is no dropout. The caller holds nothing for long,
    /// and what it then hands over says whether the code ran on.
    pub fn note_undated(&mut self, now: SampleTime) {
        self.undated = Some(now);
    }

    /// What it is doing at `now`.
    pub fn state(&self) -> FollowState {
        match (&self.pass, &self.clock) {
            (
                Some(Pass {
                    freewheel: Some(until),
                    ..
                }),
                _,
            ) => FollowState::Freewheel { until: *until },
            (Some(_), Clock::Running { .. }) => FollowState::Running,
            _ => FollowState::Waiting,
        }
    }

    /// The frame of the day the clock reads at `now` (with its fraction), while a pass runs.
    pub fn position(&self, now: SampleTime) -> Option<f64> {
        self.pass.as_ref()?;
        Some(self.clock_at(now)?.rem_euclid(f64::from(self.day.max(1))))
    }

    /// The running clock's frame at `now`, unwrapped (past the day's end after midnight).
    fn clock_at(&self, now: SampleTime) -> Option<f64> {
        match &self.clock {
            Clock::Running {
                frame,
                at,
                frame_samples,
                ..
            } => Some(frame + (now as f64 - *at as f64) / frame_samples.max(1.0)),
            _ => None,
        }
    }

    /// The labels the stream last said it has: frames a second and drop-frame.
    pub fn stream(&self) -> Option<(u32, bool)> {
        self.stream
    }

    /// Whether the stream says it has other labels than `format`'s.
    pub fn mismatch(&self, format: TimecodeFormat) -> bool {
        self.stream
            .is_some_and(|(n, df)| TimecodeFormat::of_stream(n, df) != Some(format))
    }

    /// Takes `readings` (oldest first) and works out what the list does at `now`. `heard`: the
    /// audio clock's sample up to which the source has delivered what it carries (an input
    /// comes a callback at a time; `now` for MIDI), so a frame still on its way is no dropout.
    pub fn step(
        &mut self,
        list: &CueList,
        readings: &[TimecodeReading],
        now: SampleTime,
        heard: SampleTime,
        sample_rate: u32,
        cues: &impl FollowCues,
    ) -> Vec<FollowAction> {
        let mut out = self.decide(list, readings, now, heard, sample_rate, cues);
        let wait = REPEAT_SECONDS * f64::from(sample_rate.max(1));
        self.due
            .retain(|_, at| *at <= now && ((now - *at) as f64) < wait);
        out.retain(|a| match a {
            FollowAction::Start { cue, .. } => *self.due.entry(Some(*cue)).or_insert(now) == now,
            FollowAction::StartList { .. } => *self.due.entry(None).or_insert(now) == now,
            // Stopped by the code, it is the code's to start again.
            FollowAction::Stop { cue } => {
                self.due.remove(&Some(*cue));
                true
            }
            _ => true,
        });
        out
    }

    fn decide(
        &mut self,
        list: &CueList,
        readings: &[TimecodeReading],
        now: SampleTime,
        heard: SampleTime,
        sample_rate: u32,
        cues: &impl FollowCues,
    ) -> Vec<FollowAction> {
        let sync = &list.timecode;
        self.day = sync.format.labels().frames_per_day().max(1);
        let mut members = Members::of(list);
        let mut out = Vec::new();
        // The frame the code's run began on, when it locked or jumped in these readings.
        let mut began = None;
        // The same, when it was moved there and had not just stalled.
        let mut moved = None;
        for r in readings {
            if r.stream.is_some() {
                self.stream = r.stream;
            }
            let landed = self.read(*r);
            let day = f64::from(self.day);
            let stalled = |to: u32| {
                (self.last_code)
                    .is_some_and(|last| nearest(f64::from(to) - last, day).abs() <= STALL_FRAMES)
            };
            if let Some(to) = landed.filter(|to| !stalled(*to)) {
                self.due.clear();
                moved = Some(to);
            }
            if let Clock::Running { frame, agreed, .. } = &self.clock
                && *agreed == r.at
            {
                self.last_code = Some(*frame);
            }
            began = landed.or(began);
        }
        let Some(raw) = self.clock_at(now) else {
            return out;
        };
        let lost = self.lost_since(now, heard, sample_rate).is_some();
        if self.held || (self.unseen_stop && lost) {
            self.trail(began, raw);
            self.hold(sync.freewheel, moved, now, heard, sample_rate);
            return out;
        }
        self.trail = None;
        if std::mem::take(&mut self.behind) {
            if self.pass.as_ref().is_some_and(|p| !p.unjudged) {
                began = None;
                self.catch_up(list, moved, raw, sample_rate, cues, &mut out);
            } else {
                // Nothing of this code is judged: it begins here, as it would have. What it
                // ran over while held is not between here and where the last pass ended.
                if self.pass.take().is_some() {
                    self.left = None;
                }
                self.landing = None;
                self.unseen_stop = false;
            }
        }
        if self.pass.is_none() {
            let first = began.map_or(raw, f64::from);
            self.begin(list, first, raw, sample_rate, cues, &mut out);
            return out;
        }
        let fps = self.fps(sample_rate);
        let Some(pass) = self.pass.as_mut() else {
            return out;
        };
        let p = raw.rem_euclid(pass.day);
        if let Some(landing) = began.map(f64::from) {
            if landing < pass.reached {
                // Back: the cues from the new time on may start again; none is stopped.
                pass.fired
                    .retain(|cue| (pass.triggers.iter()).any(|&(f, c)| c == *cue && f < landing));
                pass.list_fired &= pass.list.is_some_and(|(f, _)| f < landing);
                pass.reached = landing;
            } else if landing - pass.reached > STALL_FRAMES {
                on_start(pass, sync, landing, p, fps, &mut members, cues, &mut out);
                pass.reached = landing;
            }
            reach(pass, p, fps, &mut members, cues, &mut out);
        } else if p < pass.reached - pass.day / 2.0 {
            // On through midnight: the day's frames are counted on from its end.
            pass.run_to(p + pass.day, fps, &mut members, cues, &mut out);
        } else {
            reach(pass, p, fps, &mut members, cues, &mut out);
        }
        // A dropout: freewheel, then the on-stop choice.
        let Some(lost_at) = self.lost_since(now, heard, sample_rate) else {
            if let Some(pass) = self.pass.as_mut() {
                pass.freewheel = None;
            }
            return out;
        };
        let Some(pass) = self.pass.as_mut() else {
            return out;
        };
        let until = *pass
            .freewheel
            .get_or_insert_with(|| freewheel_end(lost_at, sync.freewheel, sample_rate));
        if now >= until {
            self.end(sync.on_stop, raw, cues, &mut out);
        }
        out
    }

    /// Since which sample the running code has been lost, if it has.
    fn lost_since(&self, now: SampleTime, heard: SampleTime, sample_rate: u32) -> Option<f64> {
        let Clock::Running { agreed, .. } = self.clock else {
            return None;
        };
        let frame_samples = f64::from(sample_rate.max(1)) / self.fps(sample_rate);
        let gap = LOSS_FRAMES * frame_samples;
        let stall = STALL_SECONDS * f64::from(sample_rate.max(1));
        let undated = self.undated.filter(|at| *at <= now).unwrap_or(0);
        let since = |t: SampleTime| t as f64 - agreed.max(undated) as f64;
        (since(heard.min(now)) > gap || since(now) > gap + stall).then_some(agreed as f64 + gap)
    }

    /// The code ran on while held, to frame `raw`, having locked or jumped at `began`: how far a pass
    /// that judged it would have come (as [`Self::decide`] and [`reach`] move `Pass::reached`).
    fn trail(&mut self, began: Option<u32>, raw: f64) {
        let day = f64::from(self.day.max(1));
        let p = raw.rem_euclid(day);
        let judged = self.pass.as_ref().filter(|pass| !pass.unjudged);
        let Some(mut reached) = self.trail.or(judged.map(|pass| pass.reached)) else {
            self.trail = Some(p);
            return;
        };
        match began.map(f64::from) {
            Some(to) if to < reached || to - reached > STALL_FRAMES => reached = to,
            None if p < reached - day / 2.0 => reached = p,
            _ => {}
        }
        self.trail = Some(reached.max(p));
    }

    /// A step while held: the pass stands as it was, its cues' record with it. A dropout is
    /// shown as one; a stop ends the pass and the clock, and runs no on-stop choice.
    fn hold(
        &mut self,
        freewheel: f64,
        moved: Option<u32>,
        now: SampleTime,
        heard: SampleTime,
        sample_rate: u32,
    ) {
        self.behind = true;
        if let Some(frame) = moved.map(f64::from) {
            self.landing = Some(self.landing.map_or(frame, |l| l.min(frame)));
        }
        let lost_at = self.lost_since(now, heard, sample_rate);
        let day = f64::from(self.day.max(1));
        let pass = self.pass.get_or_insert_with(|| Pass {
            day,
            unjudged: true,
            ..Pass::default()
        });
        let Some(lost_at) = lost_at else {
            pass.freewheel = None;
            self.unseen_stop = false;
            return;
        };
        if pass.freewheel.is_none() {
            self.unseen_stop = true;
        }
        let until = *pass
            .freewheel
            .get_or_insert_with(|| freewheel_end(lost_at, freewheel, sample_rate));
        if now >= until {
            self.pass = None;
            self.unseen_stop = false;
            self.landing = None;
            self.left = self.trail.take();
            self.clock = Clock::Waiting;
        }
    }

    /// Released, with the code at frame `raw` and never stopped since the pass last judged:
    /// the pass keeps what it took; code further back re-arms the cues from there, and the
    /// cues the code passed while held follow the on-start choice.
    fn catch_up(
        &mut self,
        list: &CueList,
        moved: Option<u32>,
        raw: f64,
        sample_rate: u32,
        cues: &impl FollowCues,
        out: &mut Vec<FollowAction>,
    ) {
        self.unseen_stop = false;
        let landing = (moved.map(f64::from).into_iter())
            .chain(self.landing.take())
            .reduce(f64::min);
        let fps = self.fps(sample_rate);
        let Some(pass) = self.pass.as_mut() else {
            return;
        };
        pass.freewheel = None;
        let p = raw.rem_euclid(pass.day);
        // The frame up to which the cues have been judged.
        let floor = match landing {
            Some(l) if l < pass.reached => {
                pass.fired
                    .retain(|cue| (pass.triggers.iter()).any(|&(f, c)| c == *cue && f < l));
                pass.list_fired &= pass.list.is_some_and(|(f, _)| f < l);
                l
            }
            None if p < pass.reached - pass.day / 2.0 => {
                pass.fired.clear();
                pass.list_fired = false;
                0.0
            }
            _ => pass.reached,
        };
        let judged: Vec<CueId> = (pass.triggers.iter())
            .filter(|&&(f, _)| f < floor)
            .map(|&(_, cue)| cue)
            .collect();
        pass.fired.extend(judged);
        let mut members = Members::of(list);
        on_start(pass, &list.timecode, p, p, fps, &mut members, cues, out);
        pass.reached = p;
        reach(pass, p, fps, &mut members, cues, out);
    }

    /// Frames a second of the code, as the clock measures it.
    fn fps(&self, sample_rate: u32) -> f64 {
        let frame_samples = match &self.clock {
            Clock::Running { frame_samples, .. } => *frame_samples,
            Clock::Locking { last, .. } => last.frame_samples,
            Clock::Waiting => 0.0,
        };
        if frame_samples > 0.0 && frame_samples.is_finite() {
            f64::from(sample_rate.max(1)) / frame_samples
        } else {
            30.0
        }
    }

    /// Takes one reading; when the clock locked or jumped on it, the frame the code's run
    /// began on (the first reading of the run that locked it, or the first off the clock).
    fn read(&mut self, r: TimecodeReading) -> Option<u32> {
        if !(r.frame_samples.is_finite() && r.frame_samples >= 1.0) {
            return None;
        }
        let day = u64::from(self.day.max(1));
        // The frame the reading names: the code has been running since it.
        let label = ((u64::from(r.frame) + day - u64::from(r.ahead) % day) % day) as u32;
        let follows = |last: &TimecodeReading| {
            let gap = r.at as f64 - last.at as f64;
            u64::from(r.frame) % day == (u64::from(last.frame) + 1) % day
                && (gap - r.frame_samples).abs() < r.frame_samples / 2.0
        };
        match &mut self.clock {
            Clock::Waiting => {
                self.clock = Clock::Locking {
                    first: label,
                    last: r,
                    count: 1,
                };
                self.lock_if_ready()
            }
            Clock::Locking { first, last, count } => {
                if follows(last) {
                    *count += 1;
                } else {
                    (*first, *count) = (label, 1);
                }
                *last = r;
                self.lock_if_ready()
            }
            Clock::Running {
                frame,
                at,
                frame_samples,
                agreed,
                off,
            } => {
                let predicted = *frame + (r.at as f64 - *at as f64) / *frame_samples;
                // Through midnight the next frame is the day's first.
                let error = nearest(f64::from(r.frame) - predicted, day as f64);
                if r.jump && error.abs() > AGREE_FRAMES {
                    *frame = f64::from(r.frame);
                    *at = r.at;
                    *agreed = r.at;
                    *off = None;
                    return Some(label);
                }
                if error.abs() <= AGREE_FRAMES {
                    *frame = (predicted + error * PULL).rem_euclid(day as f64);
                    *at = r.at;
                    *frame_samples += (r.frame_samples - *frame_samples) * PULL;
                    *agreed = r.at;
                    *off = None;
                    return None;
                }
                let (from, count) = match off {
                    Some((from, last, n)) if follows(last) => (*from, *n + 1),
                    _ => (label, 1),
                };
                if count >= JUMP_FRAMES {
                    *frame = f64::from(r.frame);
                    *at = r.at;
                    *frame_samples = r.frame_samples;
                    *agreed = r.at;
                    *off = None;
                    Some(from)
                } else {
                    *off = Some((from, r, count));
                    None
                }
            }
        }
    }

    /// Locks the clock once enough readings run in a row; the frame the run began on.
    fn lock_if_ready(&mut self) -> Option<u32> {
        let Clock::Locking { first, last, count } = &self.clock else {
            return None;
        };
        if *count < self.lock_frames {
            return None;
        }
        let first = *first;
        self.clock = Clock::Running {
            frame: f64::from(last.frame),
            at: last.at,
            frame_samples: last.frame_samples,
            agreed: last.at,
            off: None,
        };
        Some(first)
    }

    /// The code locked: a pass begins, its run counted from frame `first`, the clock at frame
    /// `raw` now. Cues the last stop paused resume where the code returns to where they stood,
    /// and stop otherwise; then the on-start choice, and the cues from `first` on.
    fn begin(
        &mut self,
        list: &CueList,
        first: f64,
        raw: f64,
        sample_rate: u32,
        cues: &impl FollowCues,
        out: &mut Vec<FollowAction>,
    ) {
        let fps = self.fps(sample_rate);
        let mut members = Members::of(list);
        let mut pass = Pass {
            day: f64::from(self.day.max(1)),
            triggers: triggers_of(list),
            list: Some(&list.settings.triggers.timecode)
                .filter(|t| t.enabled)
                .map(|t| (f64::from(t.frame(list.timecode.format)), list.id)),
            ..Pass::default()
        };
        let mut stopped = BTreeSet::new();
        for (cue, stood) in std::mem::take(&mut self.paused) {
            if !cues.paused(cue) || !members.has(cue) {
                continue;
            }
            let (code, clock) = stood;
            if nearest(raw - code, pass.day) >= -RESUME_FRAMES
                && nearest(raw - clock, pass.day) <= RESUME_FRAMES
            {
                out.push(FollowAction::Resume { cue });
                pass.fired.insert(cue);
                pass.started.insert(cue);
            } else {
                out.push(FollowAction::Stop { cue });
                stopped.insert(cue);
            }
        }
        let cues = After {
            cues,
            stopped: &stopped,
        };
        let (mut first, p) = (first.rem_euclid(pass.day), raw.rem_euclid(pass.day));
        // Locked again a little past where the last pass ended: on from just after there.
        if let Some(left) = self.left.take()
            && (0.0..=STALL_FRAMES).contains(&(first - left))
        {
            first = (left + 1e-6).min(first);
        }
        // Where the clock is, counted on from the first frame (past the day's end when the run
        // went through midnight); a clock pulled a little back from it starts from there.
        let ahead = nearest(p - first, pass.day);
        let (first, u) = if ahead < 0.0 {
            (p, p)
        } else {
            (first, first + ahead)
        };
        // The code had stopped: a cue that would still be playing here was stopped since it fired, and
        // starts again; only what was over by then is not to be repeated.
        self.due.retain(|key, _| {
            let Some(cue) = key else { return true };
            let still = |f: f64| cues.span(*cue).is_none_or(|s| f + s * fps > first);
            !(pass.triggers.iter()).any(|&(f, c)| c == *cue && still(f))
        });
        on_start(
            &mut pass,
            &list.timecode,
            first,
            u,
            fps,
            &mut members,
            &cues,
            out,
        );
        pass.reached = first;
        pass.run_to(u, fps, &mut members, &cues, out);
        self.pass = Some(pass);
    }

    /// The freewheel has passed: the on-stop choice, and the list waits.
    fn end(
        &mut self,
        on_stop: TimecodeStop,
        p: f64,
        cues: &impl FollowCues,
        out: &mut Vec<FollowAction>,
    ) {
        // The last frame the code agreed on: where a source that stopped starts again.
        let day = f64::from(self.day.max(1));
        let code = match &self.clock {
            Clock::Running { frame, .. } if nearest(p - frame, day) >= 0.0 => *frame,
            _ => p,
        };
        if let Some(pass) = self.pass.take() {
            self.left = Some(pass.reached);
            for cue in pass.started {
                if !cues.active(cue) {
                    continue;
                }
                match on_stop {
                    TimecodeStop::Pause => {
                        if !cues.paused(cue) {
                            out.push(FollowAction::Pause { cue });
                        }
                        self.paused.insert(cue, (code, p));
                    }
                    TimecodeStop::Stop => out.push(FollowAction::Stop { cue }),
                    TimecodeStop::Nothing => {}
                }
            }
        }
        self.clock = Clock::Waiting;
    }

    /// The list no longer follows this source (sync off, another source, the list gone):
    /// everything is forgotten and nothing is stopped.
    pub fn reset(&mut self) {
        self.clock = Clock::Waiting;
        self.pass = None;
        self.paused.clear();
        self.stream = None;
        self.left = None;
        self.last_code = None;
        self.due.clear();
        self.behind = false;
        self.unseen_stop = false;
        self.landing = None;
        self.trail = None;
    }
}

/// Each enabled trigger of the list: frame and cue, in frame order.
fn triggers_of(list: &CueList) -> Vec<(f64, CueId)> {
    let format = list.timecode.format;
    let mut frames: Vec<(u32, CueId)> = crate::tree::descendants(&list.cues)
        .filter(|c| c.triggers.timecode.enabled)
        .map(|c| (c.triggers.timecode.frame(format), c.id))
        .collect();
    frames.sort_by_key(|&(f, _)| f);
    (frames.into_iter())
        .map(|(f, cue)| (f64::from(f), cue))
        .collect()
}

/// When a dropout from sample `lost_at` has been freewheeled through for `secs`.
fn freewheel_end(lost_at: f64, secs: f64, sample_rate: u32) -> SampleTime {
    (lost_at + secs * f64::from(sample_rate.max(1))) as SampleTime
}

/// Which cues are in the list now (one moved out or removed since the lock is not started),
/// found once per step and only when a cue is to start.
struct Members<'a> {
    list: &'a CueList,
    ids: Option<BTreeSet<CueId>>,
}

impl<'a> Members<'a> {
    fn of(list: &'a CueList) -> Self {
        Self { list, ids: None }
    }

    fn has(&mut self, cue: CueId) -> bool {
        let list = self.list;
        self.ids
            .get_or_insert_with(|| crate::tree::descendants(&list.cues).map(|c| c.id).collect())
            .contains(&cue)
    }
}

/// The cues as they stand once the stops just decided are carried out.
struct After<'a, C> {
    cues: &'a C,
    stopped: &'a BTreeSet<CueId>,
}

impl<C: FollowCues> FollowCues for After<'_, C> {
    fn span(&self, cue: CueId) -> Option<f64> {
        self.cues.span(cue)
    }

    fn active(&self, cue: CueId) -> bool {
        !self.stopped.contains(&cue) && self.cues.active(cue)
    }

    fn paused(&self, cue: CueId) -> bool {
        !self.stopped.contains(&cue) && self.cues.paused(cue)
    }
}

/// The cue's trigger is taken. One already active is left as it is (a start would be its
/// second trigger), and the pass takes it as its own for the code's stop.
fn fire(
    pass: &mut Pass,
    cue: CueId,
    offset: f64,
    cues: &impl FollowCues,
    out: &mut Vec<FollowAction>,
) {
    pass.fired.insert(cue);
    pass.started.insert(cue);
    if cues.active(cue) {
        return;
    }
    // Under a twentieth of a millisecond late is on time.
    let offset = if offset > 5e-5 { offset } else { 0.0 };
    out.push(FollowAction::Start { cue, offset });
}

/// The cues whose frames the clock has reached since `pass.reached`, up to frame `p` (past the
/// day's end when the clock ran on through midnight), each from where it would be.
fn reach(
    pass: &mut Pass,
    p: f64,
    fps: f64,
    members: &mut Members<'_>,
    cues: &impl FollowCues,
    out: &mut Vec<FollowAction>,
) {
    if let Some((f, list)) = pass.list
        && !pass.list_fired
        && f <= p
        && f > pass.reached - 1e-9
    {
        pass.list_fired = true;
        out.push(FollowAction::StartList { list });
    }
    let due: Vec<(f64, CueId)> = (pass.triggers.iter().copied())
        .take_while(|&(f, _)| f <= p)
        .filter(|&(f, cue)| f > pass.reached - 1e-9 && !pass.fired.contains(&cue))
        .collect();
    for (f, cue) in due {
        if members.has(cue) {
            fire(pass, cue, (p - f) / fps, cues, out);
        }
    }
    pass.reached = pass.reached.max(p).min(pass.day);
}

/// The on-start choice for code whose run began at frame `start`, the clock now at `p`: each
/// cue not yet started whose trigger lies before `start` starts, from where it would be, when
/// the choice reaches back to it from `start` or its run would still be going there (a cue
/// whose run would have ended before it never starts).
#[allow(clippy::too_many_arguments)]
fn on_start(
    pass: &mut Pass,
    sync: &TimecodeSync,
    start: f64,
    p: f64,
    fps: f64,
    members: &mut Members<'_>,
    cues: &impl FollowCues,
    out: &mut Vec<FollowAction>,
) {
    let back = match sync.on_start {
        TimecodeStart::DoNotStart => Some(0.0),
        TimecodeStart::RecentMinute => Some(60.0),
        TimecodeStart::RecentHour => Some(3600.0),
        TimecodeStart::Lookback => Some(sync.lookback),
        TimecodeStart::AllEarlier => None,
    };
    let from = back.map(|secs| start - secs * fps);
    let passed: Vec<(f64, CueId)> = (pass.triggers.iter().copied())
        .take_while(|&(f, _)| f < start)
        .filter(|(_, c)| !pass.fired.contains(c))
        .collect();
    for (f, cue) in passed {
        let reaches = match from {
            None => true,
            Some(from) => f >= from || cues.span(cue).is_none_or(|s| f + s * fps > from),
        };
        if reaches && members.has(cue) {
            fire(pass, cue, (p - f) / fps, cues, out);
        }
    }
}

/// One frame an [`MtcReader`] read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtcFrame {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    /// The stream's labels: 24, 25 or 30 frames a second, and drop-frame.
    pub nominal: u32,
    pub drop_frame: bool,
    /// Frames after the label that begin now: the quarter frames' label is the frame their
    /// first piece began, two frames before the next set's.
    pub ahead: u32,
    /// A full-frame message: the source moved here.
    pub full: bool,
}

/// Reads MIDI timecode: quarter-frame messages (`F1 nd`) eight to a time, and full-frame
/// messages (`F0 7F id 01 01 hh mm ss ff F7`). A frame is read at the first and fifth piece
/// of each set after a whole set in order; pieces out of order (code run backwards, a lost
/// message) start the set over, and a time out of range is dropped.
#[derive(Clone, Debug, Default)]
pub struct MtcReader {
    pieces: [u8; 8],
    have: u8,
    last: Option<u8>,
    base: Option<MtcFrame>,
    /// Sets or full frames whose time was out of range, so far.
    pub rejected: u64,
}

fn rate_of(bits: u8) -> (u32, bool) {
    match bits & 3 {
        0 => (24, false),
        1 => (25, false),
        2 => (30, true),
        _ => (30, false),
    }
}

fn checked(h: u8, m: u8, s: u8, f: u8, rate: u8, ahead: u32, full: bool) -> Option<MtcFrame> {
    let (nominal, drop_frame) = rate_of(rate);
    (h < 24 && m < 60 && s < 60 && u32::from(f) < nominal).then_some(MtcFrame {
        hours: h,
        minutes: m,
        seconds: s,
        frames: f,
        nominal,
        drop_frame,
        ahead,
        full,
    })
}

impl MtcReader {
    /// A quarter-frame message's data byte.
    pub fn quarter(&mut self, data: u8) -> Option<MtcFrame> {
        let piece = (data >> 4) & 7;
        let value = data & 0x0F;
        if self.last.is_some_and(|l| (l + 1) % 8 != piece) {
            self.have = 0;
            self.base = None;
        }
        self.last = Some(piece);
        if let Some(slot) = self.pieces.get_mut(usize::from(piece)) {
            *slot = value;
        }
        self.have |= 1 << piece;
        let base = self.base;
        if piece == 7 {
            if self.have == 0xFF {
                let [p0, p1, p2, p3, p4, p5, p6, p7] = self.pieces;
                self.base = checked(
                    p6 | ((p7 & 1) << 4),
                    p4 | ((p5 & 3) << 4),
                    p2 | ((p3 & 3) << 4),
                    p0 | ((p1 & 1) << 4),
                    p7 >> 1,
                    0,
                    false,
                );
                if self.base.is_none() {
                    self.rejected += 1;
                }
            }
            self.have = 0;
            return None;
        }
        match (piece, base) {
            (0, Some(b)) => Some(MtcFrame { ahead: 2, ..b }),
            (4, Some(b)) => Some(MtcFrame { ahead: 3, ..b }),
            _ => None,
        }
    }

    /// A SysEx message, if it is a full-frame one; the quarter frames start over.
    pub fn full(&mut self, sysex: &[u8]) -> Option<MtcFrame> {
        let [0xF0, 0x7F, _, 0x01, 0x01, hr, mn, sc, fr, 0xF7] = *sysex else {
            return None;
        };
        self.have = 0;
        self.last = None;
        self.base = None;
        let read = checked(
            hr & 0x1F,
            mn & 0x3F,
            sc & 0x3F,
            fr & 0x1F,
            (hr >> 5) & 3,
            0,
            true,
        );
        if read.is_none() {
            self.rejected += 1;
        }
        read
    }
}
