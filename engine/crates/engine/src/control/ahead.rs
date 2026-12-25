// SPDX-License-Identifier: GPL-3.0-or-later

//! The exception to the order of the inbox.
//!
//! **A stop of everything** (Stop All, Hard Stop All, Panic, Reset All) is the next message carried
//! out, wherever it comes from and whatever waits before it. What waits to start something is called
//! off with it ([`called_off`]): it keeps its place in line, where it does nothing but tell its sender
//! and the log. What it cannot make sound goes on in its turn: an edit, an undo, a playhead move (not
//! past a Reset All, which puts the playheads back), a setting. Whether it is allowed goes by the show
//! as it is, as what waits has not happened yet.
//!
//! **Any other stop** has its turn as every message has, and calls nothing off: a start sent before it
//! happens, and it stops what that started. Its sound does not wait: see `hush`.
//!
//! What counts as a stop of everything is judged as the message arrives and again as it is taken.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use openlab_core::protocol::{ClientMessage, DocId, TransportAction};
use openlab_core::{Command, OscControlAction};

use super::guests::stops::may_start;
use super::guests::{GuestMail, ShowStop};
use super::hush::{Hushed, stops_all};
use super::midi::MidiNews;
use super::voices::HushId;
use super::{Control, Flow, Inbox};

/// What the sender of a start that is called off is told, and the log.
pub(crate) const CALLED_OFF: &str = "it was still waiting when it was stopped";

/// The docs a stop of everything stopped, and whether it was a Reset All.
pub(crate) type Stopped = Vec<(DocId, bool)>;

/// How many stops of everything there have been in each doc, and how many of them reset it: by this the
/// OSC side knows that what still waits there, in no line of the control loop's, is called off.
#[derive(Debug, Default)]
pub struct StopCounts(Mutex<BTreeMap<DocId, (u64, u64)>>);

impl StopCounts {
    pub fn add(&self, doc: DocId, reset: bool) {
        let mut counts = crate::lock(&self.0);
        let (all, resets) = counts.entry(doc).or_default();
        *all += 1;
        *resets += u64::from(reset);
    }

    pub(crate) fn all(&self) -> BTreeMap<DocId, (u64, u64)> {
        crate::lock(&self.0).clone()
    }
}

/// A message that has arrived.
pub(super) struct Arrived {
    msg: Inbox,
    /// What its stops hushed as it did.
    hushed: Hushed,
    /// It was a stop of everything as it arrived.
    stops: bool,
    /// What was stopped since: its starts there are called off.
    stopped: Stopped,
}

/// The messages that have arrived and wait.
#[derive(Default)]
pub(super) struct Line {
    waiting: VecDeque<Arrived>,
    /// How many of them are stops of everything.
    stops: usize,
    /// How many messages have come: the names of their hushes.
    came: u64,
    /// How many of those that wait have hushed cues.
    hushes: usize,
}

/// Most messages in line whose stops of cues are heard before their turn: each looks at all that sounds.
const MAX_HUSHES: usize = 128;

impl Line {
    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The name for the hush of the message that comes now, unless there are too many.
    pub(super) fn new_hush(&self) -> Option<HushId> {
        (self.hushes < MAX_HUSHES).then_some(HushId::Message(self.came))
    }

    /// Whether nothing that waits can move a playhead: what is selected now is so in the turn of the next
    /// message.
    pub(super) fn leaves_the_playheads(&self) -> bool {
        self.waiting.iter().all(|arrived| match &arrived.msg {
            Inbox::Conn { message, .. } | Inbox::Osc { message, .. } => match message {
                // The playhead stays on its cue wherever that is moved.
                ClientMessage::Command { command, .. } => !matches!(
                    **command,
                    Command::RemoveCue { .. }
                        | Command::RemoveCueList { .. }
                        | Command::Transaction { .. }
                ),
                _ => false,
            },
            Inbox::Trigger { .. }
            | Inbox::OscReceived { .. }
            | Inbox::Log { .. }
            | Inbox::Probe(..)
            | Inbox::Waveform { .. }
            | Inbox::WaveformPartial { .. } => true,
            _ => false,
        })
    }
}

/// What becomes of a transport action that waited while everything was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalledOff {
    /// Not done, and its sender is told: it starts, or loads, something.
    Refused,
    /// Nothing is left of it to do: a stop or a pause, or a playhead move before a Reset All.
    Done,
}

/// Whether `action`, which waited while everything was stopped, is called off. Kept in its turn: a reset
/// of a cue and a playhead move. `reset`: the stop was a Reset All.
pub(crate) fn called_off(action: &TransportAction, reset: bool) -> Option<CalledOff> {
    match action {
        action if may_start(action) && !only_stops(action) => Some(CalledOff::Refused),
        TransportAction::Load { .. } | TransportAction::Seek { .. } => Some(CalledOff::Refused),
        TransportAction::StopPreview { .. } => Some(CalledOff::Done),
        action if only_stops(action) => Some(CalledOff::Done),
        TransportAction::SetPlayhead { .. }
        | TransportAction::SetPlayheadByNumber { .. }
        | TransportAction::PlayheadNext { .. }
        | TransportAction::PlayheadPrevious { .. }
        | TransportAction::PlayheadNextSequence { .. }
        | TransportAction::PlayheadPreviousSequence { .. } => reset.then_some(CalledOff::Done),
        _ => None,
    }
}

