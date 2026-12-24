// SPDX-License-Identifier: GPL-3.0-or-later

//! How much one call does, and what waits for the next. A call does [`CALL_WORK`] and leaves the rest
//! where it stands: a cue that has started and not acted yet waits in its runtime with the sample it is
//! due on, as one in its pre-wait does, and goes on in that order when the binary calls again, which it
//! does at once ([`CueEngine::is_behind`]).
//!
//! What starts, loads or moves something waits its turn behind that ([`CueEngine::take`]): a GO taken
//! ahead of a GoTo that is still due would start the wrong cue, and an older Stop would stop what it
//! started. A stop, pause, panic or reset acts at once, and what was asked for before it goes with it.
//!
//! So that a cycle with no waits never holds a GO for long, the cues that have had [`FEW_TURNS`] are cut
//! once the work since the engine was last up to date comes to [`CHAIN_WORK`]. Not one that would still
//! stop or pause something, and nothing in a show that is only big: its cues have a turn or two each.

use std::collections::BTreeSet;

use crate::cue::Cue;
use crate::model::{CueId, Workspace};

use super::audition::is_audition_run;
use super::operations::StopHow;
use super::time::SampleTime;
use super::types::{EngineWarning, Input};
use super::{Ctx, CueEngine};

/// The work of one call: runtimes touched and actions told, some 20 ms of the control thread's.
pub const CALL_WORK: usize = 16_000;
/// The work, some quarter of a second's, after which cues that come round again are cut.
pub const CHAIN_WORK: usize = 200_000;
/// The work of being told that a sound is over: a cycle may come back call after call by the reports of
/// sounds that end where they start, and the binary does more for each than the engine.
const EACH_END: usize = 100;
/// The turns no cue loses.
pub const FEW_TURNS: usize = 4;

/// An input that waits for its turn.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    input: Input,
    /// When it came.
    at: SampleTime,
    /// A person at another computer sent it.
    guest: bool,
    /// A stop that has acted already: it acts again where it stands, on what was asked for before it.
    again: bool,
}

/// What an input is to what waits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Stops, pauses or resets everything: at once, and what waits goes.
    All,
    /// Stops, pauses or resets this cue: at once.
    One(CueId),
    /// Says how things are: at once.
    News,
    /// Starts, loads or moves something: in its turn.
    Turn,
}

