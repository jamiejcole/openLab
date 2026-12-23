// SPDX-License-Identifier: GPL-3.0-or-later

//! Stops and pauses against the commands that arrived before them and still wait for their turn (in
//! the OSC line, the MIDI line, a guest's queue).
//!
//! One rule, whatever a command or a stop came from. Every message has its place in the order of
//! arrival, which is the order of the inbox. The cue engine tells what each call stopped or paused
//! (`CueEngine::halts`), and the doc notes it with the place of what asked for it. At its turn, a
//! waiting command that starts something is dropped if a stop that arrived after it covers it; a
//! stop, a pause and a playhead move never are. What a GO, a list, a chain or a group starts is known
//! only as it runs: it runs, and the cue engine leaves the cues stopped since as they are, and stops
//! again those of them this very command started (`Input::Waited`).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use openlab_core::protocol::{ClientMessage, ErrorCode, LogLevel, TransportAction};
use openlab_core::{CueId, Halt, Input, LaterHalts, release_only_stops};

use super::guests::stops::may_start;
use super::{Control, DocCx, Engine, Flow, Inbox, fail};

/// The answer to a start that is void.
pub(super) const STOPPED_FIRST: &str = "it was stopped or paused before its turn";

/// What is being carried out, by its place in the order of arrival.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Turn {
    /// Something of the engine's own (a deadline, the clock, timecode): after all that has arrived.
    #[default]
    Now,
    /// A message as it comes out of the inbox.
    Message(u64),
    /// One that waited in a line.
    Waited(u64),
}

/// The places given out, and the OSC listeners' messages that wait.
#[derive(Debug, Default)]
pub(super) struct Arrivals {
    given: u64,
    turn: Turn,
    pub(super) osc: VecDeque<(u64, Inbox)>,
    /// The whole show was stopped or paused, and the OSC line not looked through since.
    show_halted: bool,
}

/// The stops and pauses of one doc that waiting commands arrived before: the place of the latest of
/// each kind (0: none).
#[derive(Debug, Default)]
pub(super) struct Halts {
    everything: u64,
    paused: u64,
    /// The latest in `cues`.
    cue: u64,
    cues: Arc<HashMap<CueId, u64>>,
}

impl Halts {
    fn note(&mut self, halt: Halt, place: u64) {
        let latest = match halt {
            Halt::Everything => &mut self.everything,
            Halt::PauseAll => &mut self.paused,
            Halt::Cue(cue) => {
                self.cue = self.cue.max(place);
                Arc::make_mut(&mut self.cues).entry(cue).or_default()
            }
        };
        *latest = place.max(*latest);
    }

    fn latest(&self) -> u64 {
        self.everything.max(self.paused).max(self.cue)
    }
}

impl Engine {
    /// The place of the next message out of the inbox.
    pub(super) fn arrived(&mut self) -> u64 {
        self.arrivals.given += 1;
        self.arrivals.given
    }

    /// Begins `turn`; gives back the one under way, to be begun again after it.
    pub(super) fn begin(&mut self, turn: Turn) -> Turn {
        std::mem::replace(&mut self.arrivals.turn, turn)
    }

    /// The place of the message under way, if it waited for its turn.
    fn waited(&self) -> Option<u64> {
        match self.arrivals.turn {
            Turn::Waited(place) => Some(place),
            Turn::Now | Turn::Message(_) => None,
        }
    }

    /// The place of the message under way.
    pub(super) fn place(&self) -> u64 {
        match self.arrivals.turn {
            // What is in the inbox has arrived too.
            Turn::Now => (self.arrivals.given)
                .saturating_add(self.inbox.len() as u64)
                .saturating_add(1),
            Turn::Message(place) | Turn::Waited(place) => place,
        }
    }

    /// The place of the first message that waits; those still in the inbox come after all given.
    fn first_waiting(&self) -> u64 {
        let osc = self.arrivals.osc.front().map(|(place, _)| *place);
        (osc.into_iter())
            .chain(self.midi.first_waiting())
            .chain(self.guests.first_waiting())
            .fold(self.arrivals.given.saturating_add(1), u64::min)
    }
}

