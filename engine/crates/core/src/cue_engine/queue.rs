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
//! A stop, pause, panic or reset is heard at once and has its turn in the line like all else, so what was
//! asked for before it is done first, and nothing it covers that begins on the way there is handed out
//! before it. Only a stop of everything acts there and then, and takes along the starts that would only
//! have run ([`goes_with_a_stop_of_all`](CueEngine::goes_with_a_stop_of_all)).
//!
//! So that a cycle with no waits never holds a GO for long, the cues that have had [`FEW_TURNS`] are cut
//! once a moment's work comes to [`CHAIN_WORK`]. Not one that would still stop or pause something, and
//! nothing in a show that is only big: its cues have a turn or two each.

use std::collections::{BTreeMap, BTreeSet};

use crate::cue::{ContinueMode, Cue, CueKind, TargetType};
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
    /// A stop of everything that has acted already: it acts again where it stands, on what has begun
    /// since of what was asked for before it.
    again: bool,
    /// What the stops in it silence.
    covers: Option<Covers>,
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
    /// Stops or resets everything: at once, and what waits and would only run goes.
    All,
    /// Stops, pauses or resets something: heard at once, done in its turn.
    Stop(Reach),
    /// Says how things are: at once.
    News,
    /// Starts, loads or moves something: in its turn.
    Turn,
    /// Answers what was handed out last: before what was asked for since.
    Answer,
}

/// What a stop reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// Every cue and preview.
    Everything,
    /// A cue and what is in it; not their previews.
    Cue(CueId),
    /// One cue's preview, or all of them.
    Preview(Option<CueId>),
}

/// What stops silence, each counted: a cue stands for all in it. Of what those that wait cover, nothing that
/// begins before their turn is handed out.
#[derive(Clone, Debug, Default)]
pub(super) struct Covers {
    everything: usize,
    /// All but the auditions.
    show: usize,
    cues: BTreeMap<CueId, usize>,
    /// In the show alone.
    in_show: BTreeMap<CueId, usize>,
    all_previews: usize,
    previews: BTreeMap<CueId, usize>,
}

impl Covers {
    fn add(&mut self, other: &Self) {
        self.everything += other.everything;
        self.show += other.show;
        self.all_previews += other.all_previews;
        for (all, new) in [
            (&mut self.cues, &other.cues),
            (&mut self.in_show, &other.in_show),
            (&mut self.previews, &other.previews),
        ] {
            for (cue, n) in new {
                *all.entry(*cue).or_default() += n;
            }
        }
    }

    fn remove(&mut self, other: &Self) {
        self.everything = self.everything.saturating_sub(other.everything);
        self.show = self.show.saturating_sub(other.show);
        self.all_previews = self.all_previews.saturating_sub(other.all_previews);
        for (all, gone) in [
            (&mut self.cues, &other.cues),
            (&mut self.in_show, &other.in_show),
            (&mut self.previews, &other.previews),
        ] {
            for (cue, n) in gone {
                if let Some(left) = all.get_mut(cue) {
                    *left = left.saturating_sub(*n);
                    if *left == 0 {
                        all.remove(cue);
                    }
                }
            }
        }
    }
}

