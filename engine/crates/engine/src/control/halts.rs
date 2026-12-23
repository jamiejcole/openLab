// SPDX-License-Identifier: GPL-3.0-or-later

//! Stops and pauses against the starts that arrived before them and still wait for their turn (the
//! OSC line of `runner`, the MIDI input's queue). One rule: what a waiting message starts must not
//! sound after an operator's stop or pause that came later; a start that comes after the stop
//! plays; and no stop is ever left out.
//!
//! - Everything stopped (a panic, Stop All, Reset All): only a playhead move still counts.
//! - Everything paused: what can start or resume a cue is void.
//! - Single cues stopped or paused: a start that names one of them, or a cue in one, is void. Any
//!   other start (a GO, a list, a cue before it in a chain, a group around it) is made at its turn,
//!   as it starts other cues too, and what it started of the stopped cues is stopped again on the
//!   same sample.

use std::collections::{BTreeMap, HashMap};

use openlab_core::protocol::TransportAction;
use openlab_core::{CueId, RunId, SampleTime, release_only_stops};

use super::guests::stops::may_start;
use super::transport::Stopped;
use super::{Control, Doc, DocCx, Flow, Inbox};

/// The answer to a start that is void.
pub(super) const STOPPED_FIRST: &str = "it was stopped or paused before its turn";

/// What an action stops or pauses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Halt {
    Everything,
    PauseAll,
    Cues(Vec<CueId>),
}

impl Halt {
    pub(super) fn of(action: &TransportAction) -> Option<Self> {
        match action {
            TransportAction::Panic
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll => Some(Self::Everything),
            TransportAction::PauseAll => Some(Self::PauseAll),
            TransportAction::Batch { actions } => {
                let cues: Vec<CueId> = actions.iter().filter_map(halted_cue).collect();
                (!cues.is_empty()).then_some(Self::Cues(cues))
            }
            one => halted_cue(one).map(|cue| Self::Cues(vec![cue])),
        }
    }

    /// Whether a waiting `action` is void whatever cue it is for.
    pub(super) fn voids(&self, action: &TransportAction) -> bool {
        match self {
            Self::Everything => !outlives_a_stop(action),
            // A release may be the stop of its cue: judged at its turn (`transport_behind`).
            Self::PauseAll => !has_stops(action) && may_start(action),
            Self::Cues(_) => false,
        }
    }
}

fn halted_cue(action: &TransportAction) -> Option<CueId> {
    match action {
        TransportAction::Stop { cue, .. }
        | TransportAction::HardStop { cue }
        | TransportAction::PanicCue { cue }
        | TransportAction::Pause { cue }
        | TransportAction::Reset { cue } => Some(*cue),
        _ => None,
    }
}

/// Whether `action`, or an item of a batch, may stop something.
fn has_stops(action: &TransportAction) -> bool {
    match action {
        TransportAction::TriggerReleased { .. } | TransportAction::ListTriggerReleased { .. } => {
            true
        }
        action => Halt::of(action).is_some(),
    }
}

/// Whether a transport action that waited as everything was stopped is still carried out after:
/// only one that does no more than move a playhead. Any other was sent before the stop, and would
/// play, or act on, a show that is stopped.
pub(super) fn outlives_a_stop(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::SetPlayhead { .. }
            | TransportAction::SetPlayheadByNumber { .. }
            | TransportAction::PlayheadNext { .. }
            | TransportAction::PlayheadPrevious { .. }
            | TransportAction::PlayheadNextSequence { .. }
            | TransportAction::PlayheadPreviousSequence { .. }
    )
}

/// The stops and pauses of one doc that messages waiting in a queue came before. The messages of a
/// queue are numbered as they join it; each entry holds the number of the first that came after.
#[derive(Debug, Default)]
pub(super) struct Halts {
    everything: u64,
    paused: u64,
    cues: HashMap<CueId, u64>,
}

impl Halts {
    pub(super) fn note(&mut self, halt: &Halt, before: u64) {
        match halt {
            Halt::Everything => self.everything = before,
            Halt::PauseAll => self.paused = before,
            Halt::Cues(cues) => self.cues.extend(cues.iter().map(|cue| (*cue, before))),
        }
    }

    /// Takes out those that came after message `number`, at its turn. The rest are of no more use:
    /// the messages have their turn in order.
    pub(super) fn facing(&mut self, number: u64) -> Self {
        let mut facing = std::mem::take(self);
        facing.cues.retain(|_, before| *before > number);
        if facing.everything <= number {
            facing.everything = 0;
        }
        if facing.paused <= number {
            facing.paused = 0;
        }
        facing
    }