impl DocCx<'_> {
    /// Notes what the cue engine's last call stopped or paused, for the commands that arrived before
    /// and wait.
    pub(super) fn note_halts(&mut self) {
        let halts = self.doc.model.engine().halts();
        if halts.is_empty() {
            return;
        }
        let place = self.eng.place();
        if place <= self.eng.first_waiting() {
            return;
        }
        for halt in halts {
            self.doc.halts.note(*halt, place);
            self.eng.arrivals.show_halted |= !matches!(halt, Halt::Cue(_));
        }
    }

    /// `action`, or what is left of a batch, unless it is void: it waited for its turn, and what it
    /// would start was stopped or paused meanwhile.
    pub(super) fn not_void(&self, action: TransportAction) -> Option<TransportAction> {
        let Some(place) = self.eng.waited() else {
            return Some(action);
        };
        match action {
            TransportAction::Batch { mut actions } if !actions.is_empty() => {
                actions.retain(|action| !self.is_void(action, place));
                (!actions.is_empty()).then_some(TransportAction::Batch { actions })
            }
            action => (!self.is_void(&action, place)).then_some(action),
        }
    }

    fn is_void(&self, action: &TransportAction, place: u64) -> bool {
        let halts = &self.doc.halts;
        if halts.latest() <= place {
            return false;
        }
        let named = match action {
            TransportAction::Batch { actions } => {
                return !actions.is_empty() && actions.iter().all(|a| self.is_void(a, place));
            }
            TransportAction::Start { cue, .. }
            | TransportAction::Resume { cue }
            | TransportAction::Preview { cue, .. }
            | TransportAction::TriggerReleased { cue } => Some(*cue),
            _ => None,
        };
        !self.only_stops(action)
            && !moves_a_playhead(action)
            && (halts.everything > place
                || (halts.paused > place && may_start(action))
                || named.is_some_and(|cue| self.halted_since(cue, place)))
    }

    /// Whether `cue`, or a group around it, was stopped or paused by what arrived after `place`.
    fn halted_since(&self, cue: CueId, place: u64) -> bool {
        let halts = &self.doc.halts;
        let named = |cue: CueId| halts.cues.get(&cue).is_some_and(|at| *at > place);
        halts.cue > place && (named(cue) || self.doc.media.index().ancestors(cue).any(named))
    }

    /// Whether `action` does nothing but stop or pause: a release of a key too that can only end
    /// what its press started.
    fn only_stops(&self, action: &TransportAction) -> bool {
        let ws = self.doc.model.ws();
        match action {
            TransportAction::Panic
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll
            | TransportAction::PauseAll
            | TransportAction::Stop { .. }
            | TransportAction::HardStop { .. }
            | TransportAction::PanicCue { .. }
            | TransportAction::Pause { .. }
            | TransportAction::Reset { .. }
            | TransportAction::StopPreview { .. } => true,
            TransportAction::TriggerReleased { cue } => {
                (self.doc.media.index().locate(ws, *cue)).is_some_and(release_only_stops)
            }
            TransportAction::ListTriggerReleased { list } => (ws.cue_lists.iter())
                .find(|l| l.id == *list)
                .is_some_and(|l| l.settings.release_only_stops()),
            _ => false,
        }
    }

    /// `input`, which carries out `action`: of the cues stopped or paused since a waiting one
    /// arrived, it starts and resumes none.
    pub(super) fn behind_halts(&self, action: &TransportAction) -> Option<LaterHalts> {
        let place = self.eng.waited()?;
        let halts = &self.doc.halts;
        (halts.cue > place && may_start(action) && !self.only_stops(action))
            .then(|| LaterHalts::new(Arc::clone(&halts.cues), place))
    }
}

/// `input` as one that waited, if `later` says what was stopped since.
pub(super) fn waited(input: Input, later: Option<LaterHalts>) -> Input {
    match later {
        Some(later) => Input::Waited {
            input: Box::new(input),
            later,
        },
        None => input,
    }
}

/// Whether `action` does no more than move a playhead.
fn moves_a_playhead(action: &TransportAction) -> bool {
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

impl Control {
    /// Puts a message of the OSC listeners in their line.
    pub(super) fn hold_osc(&mut self, msg: Inbox) {
        let place = self.eng.arrived();
        self.eng.arrivals.osc.push_back((place, msg));
    }

    pub(super) fn osc_waiting(&self) -> bool {
        !self.eng.arrivals.osc.is_empty()
    }

    /// Handles the first message of the OSC line; `None`: none waits.
    pub(super) fn handle_osc(&mut self) -> Option<Flow> {
        let (place, msg) = self.eng.arrivals.osc.pop_front()?;
        Some(self.handle_at(Turn::Waited(place), msg))
    }

    /// After a stop or pause of the whole show, what is void in the OSC line goes out of it at once,
    /// each with the trigger record sent ahead of it, and is answered as refused. The rest keeps
    /// its order.
    pub(super) fn drop_void_osc(&mut self) {
        if !std::mem::take(&mut self.eng.arrivals.show_halted) || !self.osc_waiting() {
            return;
        }
        let waiting = std::mem::take(&mut self.eng.arrivals.osc);
        let mut kept = VecDeque::with_capacity(waiting.len());
        let mut voided = 0u64;
        for (place, msg) in waiting {
            if let Inbox::Osc(osc) = &msg
                && let Inbox::Conn {
                    doc: Some(doc),
                    message: ClientMessage::Transport { id, action },
                    reply,
                } = &**osc
                && (self.cx_of(*doc)).is_some_and(|cx| cx.is_void(action, place))
            {
                fail(reply, *id, ErrorCode::CommandRefused, STOPPED_FIRST);
                kept.pop_back_if(
                    |(_, last)| matches!(last, Inbox::Osc(m) if matches!(**m, Inbox::Trigger { .. })),
                );
                voided += 1;
            } else {
                kept.push_back((place, msg));
            }
        }
        self.eng.arrivals.osc = kept;
        if voided > 0 {
            let text = format!(
                "{voided} OSC message(s) waiting for their turn not carried out: everything was \
                 stopped or paused"
            );
            self.eng.log(LogLevel::Warn, text);
        }
    }

    /// Forgets the stops and pauses that nothing waiting arrived before.
    pub(super) fn forget_halts(&mut self) {
        let first = self.eng.first_waiting();
        for doc in &mut self.docs {
            if doc.halts.latest() > 0 && doc.halts.latest() <= first {
                doc.halts = Halts::default();
            }
        }
    }
}
