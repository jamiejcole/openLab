// SPDX-License-Identifier: GPL-3.0-or-later

//! The one exception to the order of the inbox: a stop goes ahead of the edits of cues that wait
//! right before it, if none of them has the same sender and none can change what it stops. So a stop
//! from OSC, MIDI or a guest waits for the message under way and not for what the app sent.
//!
//! What may be passed is listed; anything else ends the look, so a command, message or property that
//! is new is not passed until somebody has thought about it:
//! - a stop of everything (Stop All, Hard Stop, Panic) passes every edit of cues ([`edits_cues`]):
//!   wherever a cue is and whatever it is set to, it stops;
//! - any other stop or pause passes only edits of what a cue is called, looks like, sounds like and
//!   does at its next start ([`is_inert`]). A cue put in a group or taken out of it, removed, added
//!   or numbered anew before a stop that names one is stopped by it or not; one given another length
//!   may end first and start the next;
//! - no stop passes a start, another stop, an undo or redo (which can bring back a setting), a setting
//!   or a request (which can decide whether the stop is allowed, how long a panic takes or what a MIDI
//!   message means), and nothing passes a stop;
//! - all connections of the app are one sender, and so are all OSC peers;
//! - where the playheads are, which the OSC task asks before a message for the selected cue (it can be
//!   a stop), is answered ahead of the edits that a stop of one cue may pass, whoever sent them: none
//!   moves a playhead. Every stop passes the question, which changes nothing;
//! - a reset keeps its place: it also puts the playhead on the list's first cue, which an edit before
//!   it can change, and with it what the next GO fires.
//!
//! It is looked for as the next message is taken, in what has arrived by then, so what counts as a
//! stop is judged as it is carried out. Nothing is put in lines of its own.

use std::collections::VecDeque;

use openlab_core::protocol::{ClientMessage, TransportAction};
use openlab_core::{Command, CueProperty, OscControlAction};

use super::guests::{GuestMail, ShowStop};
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

/// What a message stops.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    /// All of a show, for good.
    Everything,
    /// The cues it names; or all, but only for a while (a pause); or what a MIDI message is mapped to.
    Some,
}

impl Control {
    /// Takes the message to carry out next from `line`: the first, or a stop or a question that may
    /// go ahead of it.
    pub(super) fn take_next(&self, line: &mut Line) -> Option<(Inbox, Hushed)> {
        let at = self.stop_ahead(line).unwrap_or(0);
        line.remove(at)
    }

    fn stop_ahead(&self, line: &Line) -> Option<usize> {
        let (mut app, mut osc) = (false, false);
        let mut inert = true;
        // Where the notes for the log begin that belong to what comes next: they go with it.
        let mut notes = None;
        for (at, (msg, _)) in line.iter().enumerate() {
            if matches!(msg, Inbox::Trigger { .. } | Inbox::OscReceived { .. }) {
                notes = notes.or(Some(at));
                continue;
            }
            if let Some((sender, command)) = command_of(msg)
                && edits_cues(command)
            {
                match sender {
                    Sender::Osc => osc = true,
                    _ => app = true,
                }
                inert &= is_inert(command);
                notes = None;
                continue;
            }
            if matches!(msg, Inbox::OscPlaces { .. }) {
                if inert {
                    return Some(at);
                }
                continue;
            }
            // Nothing to pass.
            if !app && !osc {
                return None;
            }
            let (sender, reach) = self.stops_only(msg)?;
            let own = match sender {
                Sender::App => app,
                Sender::Osc => osc,
                Sender::Guest | Sender::Midi => false,
            };
            let passes = !own && (inert || reach == Reach::Everything);
            return passes.then_some(notes.unwrap_or(at));
        }
        None
    }

    /// Whose stop `msg` is and what it stops, if it only stops or pauses.
    fn stops_only(&self, msg: &Inbox) -> Option<(Sender, Reach)> {
        let (message, sender) = match msg {
            Inbox::Conn { message, .. } => (message, Sender::App),
            Inbox::Osc { message, .. } => (message, Sender::Osc),
            // Whether it is allowed hangs on requests, which it does not pass.
            Inbox::Guest(GuestMail::ShowStop { stop, .. }) => {
                let reach = match stop {
                    ShowStop::StopAll | ShowStop::HardStopAll | ShowStop::Panic => {
                        Reach::Everything
                    }
                    ShowStop::PauseAll => Reach::Some,
                };
                return Some((Sender::Guest, reach));
            }
            // A cue that is added can have the same message for its trigger.
            Inbox::Midi(MidiNews::Input(packet)) => {
                return (self.midi_only_stops(packet)).then_some((Sender::Midi, Reach::Some));
            }
            _ => return None,
        };
        let reach = match message {
            ClientMessage::Panic { .. } => Reach::Everything,
            ClientMessage::Transport { action, .. } => match action {
                TransportAction::Panic
                | TransportAction::StopAll
                | TransportAction::HardStopAll => Reach::Everything,
                TransportAction::Batch { actions } if actions.iter().all(stops_some) => Reach::Some,
                action if stops_some(action) => Reach::Some,
                _ => return None,
            },
            _ => return None,
        };
        Some((sender, reach))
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

/// Whether a workspace control that MIDI is mapped to stops or pauses the whole show. Not one of the
/// selected cue: the playhead, and so which cue that is, can hang on the edits before it.
pub(super) fn control_stops(control: &OscControlAction) -> bool {
    matches!(
        control,
        OscControlAction::PanicAll | OscControlAction::PauseAll
    )
}

fn command_of(msg: &Inbox) -> Option<(Sender, &Command)> {
    let (message, sender) = match msg {
        Inbox::Conn { message, .. } => (message, Sender::App),
        Inbox::Osc { message, .. } => (message, Sender::Osc),
        _ => return None,
    };
    match message {
        ClientMessage::Command { command, .. } => Some((sender, command)),
        _ => None,
    }
}

/// Whether `command` edits cues and nothing else: what a stop of everything may pass.
fn edits_cues(command: &Command) -> bool {
    match command {
        Command::AddCue { .. }
        | Command::Paste { .. }
        | Command::PasteClipboard { .. }
        | Command::RemoveCue { .. }
        | Command::MoveCue { .. }
        | Command::ReparentCue { .. }
        | Command::SetCueProperty { .. }
        | Command::BatchSet { .. }
        | Command::SetCueNumbers { .. }
        | Command::Renumber { .. } => true,
        Command::Transaction { commands } => {
            commands.iter().all(|c| !is_transaction(c) && edits_cues(c))
        }
        _ => false,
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
