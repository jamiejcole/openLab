// SPDX-License-Identifier: GPL-3.0-or-later

//! How much one call does, and what waits for the next.
//!
//! What the engine is given is worked out one **moment** after another: an input with all that is due by
//! the sample it came on, then what falls due after that, then the next input, each on its own sample
//! as if it had been worked out there and then. A call does [`CALL_WORK`] of that and leaves the rest:
//! what is due waits in its runtimes, what was asked for in a line (`waiting`), and the binary calls
//! again at once ([`CueEngine::is_behind`]). So neither what comes of a show nor its order depends on
//! how long the work takes.
//!
//! What a moment does is handed out when it is worked out (`held`), so all that starts, stops or fades
//! on one sample does so on one, late or not.
//!
//! A stop, pause, panic or reset does not wait: it acts at once, and of what was asked for before it, what
//! it would have undone goes with it ([`takes`]).
//!
//! So that a cycle with no waits never holds a GO for long, the cues that have had [`FEW_TURNS`] are cut
//! once a moment's work comes to [`CHAIN_WORK`]. Not one that would still stop or pause something, and
//! nothing in a show that is only big: its cues have a turn or two each.

use std::collections::BTreeSet;

use crate::cue::{Cue, SecondTrigger};
use crate::model::{CueId, Workspace};

use super::operations::StopHow;
use super::time::SampleTime;
use super::types::{Action, EngineWarning, Input, RunId};
use super::{Ctx, CueEngine};

/// The work of one call: runtimes touched and actions told, some 20 ms of the control thread's.
pub const CALL_WORK: usize = 16_000;
/// The work of one moment, some quarter of a second's, after which cues that come round again are cut.
pub const CHAIN_WORK: usize = 200_000;
/// The work of being told that a sound is over: a cycle may come back call after call by the reports of
/// sounds that end where they start, and the binary does more for each than the engine.
const EACH_END: usize = 100;
/// The turns no cue loses.
pub const FEW_TURNS: usize = 4;
/// How much of a moment is held until it is worked out. Past it what is no command (states, marks,
/// warnings) is told ahead of it, and past as many commands these go out as they are: only a cycle that
/// is about to be cut has so many, as no mixer plays so many voices.
pub const HELD_MOST: usize = 16_000;
/// How far the moments may fall behind the clock, as a part of a second, before deadlines of several are
/// worked out as one, late: a show that asks for more than the computer does would fall behind for ever.
const LAG_PART: u32 = 4;

/// What waits for its turn, or is being worked out.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    input: Input,
    /// When it came.
    at: SampleTime,
    /// A person at another computer sent it.
    guest: bool,
    /// A stop that has acted already: it acts again where it stands, on what was asked for before it.
    again: bool,
    /// It answers what was handed out last.
    answer: bool,
}

/// How a call goes about an input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum How {
    /// With all that is due, before and after it.
    #[default]
    Moment,
    /// Not carrying out what is due before it: it is stopped.
    First,
    /// Alone, while a moment or more wait.
    Aside,
}

/// What an input is to what waits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Stops, pauses or resets something: at once, and what waits and it covers goes.
    Stop(Stop),
    /// Says how things are: at once.
    News,
    /// Starts, loads or moves something: in its turn.
    Turn,
    /// Answers what was handed out last: before what was asked for since.
    Answer,
}

/// What a stop reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// Stop All, Hard Stop All, Panic.
    All,
    ResetAll,
    /// It leaves what is loaded.
    DeviceLost,
    PauseAll,
    /// Stop, Hard Stop, Reset or panic of a cue and what is in it; not of its preview.
    Cue(CueId),
    PauseCue(CueId),
    /// One cue's preview, or all of them.
    Preview(Option<CueId>),
}

/// What an input that waits comes to, for a stop that comes after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    /// Nothing a stop would undo: a report, news, a level put back.
    Nothing,
    MovesPlayhead,
    /// Stops something, as a stop that acted as it came and is to act again where it stands does.
    Stops,
    /// Starts this cue, or lets it go on.
    Starts(CueId),
    /// Starts what its turn says: a GO, a list.
    StartsWhatStandsBy,
    /// Loads this cue.
    Loads(CueId),
    /// Moves this cue, or loads it if it is at rest.
    Moves(CueId),
    Previews(CueId),
}

