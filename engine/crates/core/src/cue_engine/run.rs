// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue's runtime: its timers and action progress, kept as absolute sample deadlines.

use std::collections::{BTreeMap, BTreeSet};

use crate::cue::CueLevels;
use crate::fade_curve::RampCurve;
use crate::model::CueId;
use crate::playback_rate::Playback;

use super::level::{Level, LevelParam, Played};
use super::live_values::Waiting;
use super::time::SampleTime;
use super::timers::Timer;
use super::types::{BrokenReason, CueState, RunId};

/// Runtime of a cue that is not idle. Idle cues have no slot.
// They live in one ordered map, whose every start and end moves its neighbours: a run is a kilobyte,
// so it is boxed.
#[derive(Clone, Debug)]
pub(super) enum Slot {
    Loaded(Loaded),
    Active(Box<Run>),
    Broken(BrokenReason),
    /// Its output device was lost while it played or waited: it shows `paused` (as QLab 5
    /// does), but owns no run, voice or stream and has nothing scheduled, so nothing of it can
    /// sound or fire again. A resume clears it to idle; a start (once its device is back) plays
    /// it from its beginning; a stop or reset clears it.
    Lost(Lost),
}

impl Slot {
    pub fn can_be_paused(&self) -> bool {
        matches!(self, Self::Active(run)
            if run.paused_at.is_none() && run.stop_end.is_none() && !run.is_group_stopping())
    }
}

/// Where a cue stood when its device was lost (`Slot::Lost`): the timer that was counting
/// (its action, or its pre-wait or post-wait) with its elapsed time and what was left, in
/// samples, shown frozen until the mark is cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Lost {
    pub timer: Timer,
    pub elapsed: SampleTime,
    pub remaining: Option<SampleTime>,
    /// It was waiting, not playing: the mark clears by itself once its device is back (QLab 5);
    /// a cue that was playing keeps it until the operator clears it.
    pub clears_on_return: bool,
}

