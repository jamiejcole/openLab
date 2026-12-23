// SPDX-License-Identifier: GPL-3.0-or-later

//! Starts that wait for their turn while the caller is busy, against what happens meanwhile.
//!
//! The caller asks for a place in the order of arrival as a start begins to wait
//! ([`CueEngine::waits`]) and names it when the start has its turn ([`CueEngine::waited`]).
//! Everything else is carried out as it arrives, and is later than all that wait. While something
//! waits the engine notes where in that order each cue was started and each stop was made, so that
//! a start whose turn comes leaves alone what was started or stopped after it arrived.
//!
//! Every stop, pause, panic and reset goes through [`CueEngine::halt`]: what ends or pauses a run
//! asks for the [`Halted`] that only it gives.

use std::collections::{BTreeMap, HashMap};

use crate::cue::OthersScope;
use crate::model::{CueId, CueListId, Workspace};

use super::operations::StopHow;
use super::run::Slot;
use super::types::Input;
use super::{Ctx, CueEngine};

/// What a stop or pause covers: also the cues that do not run, as a start of theirs may wait.
#[derive(Clone, Copy, Debug)]
pub(super) enum Covers {
    Show,
    /// The cue and what is in it.
    Cue(CueId),
    List(CueListId),
    /// Every list but this one.
    OtherLists(CueListId),
    /// The others in the scope of cue `by`.
    Others {
        by: CueId,
        scope: OthersScope,
    },
    /// The preview of the cue, or every preview.
    Preview(Option<CueId>),
}

/// The stop under way was noted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Halted(());

/// The place of the call under way in the order of arrival.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Order {
    newest: u64,
    place: u64,
    /// The call carries out a command that waited, from this place.
    waited: Option<u64>,
    /// Something waits, so what is done is noted.
    noting: bool,
    /// The command that waited has come to a cue it may act on.
    reached: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Note {
    /// The cue was started or resumed.
    started: u64,
    /// It was stopped or paused with all in it.
    halted: u64,
    /// Either was done to a cue in it.
    inside: u64,
}

/// The latest place at which each thing was done since something waits.
#[derive(Clone, Debug, Default)]
pub(super) struct Notes {
    cues: HashMap<CueId, Note>,
    show: u64,
    lists: BTreeMap<CueListId, u64>,
    other_lists: BTreeMap<CueListId, u64>,
    others: Vec<(CueId, OthersScope, u64)>,
    previews: BTreeMap<CueId, u64>,
    all_previews: u64,
}

impl Notes {
    fn of(&self, cue: CueId) -> Note {
        self.cues.get(&cue).copied().unwrap_or_default()
    }

    /// Whether `cue`, or a group around it, had its preview started or stopped after `place`.
    fn previewed(&self, engine: &CueEngine, cue: CueId, place: u64) -> bool {
        let at = |cue: CueId| self.previews.get(&cue).is_some_and(|at| *at > place);
        self.all_previews > place || at(cue) || engine.problems.tree().ancestors(cue).any(at)
    }

    /// Whether a stop or pause made after `place` covers `cue`.
    fn covered(&self, engine: &CueEngine, ws: &Workspace, cue: CueId, place: u64) -> bool {
        if self.show > place || self.of(cue).halted > place {
            return true;
        }
        let tree = engine.problems.tree();
        if !self.cues.is_empty() && tree.ancestors(cue).any(|at| self.of(at).halted > place) {
            return true;
        }
        if self.lists.is_empty() && self.other_lists.is_empty() && self.others.is_empty() {
            return false;
        }
        let Some((list, groups)) = engine.place_of(ws, cue) else {
            return false;
        };
        let here = ws.cue_lists.get(list).map(|l| l.id);
        let mut lists = self.lists.iter();
        let mut other_lists = self.other_lists.iter();
        lists.any(|(l, at)| *at > place && Some(*l) == here)
            || other_lists.any(|(l, at)| *at > place && Some(*l) != here)
            || self.others.iter().any(|&(by, scope, at)| {
                at > place
                    && by != cue
                    && !groups.contains(&by)
                    && engine.place_of(ws, by).is_some_and(|(by_list, around)| {
                        let parent = around.first().copied();
                        !around.contains(&cue)
                            && super::others::in_scope(scope, by_list == list, parent, &groups)
                    })
            })
    }

