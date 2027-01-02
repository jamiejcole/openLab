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
use super::voices::{Cover, Hush, Until};
use super::{Control, Flow, Inbox, OscJudged};

/// What the sender of a start that is called off is told, and the log.
pub(crate) const CALLED_OFF: &str = "it was still waiting when it was stopped";

/// What the OSC side is told of a stop of everything whose sender may not stop the show any more.
pub(crate) const NOT_ALLOWED: &str = "its sender may not do this over OSC any more";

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
    /// How many messages have come: the names of their covers.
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

    /// The name for the covers of the message that comes now, unless there are too many.
    pub(super) fn new_cover(&self) -> Option<Until> {
        (self.hushes < MAX_HUSHES).then_some(Until::Message(self.came))
    }

    /// Whether a stop that comes now, asked for so, will stop in its turn what `covers` say, whatever
    /// waits before it.
    pub(super) fn settles(&self, covers: &[(Cover, Hush)], asked: Asked) -> bool {
        self.waiting.iter().all(|arrived| match &arrived.msg {
            Inbox::Conn { message, .. }
            | Inbox::Osc { message, .. }
            | Inbox::Client { message, .. } => match message {
                ClientMessage::Command { command, .. } => !may_take(command, covers, asked),
                ClientMessage::Transport { .. } | ClientMessage::Hotkey { .. } => {
                    asked != Asked::Selected
                }
                _ => false,
            },
            Inbox::Midi(_) => asked != Asked::Selected,
            Inbox::OscHere { here, .. } => {
                here.only_stops()
                    || !here.restructures()
                        && (asked == Asked::Id || asked == Asked::Number && !here.writes())
            }
            Inbox::Trigger { .. }
            | Inbox::OscReceived { .. }
            | Inbox::OscHushOver { .. }
            | Inbox::Override { .. }
            | Inbox::Log { .. }
            | Inbox::Probe(..)
            | Inbox::Waveform { .. }
            | Inbox::WaveformPartial { .. } => true,
            _ => false,
        })
    }
}

/// The shows a message is for.
enum Scope {
    None,
    Doc(DocId),
    All,
}

/// What a stop names its cue by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Asked {
    Id,
    Number,
    /// The cue at the playhead.
    Selected,
}

