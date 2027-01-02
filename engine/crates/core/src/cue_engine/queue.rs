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
//! A stop, pause, panic or reset has its turn in the line like all else, once all that was asked for before
//! it is done and handed out, so the show ends as if nothing had waited. What sounds or begins meanwhile is
//! silenced by the binary, which asks how many are not over yet ([`CueEngine::stops`],
//! [`CueEngine::stops_of_all`]). A stop of everything also takes along the GOs, and the starts that would
//! only have run ([`goes_with_a_stop_of_all`](CueEngine::goes_with_a_stop_of_all)).
//!
//! So that a cycle with no waits never holds a GO for long, the cues that have had [`FEW_TURNS`] are cut
//! once a moment's work comes to [`CHAIN_WORK`]. Not one that would still stop or pause something, and
//! nothing in a show that is only big: its cues have a turn or two each.

use std::collections::BTreeSet;

use crate::cue::{ContinueMode, Cue, CueKind, TargetType};
use crate::model::{CueId, Workspace};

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
    /// There is a stop in it; it is one of everything.
    stops: bool,
    all: bool,
    /// Its number, if it asks for something.
    ask: Option<u64>,
    /// It answers what was handed out last.
    answer: bool,
}

/// How a call goes about an input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum How {
    /// With all that is due, before and after it.
    #[default]
    Moment,
    /// Alone, while a moment or more wait.
    Aside,
}

/// What an input is to what waits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Stops or resets everything: in its turn, and what waits and would only run goes.
    All,
    /// Stops, pauses or resets something: in its turn.
    Stop,
    /// Says how things are: at once.
    News,
    /// Starts, loads or moves something: in its turn.
    Turn,
    /// Answers what was handed out last: before what was asked for since.
    Answer,
}

/// Whether two stops of everything are the same but for how long they fade: after two panics a third
/// does nothing, whatever its time.
fn same_stop(a: &Input, b: &Input) -> bool {
    a == b || matches!((a, b), (Input::Panic { .. }, Input::Panic { .. }))
}

fn kind(input: &Input) -> Kind {
    match input {
        // The auditions go on: it has its turn.
        Input::InShow(input) => match kind(input) {
            Kind::All => Kind::Stop,
            kind => kind,
        },
        Input::StopAll | Input::HardStopAll | Input::Panic { .. } | Input::ResetAll => Kind::All,
        Input::PauseAll | Input::DeviceLost => Kind::Stop,
        Input::Stop { .. }
        | Input::HardStop { .. }
        | Input::Pause { .. }
        | Input::Reset { .. }
        | Input::PanicCue { .. }
        | Input::PanicCueInBatch { .. }
        | Input::StopPreview { .. } => Kind::Stop,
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
        | Input::Scrub { .. }
        | Input::PlaylistSkip { .. }
        | Input::PlaylistGo { .. }
        | Input::Preview { .. }
        | Input::RevertFade { .. }
        | Input::SetLive { .. }
        | Input::PlayheadNext { .. }
        | Input::PlayheadPrevious { .. }
        | Input::PlayheadSequence { .. }
        | Input::SetPlayhead { .. }
        | Input::SetPlayheadByNumber { .. }
        | Input::GoToList { .. } => Kind::Turn,
    }
}

/// Whether the input stops, pauses or resets something.
fn stops(input: &Input) -> bool {
    match input {
        Input::Each { inputs } => inputs.iter().any(stops),
        input => matches!(kind(input), Kind::All | Kind::Stop),
    }
}