/// Whether `stop` takes what `does` that along when it was asked for before it. `inside`: the cue the
/// stop is of and all in it.
fn takes(stop: Stop, does: Does, inside: &BTreeSet<CueId>) -> bool {
    match stop {
        Stop::All => match does {
            Does::Nothing | Does::MovesPlayhead => false,
            Does::Stops
            | Does::Starts(_)
            | Does::StartsWhatStandsBy
            | Does::Loads(_)
            | Does::Moves(_)
            | Does::Previews(_) => true,
        },
        Stop::ResetAll => match does {
            Does::Nothing => false,
            Does::MovesPlayhead
            | Does::Stops
            | Does::Starts(_)
            | Does::StartsWhatStandsBy
            | Does::Loads(_)
            | Does::Moves(_)
            | Does::Previews(_) => true,
        },
        Stop::DeviceLost => match does {
            Does::Nothing | Does::MovesPlayhead | Does::Loads(_) => false,
            Does::Stops
            | Does::Starts(_)
            | Does::StartsWhatStandsBy
            | Does::Moves(_)
            | Does::Previews(_) => true,
        },
        // What is loaded, moved or stopped while all is paused is so after the resume.
        Stop::PauseAll => match does {
            Does::Nothing | Does::MovesPlayhead | Does::Stops | Does::Loads(_) | Does::Moves(_) => {
                false
            }
            Does::Starts(_) | Does::StartsWhatStandsBy | Does::Previews(_) => true,
        },
        // What starts the cue otherwise has its turn, and then the stop its own.
        Stop::Cue(_) => match does {
            Does::Starts(cue) | Does::Loads(cue) => inside.contains(&cue),
            Does::Nothing
            | Does::MovesPlayhead
            | Does::Stops
            | Does::StartsWhatStandsBy
            | Does::Moves(_)
            | Does::Previews(_) => false,
        },
        Stop::PauseCue(_) => match does {
            Does::Starts(cue) => inside.contains(&cue),
            Does::Nothing
            | Does::MovesPlayhead
            | Does::Stops
            | Does::StartsWhatStandsBy
            | Does::Loads(_)
            | Does::Moves(_)
            | Does::Previews(_) => false,
        },
        Stop::Preview(of) => match does {
            Does::Previews(cue) => of.is_none_or(|of| of == cue),
            Does::Nothing
            | Does::MovesPlayhead
            | Does::Stops
            | Does::Starts(_)
            | Does::StartsWhatStandsBy
            | Does::Loads(_)
            | Does::Moves(_) => false,
        },
    }
}

fn kind(input: &Input) -> Kind {
    match input {
        Input::InShow(input) => kind(input),
        Input::StopAll | Input::HardStopAll | Input::Panic => Kind::Stop(Stop::All),
        Input::ResetAll => Kind::Stop(Stop::ResetAll),
        Input::DeviceLost => Kind::Stop(Stop::DeviceLost),
        Input::PauseAll => Kind::Stop(Stop::PauseAll),
        Input::Stop { cue, .. }
        | Input::HardStop { cue }
        | Input::Reset { cue }
        | Input::PanicCue { cue }
        | Input::PanicCueInBatch { cue } => Kind::Stop(Stop::Cue(*cue)),
        Input::Pause { cue } => Kind::Stop(Stop::PauseCue(*cue)),
        Input::StopPreview { cue } => Kind::Stop(Stop::Preview(*cue)),
        Input::Tick
        | Input::TailBegan { .. }
        | Input::TailEnded { .. }
        | Input::ActionLength { .. }
        | Input::ActionLengthUnknown { .. }
        | Input::CueLengths { .. }
        | Input::CuePassLengths { .. }
        | Input::SliceProblems { .. }
        | Input::DevampScheduled { .. }
        | Input::DeviceMoved { .. }
        | Input::PlanEdited { .. }
        | Input::MediaStatus { .. }
        | Input::PatchStatus { .. }
        | Input::Availability { .. }
        | Input::MediaSound { .. }
        | Input::FontStatus { .. }
        | Input::MidiOutputs { .. }
        | Input::InputStatus { .. } => Kind::News,
        Input::StartFailed { .. } | Input::AuditionRefused { .. } | Input::DevampIgnored { .. } => {
            Kind::Answer
        }
        // The end of a run, too: what follows it must not come before a stop that was due earlier.
        Input::ActionEnded { .. }
        | Input::ActionFailed { .. }
        | Input::Go { .. }
        | Input::GoFrom { .. }
        | Input::AuditionGo { .. }
        | Input::AuditionGoFrom { .. }
        | Input::AuditionStart { .. }
        | Input::AuditionPreview { .. }
        | Input::Start { .. }
        | Input::TriggerReleased { .. }
        | Input::EventBegins
        | Input::EventEnds
        | Input::StartList { .. }
        | Input::ListTriggerReleased { .. }
        | Input::Each { .. }
        | Input::Resume { .. }
        | Input::ResumeAll
        | Input::Load { .. }
        | Input::Seek { .. }
        | Input::Preview { .. }
        | Input::RevertFade { .. }
        | Input::PlayheadNext { .. }
        | Input::PlayheadPrevious { .. }
        | Input::PlayheadSequence { .. }
        | Input::SetPlayhead { .. }
        | Input::SetPlayheadByNumber { .. } => Kind::Turn,
    }
}