impl Slot {
    pub fn state(&self) -> CueState {
        match self {
            Self::Loaded(_) => CueState::Loaded,
            Self::Active(run) => run.state(),
            Self::Broken(_) => CueState::Broken,
            Self::Lost(_) => CueState::Paused,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Loaded {
    pub run: RunId,
    /// Pre-wait left when it starts and the samples into the action it starts from: the split
    /// of the load-to-time offset into pre-wait and action, frozen at load so the stream primed
    /// by `LoadVoice` is the one `StartVoice` asks for even if the cue's pre-wait is edited
    /// meanwhile.
    pub pre_wait_left: SampleTime,
    pub action_offset: SampleTime,
    /// The whole pre-wait at load, so its countdown shows how much of it the load skipped.
    pub pre_wait_total: SampleTime,
    /// A `LoadVoice` (or `LoadVoiceAt`) was sent for this run.
    pub voice: bool,
    /// Loaded by a seek: the action starts at this file frame (device rate), not at
    /// `action_offset`, which is then 0.
    pub seek: Option<SampleTime>,
    /// Of a playlist or random group loaded into its action, and of a cue with live values.
    pub aim: Option<Box<Aim>>,
}

impl Loaded {
    /// The live values its voice is to start at.
    pub fn live(&self) -> &Waiting {
        static NONE: Waiting = Waiting::new();
        self.aim.as_ref().map_or(&NONE, |aim| &aim.live)
    }
}

/// What a loaded cue starts with besides its time. A playlist or random group's children are settled at the
/// load so that they are loaded too.
#[derive(Clone, Debug, Default)]
pub(super) struct Aim {
    /// A shuffled playlist's order. Empty for any other.
    pub order: Vec<CueId>,
    /// The child the time falls in, with its place in the pass. None if the time falls in none.
    pub child: Option<Aimed>,
    /// Live values the voice of a cue that has one is to start at (`live_values.rs`).
    pub live: Waiting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Aimed {
    pub cue: CueId,
    /// Its index in the pass: in `Aim::order`, else among the group's children.
    pub place: usize,
    /// Samples from the child's own start, its pre-wait counted.
    pub from: SampleTime,
}

/// Where the cue is between its start and its action's end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// The action starts at `until`.
    PreWait {
        until: SampleTime,
    },
    /// The action started on `start`; `end` is `None` until feedback says (audio).
    Action {
        start: SampleTime,
        end: Option<SampleTime>,
    },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Voice {
    None,
    /// A `LoadVoice` was sent but no `StartVoice`.
    Loaded,
    /// The voice was (re)started on sample `at`, `from` samples into the action, and has not
    /// ended. Its position is counted from here, not from the timeline: a start can be later
    /// than its deadline (late tick) or after a pause that came before it (lookahead).
    Started {
        at: SampleTime,
        from: SampleTime,
        /// The sample the mixer voice first started on. A resume re-keys the same voice, so
        /// this stays put while `at` becomes the resume sample: only a ramp on this sample is
        /// immediate, any later 0-frame ramp is de-zippered.
        first: SampleTime,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Run {
    pub run: RunId,
    /// Creation order; breaks ties between equal deadlines so causes come before effects.
    pub seq: u64,
    pub phase: Phase,
    /// Samples into the action it starts from (load-to-time past the pre-wait).
    pub action_offset: SampleTime,
    /// The action starts at this file frame (device rate) instead: loaded by a seek, or seeked
    /// in its pre-wait. Taken when the voice starts.
    pub seek: Option<SampleTime>,
    /// The whole pre-wait (also the part a load to time skipped), for its countdown
    /// (`CueEngine::timers`).
    pub pre_wait_total: SampleTime,
    /// Auto-continue: the next cue is triggered on this sample.
    pub post_wait: Option<SampleTime>,
    /// The whole post-wait (also the part a load to time skipped), for its countdown.
    pub post_wait_total: SampleTime,
    /// Auto-follow, as the continue mode was when the action started.
    pub follow: bool,
    pub voice: Voice,
    /// Audio cues: the action's length in samples (from its start, offset included), when the
    /// binary knows it (`Input::ActionLength`); the action then ends when the voice gets there.
    pub length: Option<SampleTime>,
    pub paused_at: Option<SampleTime>,
    /// `paused_at` is on a clock that has since gone back.
    pub paused_on_old_clock: bool,
    /// Stopping with a fade-out that ends on this sample.
    pub stop_end: Option<SampleTime>,
    /// The latest sample a command for this run's voice was sent for. Commands in the lookahead
    /// window are committed, so a later command for the voice is never dated before it.
    pub committed: SampleTime,
    /// The run failed. It owns no voice and never follows, but its auto-continue still fires on
    /// schedule (a `device_lost` failure cancels it); once nothing is pending the slot becomes
    /// [`Slot::Broken`].
    pub broken: Option<BrokenReason>,
    /// Started (or reached its action) while the cue had static problems (`CueProblem`): its
    /// action is skipped, as for a disarmed cue, and its continue (auto-continue or auto-follow)
    /// keeps its schedule (QLab 5). Once nothing is pending the slot is removed (the problems,
    /// not the run, make it report `broken` then).
    pub static_broken: bool,
    /// Broke (`broken`) before its voice produced any audio (`Input::StartFailed`): skipped,
    /// as a cue with static problems is, so it still follows and its group is not failed.
    pub unplayed: bool,
    /// A playlist child that broke while paused (QLab 5.5.3): it reports `paused` until it
    /// resumes, then `broken`; its end, held for the resume, carries out the failure there.
    pub broke_paused: Option<BrokePaused>,
    /// Stopping because of a Panic. Such a cue is no longer active for the second-trigger rule:
    /// a trigger hard-stops it and starts it afresh (the operator recovering from a panic).
    pub panicked: bool,
    /// The sample the run was triggered on. A second trigger that would restart it on that same
    /// sample is ignored, so a trigger chain back to a restarting cue cannot restart it again and
    /// again within one sample.
    pub started: SampleTime,
    /// The group the cue was a child of when this run started (`None`: top level). Only that
    /// group's playlist carries on when the run ends (`child_action_done`): a running cue moved
    /// into another playlist does not start that playlist's children.
    pub started_in: Option<CueId>,
    /// Set for Group cues: how the group runs its children.
    pub group: Option<GroupRun>,
    /// Audio cues: the gains Fade cues have set or are moving (the model's levels apply to the
    /// rest). They belong to this run and go with it.
    pub levels: BTreeMap<LevelParam, Level>,
    /// Live values set before its voice has started, which starts at them (`live_values.rs`).
    pub waiting: Waiting,
    /// Audio cues: the Fade cues whose ramps are moving its levels now (it reports `fading`).
    pub faders: BTreeSet<CueId>,
    /// Audio cues with a started voice: what the voice has been given (`live_levels.rs`).
    pub given: Option<Given>,
    /// The effects its sound and its picture go through, from the voice's start (`effects.rs`).
    pub effects: super::effects::RunEffects,
    /// Video cues whose picture a Fade has moved: the cue's geometry in the model as of the
    /// last comparison, so an edit of a value a Fade holds takes it over (`live_levels.rs`).
    pub geometry: Option<crate::video_geometry::VideoGeometry>,
    /// Audio cues: a devamp sent for its voice and not yet carried out.
    pub devamp: Option<DevampWait>,
    /// Its patch moved to another device while a devamp sent was not answered yet
    /// (`Input::DeviceMoved`): the voice moves once it is (scheduled or ignored), so the loop it
    /// is leaving is not played again on the new device.
    pub move_pending: bool,
    /// A held move (`move_pending`) is also for a plan edited while it plays
    /// (`Input::PlanEdited`): its length is not known until the moved voice tells it.
    pub replan_pending: bool,
    /// Fade cues, from their action start: what the fade is doing.
    pub fade: Option<FadeRun>,
    /// Wait and Fade cues in their action: the duration (samples) the action is timed by, so
    /// an edit of a running cue's duration re-times it (`follow_duration_edits`).
    pub duration: Option<SampleTime>,
    /// Audio cues with a started voice: where its duck stage is and is going (`others.rs`).
    pub duck: DuckLevel,
    /// A Network cue sending over its duration, from its action start (`send.rs`).
    pub net: Option<Box<super::send::NetRun>>,
    /// A child of a playlist that crossfades, from its action start (`crossfade.rs`).
    pub blend: Option<Box<super::crossfade::Blend>>,
    /// A scrub went past it, a playlist's child (or in one): it is there only until the Fades in
    /// it have ended, and nothing comes after it.
    pub passed: bool,
}

/// A voice's duck stage as the mixer plays it: a ramp even in dB from `from` on `start` to `to`
/// over `frames` (as heard: a 0-frame ramp is the de-zipper), then `to` (the mixer's `DbParam`:
/// ends below -120 dB are taken at -120 dB, and a ramp to silence ends on 0.0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DuckLevel {
    pub from: f32,
    pub to: f32,
    pub start: SampleTime,
    pub frames: SampleTime,
    /// The cap last sent with it (`Action::DuckVoice::cap`); 0.0 until one is.
    pub cap: f32,
}

impl DuckLevel {
    /// No duck: 1.0, still.
    pub const NONE: Self = Self {
        from: 1.0,
        to: 1.0,
        start: 0,
        frames: 0,
        cap: 0.0,
    };

    /// The gain on sample `at`.
    pub fn value(&self, at: SampleTime) -> f32 {
        let pos = at.saturating_sub(self.start);
        if pos >= self.frames {
            return self.to;
        }
        let floor = 1e-6_f64;
        let from = f64::from(self.from).max(floor);
        let to = f64::from(self.to).max(floor);
        let t = pos as f64 / self.frames as f64;
        (from * (to / from).powf(t)) as f32
    }

    /// Whether it is still moving on sample `at`.
    pub fn moving(&self, at: SampleTime) -> bool {
        self.from != self.to && at < self.start.saturating_add(self.frames)
    }
}

/// The levels an audio cue's voice has been given: the model's at its start, and each edit
/// sent to it since (every edit is sent; one of a level a fade moves ends that fade).
#[derive(Clone, Debug)]
pub(super) struct Given {
    /// The model's levels as of the last comparison (a call with the same levels compares
    /// nothing).
    pub model: CueLevels,
    /// Per parameter, the gain and mute the voice was given (missing: silent).
    pub played: BTreeMap<LevelParam, Played>,
    /// How the cue has its file play, as of the last comparison: a Fade that has moved the rate
    /// holds it in `Run::levels`.
    pub playback: Option<Playback>,
    /// Its sound has gone through an effect that is on: something may sound on after its end,
    /// also when an edit has taken the effect away since (the edit may have come too late).
    pub may_ring: bool,
}

/// What a playlist child that broke while paused still owes its playlist on the resume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BrokePaused {
    /// It broke while playing: a running playlist around it halts on the resume, its action
    /// ending this many samples after the resume (the child's nominal end, moved on by the
    /// pause; `None`: not known, so it ends then). `None` for a child skipped before it played.
    pub halt: Option<Option<SampleTime>>,
}

/// A devamp sent to a cue's voice by a Devamp cue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DevampWait {
    /// The Devamp cue.
    pub by: CueId,
    /// Start the cue after the Devamp cue when the loop is left.
    pub start_next: bool,
    /// End the voice there ("stop target when slice ends").
    pub stop: bool,
    /// The sample it is of: the voice leaves the loop under way then.
    pub sent: SampleTime,
    /// Where the voice leaves the loop, once the audio side has said (`DevampScheduled`).
    pub at: Option<SampleTime>,
}

/// One gain a Fade cue ramps: on `cue`'s run `seq`, towards `gain`. Its curve as planned at
/// the action start (from `from`, `lead` samples into the action, over `frames`) says where it
/// is at any point of the action, for a Fade whose duration is edited while it runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FadeRamp {
    pub cue: CueId,
    pub seq: u64,
    pub param: LevelParam,
    pub gain: f32,
    pub from: f32,
    pub lead: SampleTime,
    pub frames: SampleTime,
}

impl FadeRamp {
    /// The gain the planned curve reaches `length` samples into the fade's action: where a
    /// fade that keeps its rate ends when its action is `length` long (QLab 5).
    pub fn gain_at(&self, length: SampleTime, curve: &RampCurve) -> f32 {
        if self.frames == 0 {
            return self.gain;
        }
        curve.gain(
            self.from,
            self.gain,
            length.saturating_sub(self.lead),
            self.frames,
        )
    }
}

/// A Fade cue's part of its run.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FadeRun {
    pub ramps: Vec<FadeRamp>,
    /// Aimed at an output patch: the patch and the levels it ramps there.
    pub patch: Option<super::patch_fade::PatchFadeRun>,
    /// The audio cues (and runs) it fades.
    pub targets: Vec<(CueId, u64)>,
    /// Stop this cue (the Fade's target) when the fade completes.
    pub stop_target: Option<CueId>,
    /// The curve its audio levels follow (in its audio domain).
    pub curve: RampCurve,
    /// The curve a picture's values follow: the same shapes, evenly in value.
    pub picture_curve: RampCurve,
    /// Its duration was edited while it ran: it ends on the new end, at the levels its curve
    /// reaches there, and lets go of them then.
    pub retimed: bool,
    /// A scrub of a group around it went past its end: what it stops there instead of its
    /// `stop_target` ([`super::CueEngine::stops_ahead`]), and its end is still to come.
    pub passed: Option<Option<CueId>>,
    /// An edit of its target took one of its values over and ended it now: the target's picture
    /// values it still moves go on to where they were going (Q524); its levels stay where they
    /// are.
    pub taken_over: bool,
}

/// How a cue's runtime ended, as its group sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exit {
    /// The action completed and nothing is pending.
    Completed,
    /// It broke at run time (a group: a child broke at run time during its run). A run skipped
    /// for static problems is `Completed`: its group passes over it.
    Broken,
    /// Stopped, reset or deleted.
    Stopped,
    /// Stopped by the loss of its output device while it played (`Slot::Lost`): its group
    /// shows paused for the loss too when its action ends (`GroupRun::lost`).
    Lost,
}

