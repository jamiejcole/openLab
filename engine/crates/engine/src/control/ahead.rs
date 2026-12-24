// SPDX-License-Identifier: GPL-3.0-or-later

//! The one exception to the order of the inbox: a stop goes ahead of the edits of cues that wait
//! right before it, if none of them has the same sender. So a stop from OSC, MIDI or a guest waits
//! for the message under way and not for a paste of the app's.
//!
//! It is looked for as the next message is taken, in what has arrived by then, so what counts as a
//! stop is judged as it is carried out. Nothing is put in lines of its own:
//! - anything in between that is no edit of a cue (a start, another stop, an undo, a setting, which
//!   can decide whether the stop is allowed or what a MIDI message means) ends the look, so a stop
//!   passes nothing else and nothing passes a stop;
//! - all connections of the app are one sender, and so are all OSC peers;
//! - a reset keeps its place: it also puts the playhead on the list's first cue, which an edit before
//!   it can change, and with it what the next GO fires.

use std::collections::VecDeque;

use openlab_core::protocol::{ClientMessage, TransportAction};
use openlab_core::{Command, OscControlAction};

use super::guests::GuestMail;
use super::hush::Hushed;
use super::midi::MidiNews;
use super::{Control, Inbox};

/// The messages that have arrived, each with its stops that were hushed as it did.
pub(super) type Line = VecDeque<(Inbox, Hushed)>;

#[derive(Clone, Copy, PartialEq)]
enum Sender {
    App,
    Osc,
    Guest,
    Midi,
}

impl Control {
    /// Takes the message to carry out next from `line`: the first, or a stop that may go ahead of it.
    pub(super) fn take_next(&self, line: &mut Line) -> Option<(Inbox, Hushed)> {
        let at = self.stop_ahead(line).unwrap_or(0);
        line.remove(at)
    }

    fn stop_ahead(&self, line: &Line) -> Option<usize> {
        let (mut app, mut osc) = (false, false);
        // Where the notes for the log begin that belong to what comes next: they go with it.
        let mut notes = None;
        for (at, (msg, _)) in line.iter().enumerate() {
            match edits_cues(msg) {
                Some(Sender::Osc) => osc = true,
                Some(_) => app = true,
                None if matches!(msg, Inbox::Trigger { .. } | Inbox::OscReceived { .. }) => {
                    notes = notes.or(Some(at));
                    continue;
                }
                // Nothing to pass.
                None if !app && !osc => return None,
                None => {
                    let passes = match self.stops_only(msg)? {
                        Sender::App => !app,
                        Sender::Osc => !osc,
                        Sender::Guest | Sender::Midi => true,
                    };
                    return passes.then_some(notes.unwrap_or(at));
                }
            }
            notes = None;
        }
        None
    }

    /// Whose stop `msg` is, if it only stops or pauses.
    fn stops_only(&self, msg: &Inbox) -> Option<Sender> {
        let (message, sender) = match msg {
            Inbox::Conn { message, .. } => (message, Sender::App),
            Inbox::Osc { message, .. } => (message, Sender::Osc),
            // Whether it is allowed hangs on requests, which it does not pass.
            Inbox::Guest(GuestMail::ShowStop { .. }) => return Some(Sender::Guest),
            Inbox::Midi(MidiNews::Input(packet)) => {
                return self.midi_only_stops(packet).then_some(Sender::Midi);
            }
            _ => return None,
        };
        let stops = match message {
            ClientMessage::Panic { .. } => true,
            ClientMessage::Transport { action, .. } => match action {
                TransportAction::Batch { actions } => actions.iter().all(stops),
                action => stops(action),
            },
            _ => false,
        };
        stops.then_some(sender)
    }
}

fn stops(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Panic
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::PauseAll
            | TransportAction::Stop { .. }
            | TransportAction::HardStop { .. }
            | TransportAction::PanicCue { .. }
            | TransportAction::Pause { .. }
    )
}

/// Whether a workspace control that MIDI is mapped to stops or pauses the whole show. Not one of the
/// selected cue: the playhead, and so which cue that is, can hang on the edits before it.
pub(super) fn control_stops(control: &OscControlAction) -> bool {
    matches!(
        control,
        OscControlAction::PanicAll | OscControlAction::PauseAll
    )
}

/// Whose edit of cues, and nothing but cues, `msg` is.
fn edits_cues(msg: &Inbox) -> Option<Sender> {
    let (message, sender) = match msg {
        Inbox::Conn { message, .. } => (message, Sender::App),
        Inbox::Osc { message, .. } => (message, Sender::Osc),
        _ => return None,
    };
    let ClientMessage::Command { command, .. } = message else {
        return None;
    };
    let edits = match &**command {
        Command::Transaction { commands } => commands.iter().all(is_of_cues),
        command => is_of_cues(command),
    };
    edits.then_some(sender)
}

fn is_of_cues(command: &Command) -> bool {
    matches!(
        command,
        Command::AddCue { .. }
            | Command::Paste { .. }
            | Command::PasteClipboard { .. }
            | Command::RemoveCue { .. }
            | Command::MoveCue { .. }
            | Command::ReparentCue { .. }
            | Command::SetCueProperty { .. }
            | Command::BatchSet { .. }
            | Command::SetCueNumbers { .. }
            | Command::Renumber { .. }
    )
}