fn kind(input: &Input) -> Kind {
    match input {
        // The auditions go on: it has its turn.
        Input::InShow(input) => match kind(input) {
            Kind::All => Kind::Stop(Reach::Everything),
            kind => kind,
        },
        Input::StopAll | Input::HardStopAll | Input::Panic | Input::ResetAll => Kind::All,
        Input::PauseAll | Input::DeviceLost => Kind::Stop(Reach::Everything),
        Input::Stop { cue, .. }
        | Input::HardStop { cue }
        | Input::Pause { cue }
        | Input::Reset { cue }
        | Input::PanicCue { cue }
        | Input::PanicCueInBatch { cue } => Kind::Stop(Reach::Cue(*cue)),
        Input::StopPreview { cue } => Kind::Stop(Reach::Preview(*cue)),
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
        input => matches!(kind(input), Kind::All | Kind::Stop(_)),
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

/// The run whose voice `action` begins from another's.
fn begins_from(action: &Action) -> Option<RunId> {
    match action {
        Action::Audition { action, .. } => begins_from(action),
        Action::ResumeVoice { paused, .. } => Some(*paused),
        Action::SeekVoice { from, .. } | Action::RelocateVoice { from, .. } => Some(*from),
        _ => None,
    }
}

/// Whether `early` has done to its voice what `action` is to do.
fn is_as_heard(early: &Action, action: &Action) -> bool {
    match (early, action) {
        (Action::Audition { action: early, .. }, Action::Audition { action, .. }) => {
            is_as_heard(early, action)
        }
        (Action::PauseVoice { run: a, .. }, Action::PauseVoice { run: b, .. }) => a == b,
        (
            Action::StopVoice {
                run: a,
                fade: f,
                ring: r,
                ..
            },
            Action::StopVoice {
                run: b,
                fade: g,
                ring: q,
                ..
            },
        ) => a == b && f == g && r == q,
        (
            Action::PreviewStop {
                run: a, fade: f, ..
            },
            Action::PreviewStop {
                run: b, fade: g, ..
            },
        ) => a == b && f == g,
        _ => false,
    }
}

/// `out` without the voices of `late`, whose start was kept back, that are stopped in it: nobody has heard
/// them. Any other that begins and is stopped at one moment does so.
fn without_unheard(out: Vec<Action>, late: &BTreeSet<RunId>) -> Vec<Action> {
    let on: BTreeSet<RunId> = out.iter().filter_map(begins_from).collect();
    let cut: BTreeSet<RunId> = (out.iter())
        .filter(|a| stops_voice(a))
        .filter_map(silences)
        .map(|(_, run)| run)
        .filter(|run| late.contains(run) && !on.contains(run))
        .collect();
    unheard(out, &cut)
}

/// `out` with the runs `cut` never begun: one loaded earlier is let go.
fn unheard(out: Vec<Action>, cut: &BTreeSet<RunId>) -> Vec<Action> {
    let mut left = Vec::with_capacity(out.len());
    for mut action in out {
        if run_of(&action).is_some_and(|run| cut.contains(&run)) {
            let start = match &mut action {
                Action::Audition { action, .. } => &mut **action,
                action => action,
            };
            let Action::StartVoice { cue, run, .. } = *start else {
                continue;
            };
            *start = Action::UnloadVoice { cue, run };
        }
        left.push(action);
    }
    left
}

/// Whether `action` sends a message.
fn sends(action: &Action) -> bool {
    match action {
        Action::Audition { action, .. } => sends(action),
        action => matches!(action, Action::SendOsc { .. } | Action::SendMidi { .. }),
    }
}

/// Whether `action` stops a voice, at once or with a fade.
fn stops_voice(action: &Action) -> bool {
    match action {
        Action::Audition { action, .. } => stops_voice(action),
        Action::StopVoice { .. } | Action::PreviewStop { .. } => true,
        _ => false,
    }
}

/// [`is_new_start`], of an audition too.
fn is_new(action: &Action) -> bool {
    match action {
        Action::Audition { action, .. } => is_new(action),
        action => is_new_start(action),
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
        if !stops(&input) {
            self.ahead = None;
        }
        let mut out = Vec::new();
        if !self.behind && stops(&input) && self.is_left() {
            // What falls due with it has a moment of its own, which the stop does not wait for.
            self.begin_moment(self.arrived(Input::Tick), now);
            self.stop_comes = kind(&input) == Kind::All;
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
        if !self.behind {
            self.hushed.clear();
            self.ahead = None;
        }
        out
    }

    fn arrived(&self, input: Input) -> Waiting {
        Waiting {
            input,
            at: self.clock,
            guest: self.guest_input,
            again: false,
            covers: None,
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
        self.asked = self.starts_asked(&next.input);
        self.input = Some(next.input);
    }

    /// What `input` is to start by itself, each with the start of that cue.
    fn starts_asked(&self, input: &Input) -> Vec<(Input, Input)> {
        let by_go = |list| self.playhead(list);
        let show = |cue| Input::Start { cue };
        let audition = |cue| Input::AuditionStart { cue };
        let start = match input {
            Input::Each { inputs } => {
                return inputs.iter().flat_map(|i| self.starts_asked(i)).collect();
            }
            Input::InShow(input) => return self.starts_asked(input),
            Input::Start { .. } | Input::AuditionStart { .. } => Some(input.clone()),
            Input::Go { list } | Input::StartList { list, .. } => by_go(*list).map(show),
            Input::GoFrom { cue, .. } => Some(show(*cue)),
            Input::AuditionGo { list } => by_go(*list).map(audition),
            Input::AuditionGoFrom { cue, .. } => Some(audition(*cue)),
            _ => None,
        };
        start
            .map(|start| (input.clone(), start))
            .into_iter()
            .collect()
    }

    /// Works on the moment under way for as long as the call has room, and hands it out once done.
    fn work_on(&mut self, ws: &Workspace, how: How, out: &mut Vec<Action>) {
        let input = self.input.take().unwrap_or(Input::Tick);
        let did = self.part(ws, input, self.moment_at, how);
        self.fresh = false;
        self.in_moment = self.has_left();
        if !self.in_moment && self.held.is_empty() {
            self.worked_out = true;
            return out.extend(self.sift(ws, did));
        }
        self.held.extend(did);
        if self.in_moment {
            self.let_out(ws, out);
        } else if self.spent.saturating_add(self.held.len()) <= self.call_work.max(HELD_MOST) {
            self.hand_out(ws, out);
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

    fn hand_out(&mut self, ws: &Workspace, out: &mut Vec<Action>) {
        let held = std::mem::take(&mut self.held);
        out.extend(self.sift(ws, held));
        self.worked_out = true;
    }

    /// `held` as it may go out: without what a stop that waits covers and that begins, which stays until
    /// that has had its turn (`kept`), and without what has been heard already.
    fn sift(&mut self, ws: &Workspace, held: Vec<Action>) -> Vec<Action> {
        // Voices may have changed since.
        self.ahead = None;
        let held = if self.hushed.is_empty() {
            held
        } else {
            let known = |a: &Action| {
                let of = silences(a).and_then(|(_, run)| self.hushed.get(&run));
                of.is_some_and(|early| early.iter().any(|early| is_as_heard(early, a)))
            };
            held.into_iter().filter(|a| !known(a)).collect()
        };
        // What is kept is gone through again only once a stop has had its turn.
        let kept = match std::mem::take(&mut self.uncovered) {
            true => {
                self.kept_runs.clear();
                std::mem::take(&mut self.kept)
            }
            false => Vec::new(),
        };
        self.spent = self.spent.saturating_add(kept.len() / 8);
        let late: BTreeSet<RunId> = kept
            .iter()
            .filter(|a| is_new(a))
            .filter_map(begins)
            .collect();
        let mut out = Vec::with_capacity(held.len());
        for action in kept.into_iter().chain(held) {
            let of = [run_of(&action), begins_from(&action)];
            let follows = of.iter().flatten().any(|run| self.kept_runs.contains(run));
            let begun = begins(&action);
            if follows || (begun.is_some() && self.is_covered(ws, &self.covered, &action)) {
                self.kept_runs.extend(begun);
                self.kept.push(action);
            } else {
                out.push(action);
            }
        }
        if late.is_empty() {
            return out;
        }
        without_unheard(out, &late)
    }

    /// Whether the voice `action` begins or silences is of what `covers` says.
    fn is_covered(&self, ws: &Workspace, covers: &Covers, action: &Action) -> bool {
        let (action, audition) = match action {
            Action::Audition { action, .. } => (&**action, true),
            action => (action, false),
        };
        if covers.everything > 0 || (covers.show > 0 && !audition) {
            return true;
        }
        let holds = |cues: &BTreeMap<CueId, usize>, cue: &CueId| {
            !cues.is_empty()
                && (cues.contains_key(cue)
                    || (self.groups_around(ws, *cue).iter()).any(|g| cues.contains_key(g)))
        };
        match action {
            Action::PreviewStart { cue, .. } | Action::PreviewStop { cue, .. } => {
                covers.all_previews > 0 || holds(&covers.previews, cue)
            }
            Action::StartVoice { cue, .. }
            | Action::ResumeVoice { cue, .. }
            | Action::SeekVoice { cue, .. }
            | Action::RelocateVoice { cue, .. }
            | Action::StopVoice { cue, .. }
            | Action::PauseVoice { cue, .. } => {
                holds(&covers.cues, cue) || (!audition && holds(&covers.in_show, cue))
            }
            _ => false,
        }
    }

    /// Keeps what is held in bounds ([`HELD_MOST`]).
    fn let_out(&mut self, ws: &Workspace, out: &mut Vec<Action>) {
        if self.held.len() < HELD_MOST {
            return;
        }
        let (commands, told) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(is_command);
        self.held = commands;
        out.extend::<Vec<Action>>(told);
        if self.held.len() >= HELD_MOST {
            // Messages of it go out: it is not done twice.
            self.asked.clear();
            let held = std::mem::take(&mut self.held);
            out.extend(self.sift(ws, held));
        }
    }

    /// Goes on with what waits until the call is full or something is handed out, which the binary is to
    /// answer first.
    fn catch_up(&mut self, ws: &Workspace, out: &mut Vec<Action>) {
        while out.is_empty() && self.spent < self.call_work {
            if !self.in_moment {
                if !self.held.is_empty() {
                    return self.hand_out(ws, out);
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
                Some(next) => {
                    if let Some(covers) = &next.covers {
                        self.covered.remove(covers);
                        self.uncovered = true;
                    }
                    Some((next, until))
                }
                None => (due.is_some() && !again || self.model_dirty)
                    .then(|| (self.arrived(Input::Tick), until)),
            },
        }
    }

    // ----- what comes in while something waits -----

    /// Takes `input`: at once, or in its turn.
    fn come_in(&mut self, ws: &Workspace, input: Input, out: &mut Vec<Action>) {
        let mut later = Vec::new();
        // Heard together: each call of the engine looks at every cue that runs.
        let mut heard = Vec::new();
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
                Kind::News => self.aside(ws, input, &Covers::default(), out),
                Kind::All => {
                    if !heard.is_empty() {
                        let inputs = std::mem::take(&mut heard);
                        self.hush(ws, Input::Each { inputs }, out);
                    }
                    later.retain(|i| !self.goes_with_a_stop_of_all(i, &input, ws));
                    self.wait(std::mem::take(&mut later));
                    let again = self.cut_short(ws, &input);
                    self.take_along(ws, &input);
                    let marker = Waiting {
                        again: true,
                        covers: Self::covers(&input),
                        ..self.arrived(input.clone())
                    };
                    self.stop_show(ws, input, again, out);
                    if self.waiting.iter().any(|w| !w.answer) {
                        self.queue(marker);
                    }
                }
                Kind::Stop(_) => {
                    heard.push(input.clone());
                    later.push(input);
                }
            }
        }
        if !heard.is_empty() {
            self.hush(ws, Input::Each { inputs: heard }, out);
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
        let covers = Self::covers(&input);
        let arrived = Waiting {
            covers,
            ..self.arrived(input)
        };
        self.queue(arrived);
    }

    /// What the stops in `input` silence.
    fn covers(input: &Input) -> Option<Covers> {
        let mut covers = Covers::default();
        let mut stops = false;
        let parts = match input {
            Input::Each { inputs } => inputs.as_slice(),
            input => std::slice::from_ref(input),
        };
        for part in parts {
            let in_show = matches!(part, Input::InShow(_));
            let reach = match kind(part) {
                Kind::All => Reach::Everything,
                Kind::Stop(reach) => reach,
                Kind::News | Kind::Turn | Kind::Answer => continue,
            };
            stops = true;
            match reach {
                Reach::Everything if in_show => covers.show += 1,
                Reach::Everything => covers.everything += 1,
                Reach::Cue(cue) if in_show => *covers.in_show.entry(cue).or_default() += 1,
                Reach::Cue(cue) => *covers.cues.entry(cue).or_default() += 1,
                Reach::Preview(None) => covers.all_previews += 1,
                Reach::Preview(Some(cue)) => *covers.previews.entry(cue).or_default() += 1,
            }
        }
        stops.then_some(covers)
    }

    /// Puts `waiting` at the end of the line.
    fn queue(&mut self, waiting: Waiting) {
        if let Some(covers) = &waiting.covers {
            self.covered.add(covers);
        }
        self.waiting.push_back(waiting);
    }

    /// Silences at once what `stop`, which has its turn later, silences of what sounds now: what a copy
    /// of the engine does that carries it out here.
    fn hush(&mut self, ws: &Workspace, stop: Input, out: &mut Vec<Action>) {
        let mut ahead = match self.ahead.take() {
            Some(ahead) if !self.model_dirty => ahead,
            _ => {
                let kept = std::mem::take(&mut self.kept);
                // It does nothing of what waits: its cost must not grow with that.
                let waiting = std::mem::take(&mut self.waiting);
                let hushed = std::mem::take(&mut self.hushed);
                let covered = std::mem::take(&mut self.covered);
                let (todo, asked) = (self.todo.take(), std::mem::take(&mut self.asked));
                let mut ahead = Box::new(self.clone());
                ahead.held.splice(0..0, kept.iter().cloned());
                ahead.kept_runs.clear();
                (self.kept, self.waiting, self.hushed) = (kept, waiting, hushed);
                (self.todo, self.asked, self.covered) = (todo, asked, covered);
                ahead
            }
        };
        let mut did = Vec::new();
        let covers = Self::covers(&stop).unwrap_or_default();
        ahead.aside(ws, stop, &covers, &mut did);
        for action in did {
            let Some((_, run)) = silences(&action) else {
                continue;
            };
            let early = self.hushed.entry(run).or_default();
            if !early.iter().any(|early| is_as_heard(early, &action)) {
                early.push(action.clone());
                out.push(action);
            }
        }
        self.ahead = Some(ahead);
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
            // What they put back stays so.
            Input::Reset { .. } | Input::ResetAll | Input::RevertFade { .. } => false,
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
            | Input::Preview { .. }
            | Input::AuditionPreview { .. }
            | Input::StopAll
            | Input::HardStopAll
            | Input::Panic
            | Input::PauseAll
            | Input::DeviceLost
            | Input::Stop { .. }
            | Input::HardStop { .. }
            | Input::Pause { .. }
            | Input::PanicCue { .. }
            | Input::PanicCueInBatch { .. }
            | Input::StopPreview { .. } => true,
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

    /// The starts of the moment under way that `stop`, a stop of everything, cuts short and that do
    /// something that is to last: they are done afresh behind it. Nothing of them has been handed out. One
    /// that has come round again already has done all it does.
    fn cut_short(&mut self, ws: &Workspace, stop: &Input) -> Vec<Input> {
        let asked = std::mem::take(&mut self.asked);
        if !self.in_moment {
            return Vec::new();
        }
        let theirs = self.auditions.as_ref().and_then(|a| a.todo.as_ref());
        let mut left = Vec::new();
        for todo in self.todo.iter().chain(theirs) {
            match todo {
                Input::Each { inputs } => left.extend(inputs),
                input => left.push(input),
            }
        }
        let begun = asked
            .into_iter()
            .filter(|(input, _)| !left.contains(&input));
        let again: Vec<Input> = (begun.map(|(_, start)| start))
            .filter(|start| match start {
                Input::Start { cue } => self.repeats.turns_of(*cue) < 2,
                Input::AuditionStart { cue } => {
                    (self.auditions.as_ref()).is_none_or(|a| a.repeats.turns_of(*cue) < 2)
                }
                _ => true,
            })
            .filter(|start| !self.goes_with_a_stop_of_all(start, stop, ws))
            .collect();
        if !again.is_empty() {
            self.held.retain(|a| !sends(a));
        }
        again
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
                let covers = None;
                Some(Waiting { input, covers, ..w })
            })
            .collect();
        let todo = todo.and_then(|i| keep_parts(i, &stays));
        let their_todo = their_todo.and_then(|i| keep_parts(i, &stays));
        (self.waiting, self.todo) = (waiting, todo);
        self.covered = Covers::default();
        self.uncovered = true;
        if let Some(auditions) = &mut self.auditions {
            auditions.todo = their_todo;
        }
    }

    /// Carries out `input` on the sample the engine stands at. In the middle of a moment that is alone,
    /// and only what silences a voice that sounds is told at once, with what the moment held that does so
    /// to one of the cues `stopped`: the rest follows what the moment has done so far.
    fn aside(&mut self, ws: &Workspace, input: Input, stopped: &Covers, out: &mut Vec<Action>) {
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
                Some((_, run))
                    if !new.contains(&run) && (now || self.is_covered(ws, stopped, &action)) =>
                {
                    out.push(action);
                }
                _ => self.held.push(action),
            }
        }
    }

    /// Carries out `input`, which stops or resets everything: what is due does not begin, and a voice
    /// nobody has been told of is never heard. `again`: starts to do afresh behind it.
    fn stop_show(
        &mut self,
        ws: &Workspace,
        input: Input,
        again: Vec<Input>,
        out: &mut Vec<Action>,
    ) {
        let mut todo = vec![self.todo.take()];
        let mut held = std::mem::take(&mut self.kept);
        self.kept_runs.clear();
        held.append(&mut self.held);
        let new = (held.iter())
            .filter(|a| is_new(a))
            .filter_map(begins)
            .collect();
        self.short = false;
        self.begun = None;
        if let Some(auditions) = &mut self.auditions {
            auditions.short = false;
            todo.push(auditions.todo.take());
            if let Some(side) = &mut auditions.side {
                side.asks.clear();
                side.begin = None;
            }
        }
        // What the moment was to do and outlives the stop comes after it.
        todo.extend(again.into_iter().rev().map(Some));
        for input in todo.into_iter().flatten() {
            let arrived = self.arrived(input);
            self.waiting.push_front(arrived);
        }
        self.begin_moment(self.arrived(input), self.clock);
        let mut did = Vec::new();
        self.work_on(ws, How::First, &mut did);
        held.extend(did);
        held.append(&mut self.held);
        out.extend(unheard(held, &new));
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

    /// A stop of everything that acted as it came, for what has begun since of what was asked for before
    /// it. What fades out in it already keeps its fade.
    fn stop_again(&mut self, input: Input, cx: &mut Ctx) {
        if matches!(input, Input::ResetAll) {
            return self.apply(input, cx);
        }
        self.with_ducks_held(cx, |e, cx| {
            for cue in e.under_way(true, cx) {
                if (e.slots.get(&cue)).is_some_and(super::others::can_be_stopped) {
                    e.stop_one(cue, StopHow::Cut, cx);
                }
            }
        });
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