    /// Whether `cue` was started, stopped or paused after `place`.
    fn later(&self, engine: &CueEngine, ws: &Workspace, cue: CueId, place: u64) -> bool {
        self.of(cue).started > place || self.covered(engine, ws, cue, place)
    }
}

impl CueEngine {
    // ----- the caller's part -----

    /// A command arrives that has to wait: its place, to be named when it has its turn.
    pub fn waits(&mut self) -> u64 {
        self.order.newest = self.order.newest.saturating_add(1);
        self.order.noting = true;
        self.order.newest
    }

    /// The calls from here on carry out a command that waited from `place`; `None`: what has just
    /// arrived, as ever.
    pub fn waited(&mut self, place: Option<u64>) {
        self.order.waited = place;
    }

    /// Nothing waits any more: what was noted is forgotten.
    pub fn nothing_waits(&mut self) {
        if std::mem::take(&mut self.order.noting) {
            self.notes = Notes::default();
            self.audition_notes = Notes::default();
        }
    }

    /// Whether `input`, which waited from `place`, is to do nothing, as what it would start, load
    /// or move was started or stopped since. What a GO or a list starts is judged as it is reached,
    /// so that the playhead moves on, but for a stop of the whole show. A stop is never void.
    pub fn is_void(&self, ws: &Workspace, input: &Input, place: u64) -> bool {
        let (show, auditions) = (&self.notes, &self.audition_notes);
        match input {
            Input::Start { cue } | Input::TriggerReleased { cue } => {
                self.start_is_late(show, ws, *cue, place)
            }
            Input::Load { cue, .. } | Input::Seek { cue, .. } | Input::RevertFade { cue } => {
                show.later(self, ws, *cue, place)
            }
            // It reaches the cue's audition too.
            Input::Resume { cue } => {
                show.later(self, ws, *cue, place) && auditions.later(self, ws, *cue, place)
            }
            Input::Preview { cue } => {
                show.covered(self, ws, *cue, place) || show.previewed(self, *cue, place)
            }
            Input::Go { .. }
            | Input::GoFrom { .. }
            | Input::StartList { .. }
            | Input::ListTriggerReleased { .. }
            | Input::ResumeAll => show.show > place,
            Input::AuditionStart { cue } => auditions.later(self, ws, *cue, place),
            Input::AuditionPreview { cue } => {
                auditions.covered(self, ws, *cue, place) || auditions.previewed(self, *cue, place)
            }
            Input::AuditionGo { .. } | Input::AuditionGoFrom { .. } => auditions.show > place,
            _ => false,
        }
    }

    // ----- noting -----

    /// Notes a stop, pause, panic or reset. Every one goes through here, whatever asked for it.
    pub(super) fn halt(&mut self, covers: Covers) -> Halted {
        if self.order.noting {
            Self::note(&mut self.notes, &self.problems, covers, self.order.place);
        }
        Halted(())
    }

    /// A stop of the operator's own hand covers the auditions too, whether or not any plays.
    pub(super) fn halt_auditions(&mut self, input: &Input) {
        if !self.order.noting || self.side.is_some() {
            return;
        }
        let covers = match input {
            Input::Panic
            | Input::StopAll
            | Input::HardStopAll
            | Input::ResetAll
            | Input::PauseAll
            | Input::DeviceLost => Covers::Show,
            Input::Stop { cue, .. }
            | Input::HardStop { cue }
            | Input::Pause { cue }
            | Input::Reset { cue }
            | Input::PanicCue { cue }
            | Input::PanicCueInBatch { cue } => Covers::Cue(*cue),
            Input::StopPreview { cue } => Covers::Preview(*cue),
            Input::Each { inputs } => {
                return inputs.iter().for_each(|input| self.halt_auditions(input));
            }
            _ => return,
        };
        let place = self.order.place;
        Self::note(&mut self.audition_notes, &self.problems, covers, place);
    }