/// Whether the input stops, pauses or resets something, and so waits for nothing.
fn stops(input: &Input) -> bool {
    match input {
        Input::Each { inputs } => inputs.iter().any(stops),
        input => matches!(kind(input), Kind::Stop(_)),
    }
}

/// Whether the input says that a sound is over.
fn ends_a_sound(input: &Input) -> bool {
    matches!(
        input,
        Input::ActionEnded { .. }
            | Input::ActionFailed { .. }
            | Input::StartFailed { .. }
            | Input::ActionLength { frames: 0, .. }
    )
}

fn keep_all(inputs: Vec<Input>, keep: &impl Fn(&Input) -> bool) -> Vec<Input> {
    (inputs.into_iter())
        .filter_map(|i| keep_parts(i, keep))
        .collect()
}

/// `input` without the parts `keep` says no to.
fn keep_parts(input: Input, keep: &impl Fn(&Input) -> bool) -> Option<Input> {
    match input {
        Input::Each { inputs } => {
            let inputs: Vec<_> = (inputs.into_iter())
                .filter_map(|i| keep_parts(i, keep))
                .collect();
            (!inputs.is_empty()).then_some(Input::Each { inputs })
        }
        input => keep(&input).then_some(input),
    }
}

/// Whether `action` is a command, which the others of its moment must not come before.
fn is_command(action: &Action) -> bool {
    match action {
        Action::Audition { action, .. } => is_command(action),
        Action::StateChanged { .. }
        | Action::TailChanged { .. }
        | Action::PlayheadChanged { .. }
        | Action::GoIgnored { .. }
        | Action::GoProtection { .. }
        | Action::SetArmed { .. }
        | Action::SetListArmed { .. }
        | Action::AuditionChanged { .. }
        | Action::AuditionStateChanged { .. }
        | Action::PreviewChanged { .. }
        | Action::PreviewFading { .. }
        | Action::ProblemsChanged { .. }
        | Action::GroupWarningChanged { .. }
        | Action::PlayedChanged { .. }
        | Action::PlaylistNextChanged { .. }
        | Action::Warning(_) => false,
        _ => true,
    }
}

/// The cue and run whose voice `action` ends or holds.
fn silences(action: &Action) -> Option<(CueId, RunId)> {
    match action {
        Action::Audition { action, .. } => silences(action),
        Action::StopVoice { cue, run, .. }
        | Action::PauseVoice { cue, run, .. }
        | Action::PreviewStop { cue, run, .. } => Some((*cue, *run)),
        _ => None,
    }
}

/// The run whose voice `action` begins, or goes on under a new id.
fn begins(action: &Action) -> Option<RunId> {
    match action {
        Action::Audition { action, .. } => begins(action),
        Action::StartVoice { run, .. }
        | Action::PreviewStart { run, .. }
        | Action::ResumeVoice { run, .. }
        | Action::SeekVoice { run, .. }
        | Action::RelocateVoice { run, .. } => Some(*run),
        _ => None,
    }
}

/// Whether `action` starts a voice nothing has been heard of.
fn is_new_start(action: &Action) -> bool {
    matches!(
        action,
        Action::StartVoice { .. } | Action::PreviewStart { .. }
    )
}

/// The run whose voice `action` is a command for.
fn run_of(action: &Action) -> Option<RunId> {
    match action {
        Action::Audition { action, .. } => run_of(action),
        Action::LoadVoice { run, .. }
        | Action::LoadVoiceAt { run, .. }
        | Action::UnloadVoice { run, .. }
        | Action::Ramp { run, .. }
        | Action::Picture { run, .. }
        | Action::DuckVoice { run, .. }
        | Action::SetEffects { run, .. }
        | Action::SwitchEffect { run, .. }
        | Action::DevampVoice { run, .. } => Some(*run),
        action => begins(action).or_else(|| silences(action).map(|s| s.1)),
    }
}

impl CueEngine {
    /// Whether some of what is due, or was asked for, waits for the next call. The binary makes it at
    /// once, once it has read what has come meanwhile.
    pub fn is_behind(&self) -> bool {
        self.behind
    }

    /// Whether what the last call handed out was worked out late: it is dated on the sample it belongs
    /// to, before that call's `now`, and the binary carries out all of it together as soon as it can.
    pub fn is_late(&self) -> bool {
        self.last_now < self.clock
    }