fn kind(input: &Input) -> Kind {
    match input {
        Input::InShow(input) => kind(input),
        Input::StopAll
        | Input::HardStopAll
        | Input::Panic
        | Input::PauseAll
        | Input::ResetAll
        | Input::DeviceLost => Kind::All,
        Input::Stop { cue, .. }
        | Input::HardStop { cue }
        | Input::Pause { cue }
        | Input::Reset { cue }
        | Input::PanicCue { cue }
        | Input::PanicCueInBatch { cue }
        | Input::StopPreview { cue: Some(cue) } => Kind::One(*cue),
        Input::Tick
        | Input::StopPreview { cue: None }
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
        // The end of a run, too: what follows it must not come before a stop that was due earlier.
        Input::ActionEnded { .. }
        | Input::ActionFailed { .. }
        | Input::StartFailed { .. }
        | Input::AuditionRefused { .. }
        | Input::DevampIgnored { .. }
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

/// Whether what waits stays when everything is stopped: it starts nothing of the show.
fn outlives_a_stop(input: &Input) -> bool {
    matches!(
        input,
        Input::ActionEnded { .. }
            | Input::ActionFailed { .. }
            | Input::StartFailed { .. }
            | Input::AuditionRefused { .. }
            | Input::DevampIgnored { .. }
            | Input::EventBegins
            | Input::EventEnds
            | Input::PlayheadNext { .. }
            | Input::PlayheadPrevious { .. }
            | Input::PlayheadSequence { .. }
            | Input::SetPlayhead { .. }
            | Input::SetPlayheadByNumber { .. }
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

impl CueEngine {
    /// Whether some of what is due, or was asked for, waits for the next call. The binary makes it at
    /// once, once it has read what has come meanwhile.
    pub fn is_behind(&self) -> bool {
        self.behind
            || self
                .awake()
                .is_some_and(|a| a.behind || a.side.as_ref().is_some_and(|s| !s.asks.is_empty()))
    }

    /// Who the next input is from: a person at another computer moves playheads and not what list GO
    /// acts on. Stays until told again.
    pub fn set_guest(&mut self, guest: bool) {
        self.guest = guest;
    }

    /// How much a call does before it leaves the rest ([`CALL_WORK`] unless told): less for a computer
    /// that takes longer over it. What comes of a show does not depend on it.
    pub fn set_call_work(&mut self, work: usize) {
        self.call_work = work;
        if let Some(auditions) = &mut self.auditions {
            auditions.call_work = work;
        }
    }

    /// Before a call with `input`: while behind, only a `Tick` goes on with what waits. Any other input
    /// is taken and no more, so the binary may tell what it knows of a thousand voices, or read a
    /// flood of messages, in one wake.
    pub(super) fn begin_input(&mut self, input: &Input) {
        let only_takes = !matches!(input, Input::Tick);
        self.only_takes = only_takes;
        if let Input::ActionEnded { .. }
        | Input::ActionFailed { .. }
        | Input::StartFailed { .. }
        | Input::ActionLength { frames: 0, .. } = input
        {
            let of = match &mut self.auditions {
                Some(auditions) if input.run().is_some_and(is_audition_run) => auditions,
                _ => &mut *self,
            };
            of.chain_work = of.chain_work.saturating_add(EACH_END);
        }
        if let Some(auditions) = &mut self.auditions {
            auditions.only_takes = only_takes;
        }
    }

    /// The work the last call did (a cost measure).
    pub fn last_work(&self) -> usize {
        self.last_work
    }

    /// What the call has done so far.
    fn work(&self, cx: &Ctx) -> usize {
        self.slots.touched().saturating_add(cx.out.len())
    }

    /// Whether the call has done its share: what is still due waits.
    pub(super) fn call_is_full(&mut self, cx: &Ctx) -> bool {
        self.short |= self.work(cx) >= self.call_work;
        self.short
    }

    /// Before a call; `now` is its sample.
    pub(super) fn begin_call(&mut self, now: SampleTime) {
        self.short = self.behind && self.only_takes;
        if !self.behind && now != self.last_now {
            self.chain_work = 0;
            self.repeats.new_chain();
        }
    }

    /// The input may have ended all that waited: then the call is like any other.
    pub(super) fn see_what_is_left(&mut self, cx: &Ctx) {
        if self.only_takes && self.waiting.is_empty() && self.earliest_due(cx.horizon).is_none() {
            self.short = false;
        }
    }

    pub(super) fn end_call(&mut self, cx: &Ctx) {
        self.last_work = self.work(cx);
        self.chain_work = self.chain_work.saturating_add(self.last_work);
        self.behind = self.short || !self.waiting.is_empty();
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

    // ----- what comes in -----

    /// Applies `input`, now or in its turn.
    pub(super) fn take(&mut self, input: Input, cx: &mut Ctx) {
        let mut later = Vec::new();
        let inputs = match input {
            Input::Tick => return,
            Input::Each { inputs } => inputs,
            Input::InShow(input) => vec![*input],
            input => vec![input],
        };
        let one = inputs.len() == 1;
        for input in inputs {
            match kind(&input) {
                Kind::Turn => {
                    let waits = self.short || !later.is_empty() || !self.waiting.is_empty();
                    if waits || self.call_is_full(cx) {
                        later.push(input);
                        continue;
                    }
                    self.apply(input, cx);
                }
                Kind::News => {
                    if matches!(input, Input::StopPreview { .. }) {
                        self.drop_waiting(&|i: &Input| !matches!(i, Input::Preview { .. }));
                    }
                    self.apply(input, cx);
                }
                Kind::All => {
                    let reset = matches!(input, Input::ResetAll);
                    let stays = |i: &Input| outlives_a_stop(i) && !reset;
                    later = (later.into_iter())
                        .filter_map(|i| keep_parts(i, &stays))
                        .collect();
                    self.drop_waiting(&stays);
                    self.apply(input, cx);
                }
                Kind::One(cue) => {
                    let mut inside: BTreeSet<CueId> = self.inside(cue, cx).into_iter().collect();
                    inside.insert(cue);
                    let stays = |i: &Input| match i {
                        Input::Start { cue }
                        | Input::Load { cue, .. }
                        | Input::Seek { cue, .. }
                        | Input::Preview { cue } => !inside.contains(cue),
                        _ => true,
                    };
                    later = (later.into_iter())
                        .filter_map(|i| keep_parts(i, &stays))
                        .collect();
                    self.drop_waiting(&stays);
                    let behind = self.behind || self.short || !self.waiting.is_empty();
                    if behind || !later.is_empty() {
                        self.wait(std::mem::take(&mut later), one, cx);
                        self.waiting.push_back(Waiting {
                            input: input.clone(),
                            at: cx.now,
                            guest: self.guest,
                            again: true,
                        });
                    }
                    self.apply(input, cx);
                }
            }
            self.drain(cx);
        }
        self.wait(later, one, cx);
    }

    fn wait(&mut self, mut inputs: Vec<Input>, one: bool, cx: &Ctx) {
        let input = match inputs.pop() {
            None => return,
            Some(input) if one => input,
            Some(last) => {
                inputs.push(last);
                Input::Each { inputs }
            }
        };
        self.waiting.push_back(Waiting {
            input,
            at: cx.now,
            guest: self.guest,
            again: false,
        });
    }

    /// Drops what waits but for the parts `stays` keeps.
    fn drop_waiting(&mut self, stays: &impl Fn(&Input) -> bool) {
        let waiting = std::mem::take(&mut self.waiting);
        self.waiting = (waiting.into_iter())
            .filter_map(|w| {
                let input = keep_parts(w.input, stays)?;
                Some(Waiting { input, ..w })
            })
            .collect();
    }

    /// Carries out what waits, one after another with all that is due from each, while the call has
    /// room. After an audition's GO the auditions have their turn.
    pub(super) fn take_waiting(&mut self, cx: &mut Ctx) {
        while !self.short && self.begun.is_none() && !self.waiting.is_empty() {
            if self.call_is_full(cx) {
                return;
            }
            let Some(next) = self.waiting.pop_front() else {
                return;
            };
            let guest = std::mem::replace(&mut self.guest, next.guest);
            self.pressed = Some(next.at);
            if next.again {
                self.stop_again(next.input, cx);
            } else {
                self.apply_in_turn(next, cx);
            }
            self.drain(cx);
            self.pressed = None;
            self.guest = guest;
            self.advance(cx);
        }
    }

    fn apply_in_turn(&mut self, next: Waiting, cx: &mut Ctx) {
        let mut inputs = match next.input {
            Input::Each { inputs } => inputs.into_iter(),
            input => vec![input].into_iter(),
        };
        while let Some(input) = inputs.next() {
            // The binary asked before the event's starts were carried out.
            let done = matches!(input, Input::Start { cue } | Input::TriggerReleased { cue }
                if self.event_touched(cue));
            if !done {
                self.apply(input, cx);
                self.drain(cx);
            }
            if inputs.len() > 0 && self.call_is_full(cx) {
                let inputs = inputs.collect();
                let input = Input::Each { inputs };
                return self.waiting.push_front(Waiting { input, ..next });
            }
        }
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
            Input::StopPreview { .. } => {}
            input => self.apply(input, cx),
        }
    }

    /// The sample at which what is carried out was asked for.
    pub(super) fn pressed(&self, cx: &Ctx) -> SampleTime {
        self.pressed.unwrap_or(cx.now)
    }

    /// Whether an audition's GO waits.
    pub(super) fn audition_waits(&self) -> bool {
        let is = |i: &Input| matches!(i, Input::AuditionGo { .. } | Input::AuditionGoFrom { .. });
        self.waiting.iter().any(|w| match &w.input {
            Input::Each { inputs } => inputs.iter().any(is),
            input => is(input),
        })
    }

    /// Samples on a clock that has gone back since mean nothing.
    pub(super) fn waiting_clock_went_back(&mut self, now: SampleTime) {
        for waiting in &mut self.waiting {
            waiting.at = waiting.at.min(now);
        }
    }

    /// The cue index and workspace say what a list holds: reading it is work of the call.
    pub(super) fn look_at_list(&mut self, list: crate::model::CueListId, ws: &Workspace) {
        let cues = (ws.cue_lists.iter().find(|l| l.id == list)).map_or(0, |l| l.cues.len());
        self.slots.look(cues / 32);
    }
}