/// A Group cue's part of its run. Its action lasts while any of its children is busy (has a
/// runtime that is not idle, loaded or settled broken).
#[derive(Clone, Debug, Default)]
pub(super) struct GroupRun {
    /// Stopping with a fade: ends when its last busy child has stopped.
    pub stopping: bool,
    /// A child it started was left paused by the loss of its device (`Exit::Lost`) while the
    /// group was not paused: when its action ends for the loss, the group shows paused too.
    pub lost: bool,
    /// A child broke at run time during this run, so the group does not auto-follow.
    pub failed: bool,
    /// A Devamp cue asked this playlist to finish its current child and then complete: the
    /// Devamp cue, and whether it starts the cue after it then.
    pub devamp: Option<(CueId, bool)>,
    /// How the last busy child left while the group was paused; the group ends on resume.
    pub pending: Option<Exit>,
    /// A playlist's current child completed or broke while the group was paused (its report
    /// was in flight): the playlist moves on when the group resumes.
    pub advance: bool,
    pub playlist: Option<PlaylistRun>,
    /// The child its action starts with, not its first ([`super::CueEngine::playlist_go`]).
    pub begin: Option<CueId>,
    /// What the load it started from settled ([`Loaded::aim`]).
    pub aim: Option<Box<Aim>>,
    /// The sample of the last "play next/previous" second trigger: at most one per sample.
    pub skipped: Option<SampleTime>,
    /// The operator stopped the child a crossfade had arrived at, or went back before the first: the
    /// playlist plays no other, and stops rather than completes once those that fall are over.
    pub cut_short: bool,
    /// A playlist whose current child broke while playing (QLab check Q2): it starts no further
    /// child and its action ends on that child's nominal end (the run's `Phase::Action` end).
    pub halt: Option<Halt>,
}

