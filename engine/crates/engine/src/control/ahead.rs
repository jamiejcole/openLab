// SPDX-License-Identifier: GPL-3.0-or-later

//! The exceptions to the order of the inbox, all for stops.
//!
//! **A stop of everything** (Stop All, Hard Stop All, Panic, Reset All) is the next message carried
//! out, wherever it comes from and whatever waits before it. What waits to start something is called
//! off with it ([`called_off`]): it keeps its place in line, where it does nothing but tell its sender
//! and the log. What it cannot make sound goes on in its turn: an edit, an undo, a playhead move (not
//! past a Reset All, which puts the playheads back), a setting. Whether it is allowed goes by the show
//! as it is, as what waits has not happened yet.
//!
//! **Any other stop, or a pause,** goes ahead of the edits right before it that cannot change what it
//! stops ([`is_inert`]): of what a cue is called, looks like, sounds like and does at its next start. A
//! cue put in a group or taken out of it, removed, added or numbered anew before a stop that names one
//! is stopped by it or not; one given another length may end first and start the next. A start of the
//! very cue it stops that waits there is called off with it. It passes no other start, no GO, no other stop, no undo or redo (which can bring back a setting), no setting and no request
//! (which can decide whether the stop is allowed or what a MIDI message means).
//!
//! What may be passed is listed, and a new command, message or property is not passed until somebody has
//! thought about it. What the engine's own threads report holds no stop up ([`is_report`]): what is stopped
//! is the same on either side of it.
//!
//! It is looked for as the next message is taken, in what has arrived by then, and what counts as a stop
//! is judged then. Nothing is put in lines of its own.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use openlab_core::protocol::{ClientMessage, DocId, TransportAction};
use openlab_core::{Command, CueId, CueProperty, OscControlAction};

use super::guests::stops::may_start;
use super::guests::{GuestMail, ShowStop};
use super::hush::{Hushed, stops_all};
use super::midi::MidiNews;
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
    /// The docs its stops were hushed in as it did.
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
}

impl Line {
    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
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
    /// Puts a message at the end of the line, and hushes at once what the stops of the whole show in
    /// it will stop.
    pub(super) fn line_up(&mut self, line: &mut Line, msg: Inbox) {
        let hushed = if self.hushes() {
            self.hush(&msg)
        } else {
            Hushed::new()
        };
        let stops = !self.stops_everything(&msg).is_empty();
        line.stops += usize::from(stops);
        line.waiting.push_back(Arrived {
            msg,
            hushed,
            stops,
            stopped: Stopped::new(),
        });
    }