    /// Who the next input is from: a person at another computer moves playheads and not what list GO
    /// acts on. Stays until told again.
    pub fn set_guest(&mut self, guest: bool) {
        self.guest_input = guest;
    }

    /// How much a call does before it leaves the rest ([`CALL_WORK`] unless told): less for a computer
    /// that takes longer over it. What comes of a show does not depend on it.
    pub fn set_call_work(&mut self, work: usize) {
        self.call_work = work;
        if let Some(auditions) = &mut self.auditions {
            auditions.call_work = work;
        }
    }

    /// The work the last call did (a cost measure).
    pub fn last_work(&self) -> usize {
        self.spent
    }

    // ----- one call -----

    pub(super) fn call(&mut self, ws: &Workspace, input: Input, now: SampleTime) -> Vec<Action> {
        self.spent = 0;
        self.worked_out = false;
        if now < self.clock {
            // Samples on a clock that has gone back since mean nothing.
            for waiting in &mut self.waiting {
                waiting.at = waiting.at.min(now);
            }
            self.moment_at = self.moment_at.min(now);
        }
        self.clock = now;
        let mut out = Vec::new();
        if !self.behind && stops(&input) && self.is_left() {
            // What falls due with it has a moment of its own, which the stop does not wait for.
            self.begin_moment(self.arrived(Input::Tick), now);
            self.stop_comes = !matches!(input, Input::PauseAll);
            self.work_on(ws, How::Moment, &mut out);
            self.stop_comes = false;
            self.behind = self.in_moment || !self.held.is_empty();
        }
        if !self.behind {
            self.begin_moment(self.arrived(input), now);
            self.work_on(ws, How::Moment, &mut out);
            self.behind = self.in_moment || !self.held.is_empty();
        } else if matches!(input, Input::Tick) {
            self.catch_up(ws, &mut out);
            // The answers to what is handed out late are as late.
            let answers = !out.is_empty() && self.last_now < now;
            self.behind = answers || self.is_left();
        } else {
            self.come_in(ws, input, &mut out);
        }
        out
    }

    fn arrived(&self, input: Input) -> Waiting {
        Waiting {
            input,
            at: self.clock,
            guest: self.guest_input,
            again: false,
            answer: false,
        }
    }

    /// Begins the moment of `next` on `at`.
    fn begin_moment(&mut self, next: Waiting, at: SampleTime) {
        self.moment_at = at;
        self.in_moment = true;
        self.fresh = true;
        self.moved_by.clear();
        self.list_acts.clear();
        self.cart_left = None;
        self.guest = next.guest;
        // One that came earlier than it is worked out.
        self.pressed = self.behind.then_some(next.at);
        self.again = next.again;
        self.with_auditions = self.needs_auditions(&next.input);
        self.input = Some(next.input);
    }

    /// Works on the moment under way for as long as the call has room, and hands it out once done.
    fn work_on(&mut self, ws: &Workspace, how: How, out: &mut Vec<Action>) {
        let input = self.input.take().unwrap_or(Input::Tick);
        let did = self.part(ws, input, self.moment_at, how);
        self.fresh = false;
        self.in_moment = self.has_left();
        if !self.in_moment && self.held.is_empty() {
            self.worked_out = true;
            return out.extend(did);
        }
        self.held.extend(did);
        if self.in_moment {
            self.let_out(out);
        } else if self.spent.saturating_add(self.held.len()) <= self.call_work.max(HELD_MOST) {
            self.hand_out(out);
        }
    }

    /// One call of the show's engine, and of the auditions' where they are concerned.
    fn part(&mut self, ws: &Workspace, input: Input, at: SampleTime, how: How) -> Vec<Action> {
        self.how = how;
        self.with_auditions |= self.needs_auditions(&input);
        let did = if self.with_auditions {
            self.handle_both(ws, input, at)
        } else {
            self.run(ws, input, at)
        };
        self.how = How::Moment;
        did
    }

    /// Whether the moment under way is not worked out yet.
    fn has_left(&self) -> bool {
        self.short
            || self.begun.is_some()
            || (self.awake()).is_some_and(|a| {
                a.short
                    || a.side
                        .as_ref()
                        .is_some_and(|s| !s.asks.is_empty() || s.begin.is_some())
            })
    }

    fn hand_out(&mut self, out: &mut Vec<Action>) {
        out.append(&mut self.held);
        self.worked_out = true;
    }

    /// Keeps what is held in bounds ([`HELD_MOST`]).
    fn let_out(&mut self, out: &mut Vec<Action>) {
        if self.held.len() < HELD_MOST {
            return;
        }
        let (commands, told) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(is_command);
        self.held = commands;
        out.extend::<Vec<Action>>(told);
        if self.held.len() >= HELD_MOST {
            out.append(&mut self.held);
        }
    }