/// Whether `action` stops or pauses the cues it names, or pauses all of them.
fn only_stops(action: &TransportAction) -> bool {
    match action {
        TransportAction::Batch { actions } => actions.iter().all(stops_some),
        action => stops_some(action),
    }
}

impl Control {
    /// Puts a message at the end of the line, and hushes at once what the stops in it will stop.
    pub(super) fn line_up(&mut self, line: &mut Line, msg: Inbox) {
        line.came += 1;
        let hushed = if self.hushes() {
            self.hush(&msg, line)
        } else {
            Hushed::default()
        };
        if matches!(msg, Inbox::OscHush { .. }) {
            return;
        }
        let stops = !self.stops_everything(&msg).is_empty();
        line.stops += usize::from(stops);
        line.hushes += usize::from(hushed.has_cues());
        line.waiting.push_back(Arrived {
            msg,
            hushed,
            stops,
            stopped: Stopped::new(),
        });
    }

    /// Takes the message to carry out next from `line`: a stop of everything, or the first.
    pub(super) fn take_next(&mut self, line: &mut Line) -> Option<Arrived> {
        let at = self.stop_all_ahead(line).unwrap_or(0);
        let next = line.waiting.remove(at)?;
        line.stops -= usize::from(next.stops);
        line.hushes -= usize::from(next.hushed.has_cues());
        Some(next)
    }

    /// Handles a message in its turn.
    pub(super) fn handle_arrived(&mut self, arrived: Arrived) -> Flow {
        self.eng.stopped_since = arrived.stopped;
        let flow = self.handle_hushed(arrived.msg, arrived.hushed);
        self.eng.stopped_since = Stopped::new();
        flow
    }

    /// The first stop of everything in line, or the note for the log that belongs to it. What waits
    /// before it is told that it was.
    fn stop_all_ahead(&mut self, line: &mut Line) -> Option<usize> {
        if line.stops == 0 {
            return None;
        }
        let at = line.waiting.iter().position(|a| a.stops)?;
        let stop = line.waiting.get_mut(at)?;
        let osc = matches!(stop.msg, Inbox::Osc { .. });
        // Judged as the show is now.
        let stopped = self.stops_everything(&stop.msg);
        if stopped.is_empty() {
            stop.stops = false;
            line.stops -= 1;
            return self.stop_all_ahead(line);
        }
        let notes = (line.waiting.iter().take(at).rev())
            .take_while(|a| matches!(a.msg, Inbox::Trigger { .. } | Inbox::OscReceived { .. }))
            .count();
        if notes > 0 {
            return Some(at - notes);
        }
        // The OSC side knows of its own as it sends them.
        if !osc && let Some(osc) = &self.eng.config.osc {
            stopped
                .iter()
                .for_each(|(doc, reset)| osc.stops().add(*doc, *reset));
        }
        self.eng.guests.call_off_starts(&stopped);
        for before in line.waiting.iter_mut().take(at) {
            for (doc, reset) in &stopped {
                match before.stopped.iter_mut().find(|(d, _)| d == doc) {
                    Some((_, was)) => *was |= reset,
                    None => before.stopped.push((*doc, *reset)),
                }
            }
        }
        Some(at)
    }

    /// The docs `msg` stops everything in; none: it is no such stop, or not allowed.
    fn stops_everything(&self, msg: &Inbox) -> Stopped {
        let of = |doc: Option<DocId>, message: &ClientMessage| match (message, doc) {
            (ClientMessage::Panic { .. }, _)
            | (
                ClientMessage::Transport {
                    action: TransportAction::Panic,
                    ..
                },
                None,
            ) => self.doc_ids().into_iter().map(|doc| (doc, false)).collect(),
            (ClientMessage::Transport { action, .. }, Some(doc)) if stops_all(action) => {
                vec![(doc, matches!(action, TransportAction::ResetAll))]
            }
            _ => Stopped::new(),
        };
        match msg {
            Inbox::Conn { doc, message, .. } => of(*doc, message),
            Inbox::Osc { doc, message, .. } => of(Some(*doc), message),
            Inbox::Client { message, .. } => of(self.doc_ids().first().copied(), message),
            Inbox::BesideRemote { message, .. } => match message {
                ClientMessage::Panic { .. } => of(None, message),
                _ => Stopped::new(),
            },
            Inbox::Guest(GuestMail::ShowStop { guest, stop, .. })
                if *stop != ShowStop::PauseAll =>
            {
                let doc = self.may_stop_the_show(*guest, *stop);
                doc.into_iter().map(|doc| (doc, false)).collect()
            }
            Inbox::Midi(MidiNews::Input(packet)) => self.midi_stops_everything(packet),
            _ => Stopped::new(),
        }
    }
}

fn stops_some(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::PauseAll
            | TransportAction::Stop { .. }
            | TransportAction::HardStop { .. }
            | TransportAction::PanicCue { .. }
            | TransportAction::Pause { .. }
    )
}

/// Whether a workspace control that MIDI is mapped to pauses, stops or resets the whole show. Not one of the
/// selected cue: the playhead, and so which cue that is, can hang on the edits before it.
pub(super) fn control_stops(control: &OscControlAction) -> bool {
    matches!(
        control,
        OscControlAction::PanicAll | OscControlAction::PauseAll | OscControlAction::ResetAll
    )
}