    fn note(notes: &mut Notes, problems: &super::broken::Problems, covers: Covers, place: u64) {
        let latest = |at: &mut u64| *at = place.max(*at);
        match covers {
            Covers::Show => latest(&mut notes.show),
            Covers::Cue(cue) => {
                latest(&mut notes.cues.entry(cue).or_default().halted);
                for group in problems.tree().ancestors(cue) {
                    latest(&mut notes.cues.entry(group).or_default().inside);
                }
            }
            Covers::List(list) => latest(notes.lists.entry(list).or_default()),
            Covers::OtherLists(list) => latest(notes.other_lists.entry(list).or_default()),
            Covers::Others { by, scope } => {
                match (notes.others.iter_mut()).find(|(b, s, _)| (*b, *s) == (by, scope)) {
                    Some((_, _, at)) => latest(at),
                    None => notes.others.push((by, scope, place)),
                }
            }
            Covers::Preview(Some(cue)) => latest(notes.previews.entry(cue).or_default()),
            Covers::Preview(None) => latest(&mut notes.all_previews),
        }
    }

    /// Notes that `cue` was started or resumed. One started in the show leaves its audition.
    pub(super) fn note_start(&mut self, cue: CueId) {
        if !self.order.noting {
            return;
        }
        let place = self.order.place;
        let note = |notes: &mut Notes| {
            let started = &mut notes.cues.entry(cue).or_default().started;
            *started = place.max(*started);
            for group in self.problems.tree().ancestors(cue) {
                let inside = &mut notes.cues.entry(group).or_default().inside;
                *inside = place.max(*inside);
            }
        };
        note(&mut self.notes);
        if self.side.is_none() {
            note(&mut self.audition_notes);
        }
    }

    pub(super) fn note_preview(&mut self, cue: CueId) {
        self.halt(Covers::Preview(Some(cue)));
    }

    // ----- the turn of a command that waited -----

    /// Whether a start of `cue` that waited from `place` does nothing: the cue was started or
    /// stopped since, or something in it, which the start would cut as the cue runs.
    fn start_is_late(&self, notes: &Notes, ws: &Workspace, cue: CueId, place: u64) -> bool {
        notes.later(self, ws, cue, place)
            || (notes.of(cue).inside > place
                && matches!(self.slots.get(&cue), Some(Slot::Active(run)) if run.paused_at.is_none()))
    }

    /// Whether the command under way waited and is to start or resume nothing of `cue`.
    pub(super) fn comes_late(&self, cue: CueId, ws: &Workspace) -> bool {
        (self.order.waited).is_some_and(|place| self.start_is_late(&self.notes, ws, cue, place))
    }

    /// Whether the command under way waited and `cue` was started since: it does not stop, pause or
    /// change that run.
    pub(super) fn started_since(&self, cue: CueId) -> bool {
        (self.order.waited).is_some_and(|place| self.notes.of(cue).started > place)
    }

    /// Whether the start of `cue` is to do nothing. One that a command reaches past its first cue
    /// is called off instead when the cue was stopped since: it does nothing itself, and what
    /// follows it goes on (`cut_called_off`).
    pub(super) fn passes_over(&mut self, cue: CueId, ws: &Workspace) -> bool {
        if self.order.waited.is_none() {
            return false;
        }
        let first = !std::mem::replace(&mut self.order.reached, true);
        if !self.comes_late(cue, ws) {
            return false;
        }
        if first || matches!(self.slots.get(&cue), Some(Slot::Active(_) | Slot::Lost(_))) {
            return true;
        }
        self.called_off.push(cue);
        false
    }

    /// Ends what the command under way has called off, on the same sample.
    pub(super) fn cut_called_off(&mut self, cx: &mut Ctx) {
        // Each start is charged to the call's budget, so this ends whatever the stops start.
        while !self.called_off.is_empty() {
            // A group started before what is in it: its stop takes them along.
            for cue in std::mem::take(&mut self.called_off) {
                if matches!(self.slots.get(&cue), Some(Slot::Active(_))) {
                    // Its own doing: nothing holds this stop back.
                    let waited = self.order.waited.take();
                    self.stop_tree(cue, StopHow::Cut, cx);
                    self.order.waited = waited;
                }
            }
            self.drain(cx);
            self.advance(cx);
        }
    }

    // ----- one call -----

    /// A call begins. What is due by itself comes first in it, and is later than all that wait.
    pub(super) fn begin_order(&mut self) -> Option<u64> {
        if self.side.is_none() {
            self.order.newest = self.order.newest.saturating_add(1);
        }
        self.order.place = self.order.newest;
        self.order.waited.take()
    }

    /// The call comes to its input, which waited from `waited`.
    pub(super) fn order_input(&mut self, waited: Option<u64>) {
        self.order.place = waited.unwrap_or(self.order.newest);
        self.order.waited = waited;
        self.order.reached = false;
    }
}