    /// Goes on with what waits until the call is full or something is handed out, which the binary is to
    /// answer first.
    fn catch_up(&mut self, ws: &Workspace, out: &mut Vec<Action>) {
        while out.is_empty() && self.spent < self.call_work {
            if !self.in_moment {
                if !self.held.is_empty() {
                    return self.hand_out(out);
                }
                let Some((next, at)) = self.next_moment() else {
                    return;
                };
                self.begin_moment(next, at);
            }
            self.work_on(ws, How::Moment, out);
        }
    }

    /// Whether anything is left to do up to the clock.
    fn is_left(&self) -> bool {
        let due = (self.next_deadline().into_iter()).chain(self.go_protect_until);
        self.in_moment
            || !self.held.is_empty()
            || !self.waiting.is_empty()
            || self.model_dirty
            || (due.min()).is_some_and(|d| {
                d <= self.config.horizon(self.clock) && self.gone_through.map(|g| g.0) != Some(d)
            })
    }

    /// The moment after the last one: what waits, or a deadline that falls due before it, each on its
    /// own sample. `None`: all is done up to the clock.
    fn next_moment(&mut self) -> Option<(Waiting, SampleTime)> {
        let until = self.waiting.front().map_or(self.clock, |w| w.at);
        let until = until.max(self.last_now);
        let ahead = self.config.horizon(0);
        let due = (self.next_deadline().into_iter())
            .chain(self.go_protect_until)
            .min()
            .filter(|d| *d <= self.config.horizon(until));
        let lag = SampleTime::from(self.config.sample_rate().get() / LAG_PART);
        let at = due.map(|due| {
            (due.saturating_sub(ahead))
                .max(self.clock.saturating_sub(lag))
                .max(self.last_now)
        });
        // One that has been gone through and is still there is not carried out by a tick.
        let again = due.is_some() && self.gone_through == due.zip(at);
        self.gone_through = due.zip(at);
        match at {
            Some(at) if at < until && !again => Some((self.arrived(Input::Tick), at)),
            _ => match self.waiting.pop_front() {
                Some(next) => Some((next, until)),
                None => (due.is_some() && !again || self.model_dirty)
                    .then(|| (self.arrived(Input::Tick), until)),
            },
        }
    }

    // ----- what comes in while something waits -----

    /// Takes `input`: at once, or in its turn.
    fn come_in(&mut self, ws: &Workspace, input: Input, out: &mut Vec<Action>) {
        let mut later = Vec::new();
        let inputs = match input {
            Input::Each { inputs } => inputs,
            input => vec![input],
        };
        for input in inputs {
            match kind(&input) {
                Kind::Turn => later.push(input),
                Kind::Answer => {
                    let answers = self.waiting.iter().take_while(|w| w.answer).count();
                    let answer = Waiting {
                        at: self.last_now,
                        answer: true,
                        ..self.arrived(input)
                    };
                    self.waiting.insert(answers, answer);
                }
                Kind::News => self.aside(ws, input, &BTreeSet::new(), out),
                Kind::Stop(stop) => {
                    let inside = match stop {
                        Stop::Cue(cue) | Stop::PauseCue(cue) => self.with_inside(ws, cue),
                        Stop::All
                        | Stop::ResetAll
                        | Stop::DeviceLost
                        | Stop::PauseAll
                        | Stop::Preview(_) => BTreeSet::new(),
                    };
                    let in_show = matches!(input, Input::InShow(_));
                    later = self.take_along(ws, stop, in_show, &inside, later);
                    match stop {
                        Stop::All | Stop::ResetAll | Stop::DeviceLost | Stop::PauseAll => {
                            self.stop_show(ws, input, in_show, out);
                        }
                        // None is left for it to act on again.
                        Stop::Preview(None) => self.aside(ws, input, &inside, out),
                        Stop::Cue(_) | Stop::PauseCue(_) | Stop::Preview(Some(_)) => {
                            self.wait(std::mem::take(&mut later));
                            let marker = Waiting {
                                again: true,
                                ..self.arrived(input.clone())
                            };
                            self.waiting.push_back(marker);
                            self.aside(ws, input, &inside, out);
                        }
                    }
                }
            }
        }
        self.wait(later);
        self.behind = self.is_left();
    }

    fn wait(&mut self, mut inputs: Vec<Input>) {
        let input = match inputs.pop() {
            None => return,
            Some(input) if inputs.is_empty() => input,
            Some(last) => {
                inputs.push(last);
                Input::Each { inputs }
            }
        };
        let arrived = self.arrived(input);
        self.waiting.push_back(arrived);
    }