/// A halted playlist's auto-follow (see `GroupRun::halt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Halt {
    /// Samples after the action's end at which the auto-follow fires: the nominal pre-wait and
    /// length of every child the playlist would still have played. `None`: one of them has no
    /// known end (unknown or infinite length, a loop), so the group does not auto-follow.
    pub rest: Option<SampleTime>,
}

/// Where a playlist group is in its pass.
#[derive(Clone, Debug, Default)]
pub(super) struct PlaylistRun {
    /// The child playing now and its run's `seq`, so a late report of an earlier run of the same
    /// child (a one-child loop) cannot move the playlist on twice.
    pub current: Option<(CueId, u64)>,
    /// Unshuffled pass: the index the current child had among the group's children when it
    /// started (the next child is the one after it as the group stands, or the one that took its
    /// place if it was removed).
    pub index: usize,
    /// Shuffled pass: the pass's order (fixed when the pass starts) and the current position.
    /// Empty for an unshuffled pass.
    pub order: Vec<CueId>,
    pub pos: usize,
}

impl Run {
    /// A run in `phase` with nothing else pending.
    pub fn new(run: RunId, seq: u64, phase: Phase, group: Option<GroupRun>) -> Self {
        Self {
            run,
            seq,
            phase,
            action_offset: 0,
            seek: None,
            pre_wait_total: 0,
            post_wait: None,
            post_wait_total: 0,
            follow: false,
            voice: Voice::None,
            length: None,
            paused_at: None,
            stop_end: None,
            paused_on_old_clock: false,
            committed: 0,
            broken: None,
            static_broken: false,
            unplayed: false,
            broke_paused: None,
            panicked: false,
            started: 0,
            started_in: None,
            group,
            levels: BTreeMap::new(),
            waiting: BTreeMap::new(),
            faders: BTreeSet::new(),
            given: None,
            effects: Default::default(),
            geometry: None,
            devamp: None,
            move_pending: false,
            replan_pending: false,
            fade: None,
            duration: None,
            duck: DuckLevel::NONE,
            net: None,
            blend: None,
            passed: false,
        }
    }