    /// Takes the message to carry out next from `line`: a stop of everything, another stop that may go
    /// ahead, or the first.
    pub(super) fn take_next(&mut self, line: &mut Line) -> Option<Arrived> {
        let at = self.stop_all_ahead(line);
        let at = at.or_else(|| self.stop_ahead(line)).unwrap_or(0);
        let next = line.waiting.remove(at)?;
        line.stops -= usize::from(next.stops);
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

    /// A stop of some cues or a pause that may go ahead of what is before it. The starts among that are
    /// called off.
    fn stop_ahead(&self, line: &mut Line) -> Option<usize> {
        // Where the notes for the log begin that belong to what comes next: they go with it.
        let mut notes = None;
        let mut starts = Vec::new();
        let mut found = None;
        for (at, Arrived { msg, .. }) in line.waiting.iter().enumerate() {
            match msg {
                Inbox::Trigger { .. } | Inbox::OscReceived { .. } => notes = notes.or(Some(at)),
                msg if is_report(msg) => {}
                msg if command_of(msg).is_some_and(is_inert) => notes = None,
                msg if starts_of(msg).is_some() => {
                    starts.push(at);
                    notes = None;
                }
                msg => {
                    found = self.stops_some(msg).then_some((at, notes));
                    break;
                }
            }
        }
        let (at, notes) = found?;
        if starts.is_empty() || notes.is_some() {
            // The notes are taken first, and then it is looked for again.
            let all = self.are_stopped(line, &starts, at);
            return (starts.is_empty() || all).then_some(notes.unwrap_or(at));
        }
        if !self.are_stopped(line, &starts, at) {
            return None;
        }
        let (doc, _) = action_of(&line.waiting.get(at)?.msg)?;
        for start in starts {
            if let Some(start) = line.waiting.get_mut(start)
                && !start.stopped.iter().any(|(d, _)| *d == doc)
            {
                start.stopped.push((doc, false));
            }
        }
        Some(at)
    }

    /// Whether each of `starts` in `line` starts only what the message at `stop` stops.
    fn are_stopped(&self, line: &Line, starts: &[usize], stop: usize) -> bool {
        let stop = line.waiting.get(stop).and_then(|a| action_of(&a.msg));
        let Some((doc, cues)) = stop.map(|(doc, action)| (doc, stopped_cues(action))) else {
            return false;
        };
        (starts.iter()).all(|at| {
            let start = line.waiting.get(*at).and_then(|a| starts_of(&a.msg));
            start.is_some_and(|(d, started)| d == doc && started.iter().all(|c| cues.contains(c)))
        })
    }

    /// Whether `msg` only stops cues it names, or pauses.
    fn stops_some(&self, msg: &Inbox) -> bool {
        match msg {
            Inbox::Conn { message, .. } | Inbox::Osc { message, .. } => {
                matches!(message, ClientMessage::Transport { action, .. } if only_stops(action))
            }
            Inbox::OscHere { here, .. } => here.only_stops(),
            // Whether it is allowed hangs on requests, which it does not pass.
            Inbox::Guest(GuestMail::ShowStop { stop, .. }) => *stop == ShowStop::PauseAll,
            // A cue that is added can have the same message for its trigger.
            Inbox::Midi(MidiNews::Input(packet)) => self.midi_only_stops(packet),
            _ => false,
        }
    }
}

/// Whether `msg` is what a thread of the engine's own, or a link to another computer, has to report. A
/// guest's own messages wait in lines of their own from there.
fn is_report(msg: &Inbox) -> bool {
    match msg {
        Inbox::Probe(..)
        | Inbox::Device(..)
        | Inbox::Net(..)
        | Inbox::Waveform { .. }
        | Inbox::WaveformPartial { .. }
        | Inbox::Chain { .. }
        | Inbox::Doc(_)
        | Inbox::Copy(_)
        | Inbox::Template(_)
        | Inbox::Watch(_)
        | Inbox::Log { .. }
        | Inbox::OscCaptured { .. }
        | Inbox::Input(_)
        | Inbox::Stage(_)
        | Inbox::AuditionStage(..)
        | Inbox::AppConnected { .. }
        | Inbox::AppsGone
        | Inbox::Hosts(_) => true,
        Inbox::Midi(news) => !matches!(news, MidiNews::Input(_)),
        Inbox::Guest(mail) => !matches!(mail, GuestMail::ShowStop { .. }),
        Inbox::Client { .. }
        | Inbox::Conn { .. }
        | Inbox::Osc { .. }
        | Inbox::OscHere { .. }
        | Inbox::Override { .. }
        | Inbox::Trigger { .. }
        | Inbox::OscReceived { .. }
        | Inbox::BesideRemote { .. }
        | Inbox::Shutdown => false,
    }
}

/// The transport action of `msg`, and the doc it is for.
fn action_of(msg: &Inbox) -> Option<(DocId, &TransportAction)> {
    let (doc, message) = match msg {
        Inbox::Conn {
            doc: Some(doc),
            message,
            ..
        }
        | Inbox::Osc { doc, message, .. } => (*doc, message),
        _ => return None,
    };
    match message {
        ClientMessage::Transport { action, .. } => Some((doc, action)),
        _ => None,
    }
}

/// The cues `msg` starts, if that is all it does.
fn starts_of(msg: &Inbox) -> Option<(DocId, Vec<CueId>)> {
    let one = |action: &TransportAction| match action {
        TransportAction::Start { cue, .. } => Some(*cue),
        _ => None,
    };
    let (doc, action) = action_of(msg)?;
    let cues = match action {
        TransportAction::Batch { actions } => actions.iter().map(one).collect::<Option<_>>()?,
        action => vec![one(action)?],
    };
    Some((doc, cues))
}

/// The cues `action` stops for good, by name.
fn stopped_cues(action: &TransportAction) -> Vec<CueId> {
    match action {
        TransportAction::Stop { cue, .. }
        | TransportAction::HardStop { cue }
        | TransportAction::PanicCue { cue } => vec![*cue],
        TransportAction::Batch { actions } => actions.iter().flat_map(stopped_cues).collect(),
        _ => Vec::new(),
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

fn command_of(msg: &Inbox) -> Option<&Command> {
    let (Inbox::Conn { message, .. } | Inbox::Osc { message, .. }) = msg else {
        return None;
    };
    match message {
        ClientMessage::Command { command, .. } => Some(command),
        _ => None,
    }
}

/// Whether `command` leaves every cue where it is, with its number, and what runs running as it does
/// but for its sound: what a stop of some cues, or a pause, may pass.
fn is_inert(command: &Command) -> bool {
    match command {
        Command::SetCueProperty { property, .. } | Command::BatchSet { property, .. } => {
            keeps_running(property)
        }
        Command::Transaction { commands } => {
            commands.iter().all(|c| !is_transaction(c) && is_inert(c))
        }
        _ => false,
    }
}

/// Commands refuse one inside another; the look must not go down into it.
fn is_transaction(command: &Command) -> bool {
    matches!(command, Command::Transaction { .. })
}

fn keeps_running(property: &CueProperty) -> bool {
    match property {
        CueProperty::Name { .. }
        | CueProperty::Notes { .. }
        | CueProperty::Color { .. }
        | CueProperty::SecondColor { .. }
        | CueProperty::Flagged { .. }
        | CueProperty::Armed { .. }
        | CueProperty::AutoLoad { .. }
        | CueProperty::SkipIfDisarmed { .. }
        | CueProperty::PreWait { .. }
        | CueProperty::SecondTrigger { .. }
        | CueProperty::SecondTriggerOnRelease { .. }
        | CueProperty::FadeAndStopOthers { .. }
        | CueProperty::DuckOthers { .. } => true,
        // A fader's.
        CueProperty::KindFields { value } => value.keys().all(|field| field == "levels"),
        _ => false,
    }
}
