// SPDX-License-Identifier: GPL-3.0-or-later

//! What the settings pages and the inspector share for MIDI: the device list, typed bytes, and
//! capture of a voice message: the next one any input device sends becomes a cue's trigger
//! or a workspace control's message. The engine holds one wait per workspace, so a window has one
//! too. It ends when the message is taken, when the thing it was for goes off screen (another cue
//! shown, the page left, the settings window closed) and in Show Mode, and then changes nothing.

use openlab_core::protocol::{Request, ResultData};
use openlab_core::{
    ByteMatch, Command, CueId, MIDI_DATA_MAX, MidiControl, MidiControls, OscControlAction,
    VoiceMessage, WorkspaceSetting,
};

use super::inspector::triggers;
use super::window::{Do, View};
use crate::strings::settings as words;

/// What the wait is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The workspace control row of an action.
    Control(OscControlAction),
    /// The trigger of the cues that were shown when it began, or of a list by its stand-in's id.
    Trigger(Vec<CueId>),
}

/// A wait and whether a frame has gone by since it began: a message the store kept from an
/// earlier wait is cleared with the request that starts this one, and is not this one's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub wait: Wait,
    armed: bool,
}

/// Asks the engine for the MIDI devices once; its pushes keep the list after that.
pub fn ask_devices(view: &mut View<'_>) {
    if view.win.midi_asked || !view.bound || !view.doc.answers(&Request::ListMidiDevices) {
        return;
    }
    view.win.midi_asked = true;
    view.out.push(Do::Ask(
        Request::ListMidiDevices,
        Box::new(|app, key, answer| {
            let Ok(body) = answer else {
                return;
            };
            if let (Some(ResultData::MidiDevices { inputs, outputs }), Some(doc)) =
                (body.data, app.client.doc_mut(key))
            {
                doc.store.midi_devices = Some(crate::store::MidiDevices { inputs, outputs });
            }
        }),
    ));
}

/// A byte of a trigger or control as typed: empty or `any`, a number from 0 to 127, or `>` or `<`
/// and one.
pub fn byte_match(text: &str) -> Option<ByteMatch> {
    if text.trim().is_empty() {
        return Some(ByteMatch::Any);
    }
    let found: ByteMatch = text.parse().ok()?;
    found
        .value()
        .is_none_or(|v| v <= MIDI_DATA_MAX)
        .then_some(found)
}

pub fn begin(view: &mut View<'_>, wait: Wait) {
    view.win.midi_wait = Some(Waiting { wait, armed: false });
    view.out.push(Do::MidiCapture(true));
}

/// Ends the wait, if there is one: nothing changes.
pub fn end(view: &mut View<'_>) {
    if view.win.midi_wait.take().is_some() {
        view.out.push(Do::MidiCapture(false));
    }
}

/// Whether a wait for `wait` is going on.
pub fn waiting_for(view: &View<'_>, wait: &Wait) -> bool {
    view.win.midi_wait.as_ref().is_some_and(|w| w.wait == *wait)
}

/// Once a frame: ends a wait whose place is gone, and takes a message that came.
pub fn frame(view: &mut View<'_>) {
    let Some(waiting) = view.win.midi_wait.clone() else {
        return;
    };
    if view.doc.edit_locked() || gone(view, &waiting.wait) {
        end(view);
        return;
    }
    if !waiting.armed {
        if let Some(w) = view.win.midi_wait.as_mut() {
            w.armed = true;
        }
        return;
    }
    let Some(message) = view.doc.store.midi_captured else {
        return;
    };
    match waiting.wait {
        Wait::Control(action) => take_control(view, action, message),
        Wait::Trigger(cues) => {
            view.win.midi_wait = None;
            view.out.push(Do::MidiCapture(false));
            triggers::captured(view, &cues, message);
        }
    }
}

/// Whether what the wait is for is no longer in front of the operator.
fn gone(view: &View<'_>, wait: &Wait) -> bool {
    match wait {
        Wait::Control(_) => {
            !(view.win.settings_open
                && view.win.settings_page == super::settings::Page::MidiControls)
        }
        Wait::Trigger(cues) => {
            let list = view.win.inspected_list();
            let shown = match list {
                Some(list) => vec![CueId(list.0)],
                None => view.win.selection.in_order(&view.doc.store),
            };
            let on_triggers = match list {
                Some(_) => view.win.inspector.on_list_triggers(),
                None => view.win.inspector.on_triggers(),
            };
            !view.win.layout.inspector
                || !on_triggers
                || shown.len() != cues.len()
                || !cues.iter().all(|c| shown.contains(c))
        }
    }
}

fn take_control(view: &mut View<'_>, action: OscControlAction, message: VoiceMessage) {
    let controls = view.doc.store.workspace().settings.midi_controls.clone();
    // The controls listen on the workspace's channel only: a message on another could never run
    // the row, so the row keeps waiting and the page says why.
    if let Some(channel) = controls.channel.filter(|c| *c != message.channel) {
        view.win
            .settings
            .say(words::midi_other_channel(message.channel, channel));
        view.out.push(Do::MidiCapture(true));
        return;
    }
    view.win.midi_wait = None;
    view.out.push(Do::MidiCapture(false));
    if !message.command.controls() {
        view.win
            .settings
            .say(words::MIDI_CAPTURE_UNUSABLE.to_owned());
        return;
    }
    let row = MidiControl {
        action,
        command: message.command,
        byte1: openlab_core::ByteMatch::Is(message.data1),
        byte2: if message.command.data_len() == 2 {
            openlab_core::ByteMatch::Is(message.data2)
        } else {
            openlab_core::ByteMatch::Any
        },
    };
    put(view, &controls, |c| {
        c.controls.retain(|r| r.action != action);
        c.controls.push(row);
    });
}

/// Sets the workspace's MIDI controls, all of them, as one edit of its settings. The edit starts
/// from the last one sent and not answered yet, if any, or a later edit would undo it.
pub fn put(view: &mut View<'_>, now: &MidiControls, change: impl FnOnce(&mut MidiControls)) {
    let base = view.win.sent.midi_controls(view.out).unwrap_or(now).clone();
    let mut value = base.clone();
    change(&mut value);
    value
        .controls
        .sort_by_key(|c| OscControlAction::ALL.iter().position(|a| *a == c.action));
    if value != base {
        let setting = WorkspaceSetting::MidiControls {
            value: Box::new(value),
        };
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    }
}