    pub(super) fn is_empty(&self) -> bool {
        self.everything == 0 && self.paused == 0 && self.cues.is_empty()
    }
}

impl DocCx<'_> {
    /// A transport action of a message that waited while `halts` were made; `false` if it is void.
    pub(super) fn transport_behind(
        &mut self,
        action: TransportAction,
        halts: &Halts,
        now: SampleTime,
    ) -> bool {
        if let TransportAction::Batch { actions } = action {
            let mut any = false;
            for item in actions.into_iter().filter(|a| a.batch_cue().is_some()) {
                any |= self.transport_behind(item, halts, now);
            }
            return any;
        }
        if halts.everything > 0 && Halt::Everything.voids(&action) {
            return false;
        }
        if halts.paused > 0 && (Halt::PauseAll.voids(&action) || self.release_plays_on(&action)) {
            return false;
        }
        let named = match &action {
            TransportAction::Start { cue, .. }
            | TransportAction::Resume { cue }
            | TransportAction::Preview { cue, .. }
            | TransportAction::TriggerReleased { cue } => Some(*cue),
            _ => None,
        };
        if named.is_some_and(|cue| self.is_halted_by(halts, cue)) {
            return false;
        }
        if halts.cues.is_empty() || !may_start(&action) {
            return self.transport(action, now);
        }
        let before = self.halted_runs(halts);
        let done = self.transport(action, now);
        let mut started = self.halted_runs(halts);
        started.retain(|cue, run| before.get(cue) != Some(run));
        // A group takes what is in it with it: its child alone would have a playlist move on.
        let index = self.doc.media.index();
        let started: Vec<TransportAction> = (started.keys())
            .filter(|cue| !index.ancestors(**cue).any(|at| started.contains_key(&at)))
            .map(|cue| TransportAction::HardStop { cue: *cue })
            .collect();
        if !started.is_empty() {
            self.transport(TransportAction::Batch { actions: started }, now);
        }
        done
    }

    /// Whether `cue`, or what it is in, is one of the cues stopped.
    fn is_halted_by(&self, halts: &Halts, cue: CueId) -> bool {
        let index = self.doc.media.index();
        halts.cues.contains_key(&cue)
            || (!halts.cues.is_empty()
                && index.ancestors(cue).any(|at| halts.cues.contains_key(&at)))
    }

    /// What runs of the cues stopped.
    fn halted_runs(&self, halts: &Halts) -> BTreeMap<CueId, RunId> {
        let engine = self.doc.model.engine();
        (engine.cue_states())
            .filter(|(cue, state)| state.is_active() && self.is_halted_by(halts, *cue))
            .filter_map(|(cue, _)| Some((cue, engine.run_of(cue)?)))
            .collect()
    }

    /// Whether `action` is the end of a press that does anything but stop its cue.
    fn release_plays_on(&self, action: &TransportAction) -> bool {
        let ws = self.doc.model.ws();
        match action {
            TransportAction::TriggerReleased { cue } => {
                let cue = self.doc.media.index().locate(ws, *cue);
                !cue.is_some_and(release_only_stops)
            }
            TransportAction::ListTriggerReleased { list } => {
                let list = ws.cue_lists.iter().find(|l| l.id == *list);
                !list.is_some_and(|l| l.settings.release_only_stops())
            }
            _ => false,
        }
    }
}

impl Control {
    /// Notes `halt` in the docs `stopped` for what waits in the OSC line, whose next message to
    /// come will be number `next`.
    pub(super) fn halt_osc(&mut self, stopped: Stopped, halt: &Halt, next: u64) {
        for doc in self.docs.iter_mut().filter(|d| stopped.covers(d.id)) {
            doc.osc_halts.note(halt, next);
        }
    }

    /// Handles message `number` of the OSC line, against the stops made while it waited.
    pub(super) fn handle_waited(&mut self, number: u64, msg: Inbox) -> Flow {
        let doc = match &msg {
            Inbox::Osc(osc) => match &**osc {
                Inbox::Conn { doc, .. } => *doc,
                _ => None,
            },
            _ => None,
        };
        let find = |d: &&mut Doc| Some(d.id) == doc;
        if let Some(doc) = self.docs.iter_mut().find(find) {
            doc.halted = doc.osc_halts.facing(number);
        }
        let flow = self.handle(msg);
        if let Some(doc) = self.docs.iter_mut().find(find) {
            doc.osc_halts = std::mem::take(&mut doc.halted);
        }
        flow
    }
}