    /// Whether it waits for its action to start.
    pub fn is_before_its_action(&self) -> bool {
        matches!(self.phase, Phase::PreWait { .. })
    }

    pub fn state(&self) -> CueState {
        let paused = self.paused_at.is_some();
        if self.is_broken() && !(paused && self.broke_paused.is_some()) {
            CueState::Broken
        } else if paused {
            CueState::Paused
        } else if self.stop_end.is_some() || self.is_group_stopping() {
            CueState::Stopping
        } else if !self.faders.is_empty() && matches!(self.phase, Phase::Action { .. }) {
            CueState::Fading
        } else {
            match self.phase {
                Phase::PreWait { .. } => CueState::PreWaiting,
                Phase::Action { .. } => CueState::Running,
                Phase::Done => CueState::PostWaiting,
            }
        }
    }

    /// Broken at run time or started broken: it owns no voice and never follows.
    pub fn is_broken(&self) -> bool {
        self.broken.is_some() || self.static_broken
    }

    pub fn is_group_stopping(&self) -> bool {
        self.group.as_ref().is_some_and(|g| g.stopping)
    }

    /// Its voice was started and has not ended.
    pub fn has_voice(&self) -> bool {
        matches!(self.voice, Voice::Started { .. })
    }

    /// The next sample something happens on by itself; `None` while paused or waiting on
    /// feedback only.
    pub fn next_deadline(&self) -> Option<SampleTime> {
        if self.paused_at.is_some() {
            return None;
        }
        if self.stop_end.is_some() {
            return self.stop_end;
        }
        let phase = match self.phase {
            Phase::PreWait { until } => Some(until),
            Phase::Action { end, .. } => end,
            Phase::Done => None,
        };
        let devamp = self.devamp.and_then(|d| d.at);
        let blend = match (&self.blend, self.phase) {
            (Some(blend), Phase::Action { start, end }) if !self.is_group_stopping() => {
                blend.next_deadline(start, end)
            }
            _ => None,
        };
        [phase, self.post_wait, devamp, self.send_due(), blend]
            .into_iter()
            .flatten()
            .min()
    }