    /// What a part of what waits does ([`keep_parts`] takes a batch apart), and whether an audition is
    /// concerned, alone or with the show. In the auditions' own hands a start is an audition's.
    fn does(&self, input: &Input, ws: &Workspace) -> (Does, bool) {
        // A key let go stops the cue or list it held, or starts it afresh.
        let only_stops = |option: SecondTrigger| match option {
            SecondTrigger::Panic | SecondTrigger::Stop | SecondTrigger::HardStop => true,
            SecondTrigger::Nothing
            | SecondTrigger::HardStopAndRestart
            | SecondTrigger::Devamp
            | SecondTrigger::PlayNext
            | SecondTrigger::PlayPrevious => false,
        };
        match input {
            Input::InShow(input) => (self.does(input, ws).0, false),
            Input::Tick
            | Input::Each { .. }
            | Input::EventBegins
            | Input::EventEnds
            | Input::RevertFade { .. }
            | Input::ActionEnded { .. }
            | Input::ActionFailed { .. }
            | Input::StartFailed { .. }
            | Input::AuditionRefused { .. }
            | Input::DevampIgnored { .. }
            | Input::DevampScheduled { .. }
            | Input::TailBegan { .. }
            | Input::TailEnded { .. }
            | Input::ActionLength { .. }
            | Input::ActionLengthUnknown { .. }
            | Input::CueLengths { .. }
            | Input::CuePassLengths { .. }
            | Input::SliceProblems { .. }
            | Input::DeviceMoved { .. }
            | Input::PlanEdited { .. }
            | Input::MediaStatus { .. }
            | Input::PatchStatus { .. }
            | Input::Availability { .. }
            | Input::MediaSound { .. }
            | Input::FontStatus { .. }
            | Input::MidiOutputs { .. }
            | Input::InputStatus { .. } => (Does::Nothing, false),
            Input::PlayheadNext { .. }
            | Input::PlayheadPrevious { .. }
            | Input::PlayheadSequence { .. }
            | Input::SetPlayhead { .. }
            | Input::SetPlayheadByNumber { .. } => (Does::MovesPlayhead, false),
            Input::StopAll
            | Input::HardStopAll
            | Input::Panic
            | Input::PauseAll
            | Input::ResetAll
            | Input::DeviceLost
            | Input::Stop { .. }
            | Input::HardStop { .. }
            | Input::Pause { .. }
            | Input::Reset { .. }
            | Input::PanicCue { .. }
            | Input::PanicCueInBatch { .. }
            | Input::StopPreview { .. } => (Does::Stops, true),
            Input::Go { .. } | Input::GoFrom { .. } | Input::StartList { .. } => {
                (Does::StartsWhatStandsBy, false)
            }
            Input::AuditionGo { .. } | Input::AuditionGoFrom { .. } | Input::ResumeAll => {
                (Does::StartsWhatStandsBy, true)
            }
            Input::Start { cue } => (Does::Starts(*cue), false),
            Input::AuditionStart { cue } | Input::Resume { cue } => (Does::Starts(*cue), true),
            Input::TriggerReleased { cue } => match self.cue_in(ws, *cue) {
                Some(c) if only_stops(c.second_trigger) => (Does::Stops, false),
                _ => (Does::Starts(*cue), false),
            },
            Input::ListTriggerReleased { list } => {
                match ws.cue_lists.iter().find(|l| l.id == *list) {
                    Some(l) if only_stops(l.settings.second_trigger) => (Does::Stops, false),
                    _ => (Does::StartsWhatStandsBy, false),
                }
            }
            Input::Load { cue, .. } => (Does::Loads(*cue), false),
            Input::Seek { cue, .. } => (Does::Moves(*cue), true),
            Input::Preview { cue } => (Does::Previews(*cue), false),
            Input::AuditionPreview { cue } => (Does::Previews(*cue), true),
        }
    }

    /// `cue` and all in it.
    fn with_inside(&self, ws: &Workspace, cue: CueId) -> BTreeSet<CueId> {
        let inside = self.cue_in(ws, cue).map(super::group::descendants);
        inside.into_iter().flatten().chain([cue]).collect()
    }