/// Whether the input asks for something: it starts, loads, moves, stops or resets something, and is no word
/// of what the binary did.
fn asks(input: &Input) -> bool {
    match input {
        Input::InShow(input) => asks(input),
        Input::Each { inputs } => inputs.iter().any(asks),
        Input::EventBegins
        | Input::EventEnds
        | Input::ActionEnded { .. }
        | Input::ActionFailed { .. }
        | Input::DeviceLost => false,
        input => matches!(kind(input), Kind::All | Kind::Stop | Kind::Turn),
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
        | Action::Went { .. }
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

/// `more` after `actions`, not copied where there are none yet: a moment can have tens of thousands.
fn add(actions: &mut Vec<Action>, more: Vec<Action>) {
    if actions.is_empty() {
        *actions = more;
    } else {
        actions.extend(more);
    }
}

/// The run whose voice `action` ends or holds.
fn silences(action: &Action) -> Option<RunId> {
    match action {
        Action::Audition { action, .. } => silences(action),
        Action::StopVoice { run, .. }
        | Action::PauseVoice { run, .. }
        | Action::PreviewStop { run, .. } => Some(*run),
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

impl CueEngine {
    /// Whether some of what is due, or was asked for, waits for the next call. The binary makes it at
    /// once, once it has read what has come meanwhile.
    pub fn is_behind(&self) -> bool {
        self.behind
    }

    /// How many stops of everything (Stop All, Hard Stop All, Panic, Reset All) were given and not handed
    /// out yet. Nothing that comes after one is handed out with it.
    pub fn stops_of_all(&self) -> usize {
        self.stops_of_all
    }

    /// How many inputs with a stop, pause or reset in them were given, ever, and how many of those were
    /// handed out: in order, one a call.
    pub fn stops(&self) -> (u64, u64) {
        (self.stops_given, self.stops_done)
    }

    /// The number of the last input that asked for something (they count from 1), and that of the first that is
    /// not worked out and handed out yet. While there is one, nothing here is yet as whoever gave it will
    /// find it.
    pub fn asks(&self) -> (u64, Option<u64>) {
        let under_way = self.ask.filter(|_| self.ask_left);
        let left = under_way.or_else(|| self.waiting.iter().find_map(|w| w.ask));
        (self.asks_given, left)
    }

    /// Which input the last call's actions come of, by that number; `None`: of none that asked.
    pub fn ask_of_last(&self) -> Option<u64> {
        self.ask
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
            // What falls due with it comes before it.
            self.begin_moment(self.arrived(Input::Tick), now);
            self.work_on(ws, &mut out);
            // What it armed is for the binary to set first.
            let arms =
                |a: &Action| matches!(a, Action::SetArmed { .. } | Action::SetListArmed { .. });
            self.behind = self.in_moment || !self.held.is_empty() || out.iter().any(arms);
        }
        if !self.behind {
            let all = kind(&input) == Kind::All;
            self.stops_of_all += usize::from(all);
            let stops = stops(&input);
            self.stops_given += u64::from(stops);
            let next = Waiting {
                stops,
                all,
                ask: self.new_ask(&input),
                ..self.arrived(input)
            };
            self.begin_moment(next, now);
            self.work_on(ws, &mut out);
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
            stops: false,
            all: false,
            ask: None,
            answer: false,
        }
    }

    fn new_ask(&mut self, input: &Input) -> Option<u64> {
        asks(input).then(|| {
            self.asks_given += 1;
            self.asks_given
        })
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
        self.stops_all = next.all;
        (self.ask, self.ask_left) = (next.ask, next.ask.is_some());
        self.stop_under_way |= next.stops;
        self.with_auditions = self.needs_auditions(&next.input);
        self.input = Some(next.input);
    }

    /// Works on the moment under way for as long as the call has room, and hands it out once done.
    fn work_on(&mut self, ws: &Workspace, out: &mut Vec<Action>) {
        let input = self.input.take().unwrap_or(Input::Tick);
        let did = self.part(ws, input, self.moment_at, How::Moment);
        self.fresh = false;
        self.in_moment = self.has_left();
        // Of one call: there is nothing to put off.
        let whole = self.held.is_empty();
        add(&mut self.held, did);
        if self.in_moment {
            return self.let_out(out);
        }
        if std::mem::take(&mut self.stops_all) {
            self.stops_over += 1;
        }
        let much = self.spent.saturating_add(self.held.len()) > self.call_work.max(HELD_MOST);
        if whole || !much || self.held.is_empty() {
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
        add(out, std::mem::take(&mut self.held));
        self.ask_left = false;
        self.stops_of_all -= std::mem::take(&mut self.stops_over).min(self.stops_of_all);
        self.stops_done += u64::from(std::mem::take(&mut self.stop_under_way));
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
        // What comes after a stop is for the binary to hear of once that is over.
        let stops = self.stops_done;
        while out.is_empty() && self.spent < self.call_work && self.stops_done == stops {
            if !self.in_moment {
                if !self.held.is_empty() {
                    return self.hand_out(out);
                }
                let Some((next, at)) = self.next_moment() else {
                    return;
                };
                self.begin_moment(next, at);
            }
            self.work_on(ws, out);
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
        // What falls due with a stop comes before it.
        let stops = self.waiting.front().is_some_and(|w| w.stops);
        match at {
            Some(at) if (at < until || stops && at == until) && !again => {
                Some((self.arrived(Input::Tick), at))
            }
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
        // The answers go first, in the order they come. Counted once: a GO on thousands of sounds can
        // come back with an answer for each.
        let mut answers = self.waiting.iter().take_while(|w| w.answer).count();
        for input in inputs {
            match kind(&input) {
                Kind::Turn | Kind::Stop => later.push(input),
                Kind::Answer => {
                    let answer = Waiting {
                        at: self.last_now,
                        answer: true,
                        ..self.arrived(input)
                    };
                    self.waiting.insert(answers, answer);
                    answers += 1;
                }
                Kind::News => self.aside(ws, input, out),
                Kind::All => {
                    self.wait(std::mem::take(&mut later));
                    self.take_along(ws, &input);
                    // More of the same than a second press do nothing.
                    let last = self.waiting.iter().rev().take(2);
                    if last
                        .filter(|w| w.all && same_stop(&w.input, &input))
                        .count()
                        < 2
                    {
                        self.wait(vec![input]);
                    }
                }
            }
        }
        self.wait(later);
        self.behind = self.is_left();
    }

    /// Puts `inputs`, which came together, at the end of the line.
    fn wait(&mut self, mut inputs: Vec<Input>) {
        let input = match inputs.pop() {
            None => return,
            Some(input) if inputs.is_empty() => input,
            Some(last) => {
                inputs.push(last);
                Input::Each { inputs }
            }
        };
        let (stops, all) = (stops(&input), kind(&input) == Kind::All);
        self.stops_given += u64::from(stops);
        self.stops_of_all += usize::from(all);
        let arrived = Waiting {
            stops,
            all,
            ask: self.new_ask(&input),
            ..self.arrived(input)
        };
        self.waiting.push_back(arrived);
    }

    /// Whether what `input` asked for goes with `stop`, a stop of everything asked for after it: it
    /// would only have made cues run, or loaded or stopped some.
    fn goes_with_a_stop_of_all(&self, input: &Input, stop: &Input, ws: &Workspace) -> bool {
        match input {
            Input::InShow(input) => self.goes_with_a_stop_of_all(input, stop, ws),
            // Taken part by part ([`keep_parts`]).
            Input::Each { .. } => false,
            Input::Tick
            | Input::EventBegins
            | Input::EventEnds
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
            | Input::InputStatus { .. } => false,
            // What they put back stays so, and what stops has its turn.
            Input::Reset { .. }
            | Input::RevertFade { .. }
            | Input::SetLive { .. }
            | Input::StopAll
            | Input::HardStopAll
            | Input::Panic { .. }
            | Input::PauseAll
            | Input::ResetAll
            | Input::DeviceLost
            | Input::Stop { .. }
            | Input::HardStop { .. }
            | Input::Pause { .. }
            | Input::PanicCue { .. }
            | Input::PanicCueInBatch { .. }
            | Input::StopPreview { .. } => false,
            // No stop or reset takes the operator back to another list.
            Input::GoToList { .. } => false,
            Input::PlayheadNext { .. }
            | Input::PlayheadPrevious { .. }
            | Input::PlayheadSequence { .. }
            | Input::SetPlayhead { .. }
            | Input::SetPlayheadByNumber { .. } => matches!(stop, Input::ResetAll),
            Input::Start { cue } | Input::AuditionStart { cue } => !self.lasts(ws, *cue),
            // The playhead stays with it.
            Input::Go { .. }
            | Input::GoFrom { .. }
            | Input::AuditionGo { .. }
            | Input::AuditionGoFrom { .. }
            | Input::StartList { .. }
            | Input::TriggerReleased { .. }
            | Input::ListTriggerReleased { .. }
            | Input::Resume { .. }
            | Input::ResumeAll
            | Input::Load { .. }
            | Input::Seek { .. }
            | Input::Scrub { .. }
            | Input::PlaylistSkip { .. }
            | Input::PlaylistGo { .. }
            | Input::Preview { .. }
            | Input::AuditionPreview { .. } => true,
        }
    }

    /// Whether a start of `cue` does something that outlives a stop of everything: arms, moves a
    /// playhead, sets what a cue acts on or how it looks, or sends a message. By itself, by a cue in it, by
    /// one it continues into, or by one they start.
    fn lasts(&self, ws: &Workspace, cue: CueId) -> bool {
        let after = |cue| {
            let rest = self.after(ws, cue).unwrap_or_default();
            rest.iter().find(|c| !self.is_skipped(c)).map(|c| c.id)
        };
        let mut seen = BTreeSet::from([cue]);
        let mut left = vec![cue];
        while let Some(cue) = left.pop() {
            let Some(model) = self.cue_in(ws, cue) else {
                // A cue list: its playhead moves.
                return true;
            };
            let mut next = super::group::descendants(model);
            if model.continue_mode != ContinueMode::DoNotContinue {
                next.extend(after(cue));
            }
            match model.kind {
                CueKind::Audio { .. }
                | CueKind::Mic { .. }
                | CueKind::Video { .. }
                | CueKind::Text { .. }
                | CueKind::Group { .. }
                | CueKind::Wait { .. }
                | CueKind::Memo
                | CueKind::Stop { .. }
                | CueKind::Pause { .. }
                | CueKind::Load { .. } => {}
                // It starts the cue after it, if it says so.
                CueKind::Devamp { .. } => {
                    next.extend(after(cue));
                }
                CueKind::Start { .. } => next.extend(self.acts_on(model)),
                // The level of an output patch stays.
                CueKind::Fade {
                    target_type: TargetType::Cue,
                    ..
                } => {}
                CueKind::Fade { .. }
                | CueKind::Reset { .. }
                | CueKind::GoTo { .. }
                | CueKind::Arm { .. }
                | CueKind::Disarm { .. }
                | CueKind::Target { .. }
                | CueKind::Network { .. }
                | CueKind::Timecode { .. }
                | CueKind::Midi { .. } => return true,
            }
            left.extend(next.into_iter().filter(|cue| seen.insert(*cue)));
        }
        false
    }

    /// Drops what goes with `stop` of what waits and of what the moment under way has not applied.
    fn take_along(&mut self, ws: &Workspace, stop: &Input) {
        let waiting = std::mem::take(&mut self.waiting);
        let todo = self.todo.take();
        let their_todo = self.auditions.as_mut().and_then(|a| a.todo.take());
        let stays = |i: &Input| !self.goes_with_a_stop_of_all(i, stop, ws);
        let waiting = (waiting.into_iter())
            .filter_map(|w| {
                let input = keep_parts(w.input, &stays)?;
                Some(Waiting { input, ..w })
            })
            .collect();
        let todo = todo.and_then(|i| keep_parts(i, &stays));
        let their_todo = their_todo.and_then(|i| keep_parts(i, &stays));
        (self.waiting, self.todo) = (waiting, todo);
        if let Some(auditions) = &mut self.auditions {
            auditions.todo = their_todo;
        }
    }

    /// Carries out `input`, which is news, on the sample the engine stands at. In the middle of a moment
    /// that is alone, and only what silences a voice that sounds is told at once: the rest follows what the
    /// moment has done so far.
    fn aside(&mut self, ws: &Workspace, input: Input, out: &mut Vec<Action>) {
        let mut did = Vec::new();
        if !self.in_moment && self.held.is_empty() {
            self.begin_moment(self.arrived(input), self.last_now);
            self.work_on(ws, &mut did);
            out.append(&mut did);
            did.append(&mut self.held);
        } else {
            did = self.part(ws, input, self.last_now, How::Aside);
        }
        // It may have something due by then.
        self.gone_through = None;
        let new: BTreeSet<RunId> = (self.held.iter().chain(&did)).filter_map(begins).collect();
        for action in did {
            match silences(&action) {
                Some(run) if !new.contains(&run) => out.push(action),
                _ => self.held.push(action),
            }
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
            if !self.done_already(&input) {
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