    /// The sample a Network cue's next message is due on, while it sends over its duration.
    pub fn send_due(&self) -> Option<SampleTime> {
        let net = self.net.as_ref()?;
        let Phase::Action { start, .. } = self.phase else {
            return None;
        };
        net.due(net.frame, start, self.action_offset)
    }

    /// Nothing left to do: the action is complete and no post-wait or fade-out is pending.
    pub fn is_finished(&self) -> bool {
        self.phase == Phase::Done && self.post_wait.is_none() && self.stop_end.is_none()
    }

    /// The rate its file plays at on sample `at`, if it has one.
    pub fn rate(&self, at: SampleTime) -> Option<f64> {
        let faded = self.levels.get(&LevelParam::Rate).map(|l| l.value(at));
        faded.map(f64::from).or_else(|| {
            let playback = self.given.as_ref()?.playback?;
            Some(playback.rate)
        })
    }

    /// Samples into the action the voice has reached at sample `at` (the action offset while
    /// no voice plays).
    pub fn position(&self, at: SampleTime) -> SampleTime {
        match self.voice {
            Voice::Started {
                at: started, from, ..
            } => from.saturating_add(at.saturating_sub(started)),
            Voice::None | Voice::Loaded => self.action_offset,
        }
    }

    /// Dates a command for this run's voice: no earlier than `at` nor than any command already
    /// committed for it. The engine lowers `committed` when the clock goes back.
    pub fn commit(&mut self, at: SampleTime) -> SampleTime {
        self.committed = at.max(self.committed);
        self.committed
    }

    /// The sample the action ends on, from its known length and where the voice (re)started.
    pub fn planned_end(&self) -> Option<SampleTime> {
        let (Phase::Action { start, .. }, Voice::Started { at, from, .. }, Some(length)) =
            (self.phase, self.voice, self.length)
        else {
            return None;
        };
        Some(at.saturating_add(length.saturating_sub(from)).max(start))
    }

    /// Moves every pending deadline `by` samples later (resume on `at` after a pause).
    pub fn shift(&mut self, by: SampleTime, at: SampleTime) {
        let later = |t: SampleTime| t.saturating_add(by);
        self.phase = match self.phase {
            Phase::PreWait { until } => Phase::PreWait {
                until: later(until),
            },
            Phase::Action { start, end } => Phase::Action {
                start: later(start),
                end: end.map(later),
            },
            Phase::Done => Phase::Done,
        };
        self.post_wait = self.post_wait.map(later);
        self.stop_end = self.stop_end.map(later);
        if let Some(d) = self.devamp.as_mut() {
            d.at = d.at.map(later);
        }
        if let Some(blend) = self.blend.as_mut() {
            blend.shift(by, at);
        }
    }
}