    /// Drops what `stop` takes along ([`takes`]) of what waits and of what the moment under way has not
    /// applied; the rest of `later`, which came with the stop, before it. `in_show`: a stop of the show
    /// alone takes nothing that concerns an audition.
    fn take_along(
        &mut self,
        ws: &Workspace,
        stop: Stop,
        in_show: bool,
        inside: &BTreeSet<CueId>,
        later: Vec<Input>,
    ) -> Vec<Input> {
        let waiting = std::mem::take(&mut self.waiting);
        let todo = self.todo.take();
        let their_todo = self.auditions.as_mut().and_then(|a| a.todo.take());
        let stays = |i: &Input, theirs: bool| {
            let (does, audition) = self.does(i, ws);
            (in_show && (audition || theirs)) || !takes(stop, does, inside)
        };
        let any = |i: &Input| stays(i, false);
        let waiting = (waiting.into_iter())
            .filter_map(|w| {
                let input = keep_parts(w.input, &any)?;
                Some(Waiting { input, ..w })
            })
            .collect();
        let todo = todo.and_then(|i| keep_parts(i, &any));
        let their_todo = their_todo.and_then(|i| keep_parts(i, &|i: &Input| stays(i, true)));
        let later = keep_all(later, &any);
        (self.waiting, self.todo) = (waiting, todo);
        if let Some(auditions) = &mut self.auditions {
            auditions.todo = their_todo;
        }
        later
    }

    /// Carries out `input` on the sample the engine stands at. In the middle of a moment that is alone,
    /// and only what silences a voice that sounds is told at once, with what the moment held that does so
    /// to one of the cues `stopped`: the rest follows what the moment has done so far.
    fn aside(
        &mut self,
        ws: &Workspace,
        input: Input,
        stopped: &BTreeSet<CueId>,
        out: &mut Vec<Action>,
    ) {
        let mut did = Vec::new();
        if !self.in_moment && self.held.is_empty() {
            self.begin_moment(self.arrived(input), self.last_now);
            self.work_on(ws, How::Moment, &mut did);
            out.append(&mut did);
            did.append(&mut self.held);
        } else {
            did = self.part(ws, input, self.last_now, How::Aside);
        }
        // It may have something due by then.
        self.gone_through = None;
        let new: BTreeSet<RunId> = (self.held.iter().chain(&did)).filter_map(begins).collect();
        let held = std::mem::take(&mut self.held);
        let held = held.into_iter().map(|a| (a, false));
        for (action, now) in held.chain(did.into_iter().map(|a| (a, true))) {
            match silences(&action) {
                Some((cue, run)) if !new.contains(&run) && (now || stopped.contains(&cue)) => {
                    out.push(action);
                }
                _ => self.held.push(action),
            }
        }
    }

    /// Carries out `input`, which stops, pauses or resets everything: what is due does not begin, and a
    /// voice nobody has been told of is never heard. `in_show`: the auditions go on.
    fn stop_show(&mut self, ws: &Workspace, input: Input, in_show: bool, out: &mut Vec<Action>) {
        let pause = kind(&input) == Kind::Stop(Stop::PauseAll);
        let mut todo = vec![self.todo.take()];
        let unheard = |a: &Action| match a {
            Action::Audition { action, .. } => !in_show && is_new_start(action),
            action => is_new_start(action),
        };
        let new: BTreeSet<RunId> = match pause {
            true => BTreeSet::new(),
            false => (self.held.iter())
                .filter(|a| unheard(a))
                .filter_map(begins)
                .collect(),
        };
        self.short = false;
        self.begun = None;
        if let Some(auditions) = self.auditions.as_mut().filter(|_| !in_show) {
            auditions.short = false;
            todo.push(auditions.todo.take());
            if let Some(side) = &mut auditions.side {
                side.asks.clear();
                side.begin = None;
            }
        }
        // What the moment was to do and outlives the stop comes after it.
        for input in todo.into_iter().flatten() {
            let arrived = self.arrived(input);
            self.waiting.push_front(arrived);
        }
        let mut held = std::mem::take(&mut self.held);
        self.begin_moment(self.arrived(input), self.clock);
        let mut did = Vec::new();
        self.work_on(ws, How::First, &mut did);
        held.extend(did);
        held.append(&mut self.held);
        for mut action in held {
            if run_of(&action).is_some_and(|run| new.contains(&run)) {
                // One loaded earlier is let go.
                let start = match &mut action {
                    Action::Audition { action, .. } => &mut **action,
                    action => action,
                };
                let Action::StartVoice { cue, run, .. } = *start else {
                    continue;
                };
                *start = Action::UnloadVoice { cue, run };
            }
            out.push(action);
        }
    }

    // ----- in one engine's part of a call -----