/// Whether `command` may take something `covers` say out of what a stop asked for so stops.
fn may_take(command: &Command, covers: &[(Cover, Hush)], asked: Asked) -> bool {
    match command {
        Command::RemoveCue { .. } | Command::RemoveCueList { .. } => true,
        Command::Transaction { commands } => commands.iter().any(|c| may_take(c, covers, asked)),
        Command::ReparentCue { id, .. } => covers.iter().any(|(c, _)| c.cues.contains(id)),
        // The playhead stays on its cue wherever that is moved.
        _ if asked != Asked::Number => false,
        Command::SetCueProperty { .. } | Command::BatchSet { .. } | Command::MoveCue { .. } => {
            false
        }
        _ => true,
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
        // What it was to move has stopped.
        TransportAction::Scrub { .. } => Some(CalledOff::Done),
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

    /// Takes the message to carry out next from `line`: a stop of everything, or the first that need not wait
    /// for the cue engine ([`Self::first_ready`]). `None`: none is left, or a tick must come first.
    pub(super) fn take_next(&mut self, line: &mut Line) -> Option<Arrived> {
        let at = match self.stop_all_ahead(line) {
            Some(at) => at,
            None => self.first_ready(line)?,
        };
        let next = line.waiting.remove(at)?;
        line.stops -= usize::from(next.stops);
        line.hushes -= usize::from(next.hushed.has_cues());
        Some(next)
    }

    /// Whether the cue engine has not worked out yet all that was asked of it in `doc`.
    pub(super) fn is_asked(&self, doc: DocId) -> bool {
        let mut docs = self.docs.iter().filter(|d| d.id == doc);
        docs.any(|d| d.model.engine().asks().1.is_some())
    }

    /// The first message in line that may be carried out. A message of a show finds that show as all before
    /// it left it: a GO judges what its operator saw, an edit takes no cue from a GO before it. So it waits
    /// for what the cue engine was asked for before, and what comes after it in that show with it. A stop
    /// or pause at the front has its turn in the cue engine's own line.
    fn first_ready(&self, line: &Line) -> Option<usize> {
        let mut held: Vec<DocId> = self.doc_ids();
        held.retain(|doc| self.is_asked(*doc));
        if held.is_empty() {
            return (!line.is_empty()).then_some(0);
        }
        // Those with a message that waits here.
        let mut behind: Vec<DocId> = Vec::new();
        let docs = self.doc_ids();
        for (at, arrived) in line.waiting.iter().enumerate() {
            let of = match self.scope_of(&arrived.msg) {
                Scope::None => return Some(at),
                Scope::Doc(doc) => vec![doc],
                Scope::All => docs.clone(),
            };
            let waits = of.iter().any(|doc| behind.contains(doc))
                || of.iter().any(|doc| held.contains(doc))
                    && !self.has_its_turn_there(&arrived.msg);
            if !waits {
                return Some(at);
            }
            behind.extend(of);
            behind.sort();
            behind.dedup();
            if behind.len() >= docs.len() {
                return None;
            }
        }
        None
    }

    fn scope_of(&self, msg: &Inbox) -> Scope {
        match msg {
            Inbox::Conn { doc: Some(doc), .. }
            | Inbox::Osc { doc, .. }
            | Inbox::OscHere { doc, .. }
            | Inbox::OscHushOver { doc, .. } => Scope::Doc(*doc),
            Inbox::Conn { doc: None, .. }
            | Inbox::BesideRemote { .. }
            | Inbox::Midi(MidiNews::Input(_))
            | Inbox::Shutdown => Scope::All,
            Inbox::Client { .. } => self
                .doc_ids()
                .first()
                .map_or(Scope::None, |d| Scope::Doc(*d)),
            _ => Scope::None,
        }
    }

    /// Whether `msg` does nothing but stop or pause, or nothing to the show at all.
    fn has_its_turn_there(&self, msg: &Inbox) -> bool {
        match msg {
            Inbox::Conn { message, .. }
            | Inbox::Osc { message, .. }
            | Inbox::Client { message, .. } => match message {
                ClientMessage::Transport { action, .. } => stops_all(action) || only_stops(action),
                ClientMessage::Panic { .. } => true,
                _ => false,
            },
            Inbox::OscHere { here, .. } => {
                // Whose cue the playhead says is known once it stands.
                here.only_stops() && here.names_by_number().is_some()
            }
            Inbox::OscHushOver { .. } | Inbox::Shutdown => true,
            Inbox::Midi(MidiNews::Input(packet)) => self.midi_only_stops(packet),
            _ => false,
        }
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

    /// Whether the sender of a stop over OSC may stop what plays in `doc` as that show is now.
    pub(super) fn osc_may_stop(&self, doc: DocId, judged: Option<&OscJudged>) -> bool {
        let of = self.docs.iter().find(|d| d.id == doc);
        of.zip(judged)
            .is_none_or(|(d, judged)| judged.may_stop(&d.model.ws().settings))
    }

    /// The docs `msg` stops everything in; none: it is no such stop, or not allowed.
    fn stops_everything(&self, msg: &Inbox) -> Stopped {
        let of = |doc: Option<DocId>, message: &ClientMessage| match (message, doc) {
            (ClientMessage::Panic { .. }, _)
            | (
                ClientMessage::Transport {
                    action: TransportAction::Panic { .. },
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
            Inbox::Osc {
                doc,
                message,
                judged,
                ..
            } if self.osc_may_stop(*doc, judged.as_deref()) => of(Some(*doc), message),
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