    /// Applies `input` where there is room for it, and keeps what there is none for.
    pub(super) fn take(&mut self, input: Input, cx: &mut Ctx) {
        let mut inputs = match input {
            Input::Tick => return,
            Input::Each { inputs } => inputs.into_iter(),
            Input::InShow(input) => vec![*input].into_iter(),
            input => vec![input].into_iter(),
        };
        while inputs.len() > 0 {
            let waits = inputs.as_slice().first().is_some_and(|i| !stops(i));
            if waits && self.how == How::Moment && self.call_is_full(cx) {
                self.todo = Some(Input::Each {
                    inputs: inputs.collect(),
                });
                return;
            }
            let Some(input) = inputs.next() else { return };
            if self.again && self.how == How::Moment {
                self.stop_again(input, cx);
            } else if !self.done_already(&input) {
                if ends_a_sound(&input) {
                    self.chain_work = self.chain_work.saturating_add(EACH_END);
                }
                self.apply(input, cx);
            }
            self.drain(cx);
        }
    }

    /// Whether the event under way has started the cue already: the binary asked for one that waited
    /// before the event's starts were carried out.
    fn done_already(&self, input: &Input) -> bool {
        self.pressed.is_some()
            && matches!(input, Input::Start { cue } | Input::TriggerReleased { cue }
                if self.event_touched(*cue))
    }

    /// What the call has done so far.
    fn work(&self, cx: &Ctx) -> usize {
        (self.spent).saturating_add(self.own_work(cx))
    }

    fn own_work(&self, cx: &Ctx) -> usize {
        self.slots.work().saturating_add(cx.out.len())
    }

    /// Whether the call has done its share: what is still due waits.
    pub(super) fn call_is_full(&mut self, cx: &Ctx) -> bool {
        if self.how == How::Moment {
            self.short |= self.work(cx) >= self.call_work;
        }
        self.short
    }

    /// Before a part on `now`. What has been left goes on, or it is a new one.
    pub(super) fn begin_part(&mut self, now: SampleTime) {
        if self.short {
            self.repeats.next_part(self.slots.changes(0));
        } else {
            self.repeats.new_call();
        }
        self.slots.new_call();
        if self.how == How::Aside {
            return;
        }
        if !self.short && now != self.last_now {
            self.chain_work = 0;
            self.repeats.new_chain();
        }
        self.short = false;
    }

    pub(super) fn end_part(&mut self, cx: &Ctx) {
        let work = self.own_work(cx);
        self.spent = self.spent.saturating_add(work);
        self.chain_work = self.chain_work.saturating_add(work);
    }

    /// Whether the start of `cue` is one more lap of a cycle, and is cut; told once for each cue.
    pub(super) fn is_cut(&mut self, cue: &Cue, cx: &mut Ctx) -> bool {
        let had = self.repeats.turns_of(cue.id);
        let cut = self.has_had_its_turns(cue, cx);
        if cut && self.repeats.tell(cue.id) {
            cx.warn(EngineWarning::ChainLimit {
                cue: cue.id,
                limit: had,
            });
        }
        cut
    }

    pub(super) fn has_had_its_turns(&self, cue: &Cue, cx: &Ctx) -> bool {
        if self.repeats.turns_of(cue.id) < FEW_TURNS {
            return false;
        }
        let work = self.chain_work.saturating_add(self.work(cx));
        // What a stop silences was started by a cue that is cut, so it has nothing to do soon. Were
        // that ever not so, twice the work is the end.
        work >= 2 * CHAIN_WORK || (work >= CHAIN_WORK && !self.would_silence(cue, cx.ws))
    }

    /// A stop that acted as it came, for what has started since of what was asked for before it.
    fn stop_again(&mut self, input: Input, cx: &mut Ctx) {
        match input {
            Input::PanicCue { cue } | Input::PanicCueInBatch { cue } => self.panic_tree(cue, cx),
            // What fades out already keeps its fade.
            Input::Stop {
                cue,
                fade_out: Some(fade),
            } => {
                let mut cues = self.inside(cue, cx);
                cues.insert(0, cue);
                self.with_ducks_held(cx, |e, cx| {
                    for cue in cues.into_iter().rev() {
                        if (e.slots.get(&cue)).is_some_and(super::others::can_be_stopped) {
                            e.stop_one(cue, StopHow::Fade(fade), cx);
                        }
                    }
                });
            }
            input => self.apply(input, cx),
        }
    }

    /// The sample at which what is carried out was asked for.
    pub(super) fn pressed(&self, cx: &Ctx) -> SampleTime {
        self.pressed.unwrap_or(cx.now)
    }

    /// The cue index and workspace say what a list holds: reading it is work of the call.
    pub(super) fn look_at_list(&mut self, list: crate::model::CueListId, ws: &Workspace) {
        let cues = (ws.cue_lists.iter().find(|l| l.id == list)).map_or(0, |l| l.cues.len());
        self.slots.look(cues / 32);
    }
}
