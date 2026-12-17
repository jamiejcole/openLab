// SPDX-License-Identifier: GPL-3.0-or-later

//! A MIDI cue's settings: the patch it sends through, what it sends (a voice message with an
//! optional fade of its value, a MIDI Show Control message, or SysEx bytes as hex text), and Send
//! Now. A number out of range is said and the field keeps the cue's value; SysEx text is taken as
//! typed, and the engine says in the cue's problem why it cannot be sent.

use eframe::egui::{self, RichText, TextEdit, Ui};
use openlab_core::protocol::TransportAction;
use openlab_core::{
    Command, Cue, CueKind, MAX_MSC_FIELD, MidiCommand, MidiCue, MidiMessageType, MidiPatch,
    MidiPatchId, MscCommand, PITCH_BEND_MAX, msc_field_problem,
};

use super::{Chosen, change, pick, short, typed};
use crate::cues::{self, Field};
use crate::ui::midi as shared;
use crate::ui::settings::Page;
use crate::ui::window::{Do, View};
use crate::{strings, ui::cue_list};

/// The MSC command formats the pop-up lists.
const FORMATS: [u8; 8] = [0x01, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x7F];

fn message(cue: &Cue) -> Option<&MidiCue> {
    match &cue.kind {
        CueKind::Midi { message, .. } => Some(message),
        _ => None,
    }
}

/// What every chosen cue's message holds, where they agree.
fn read<T: PartialEq>(chosen: Chosen<'_>, read: impl Fn(&MidiCue) -> T) -> Option<T> {
    chosen.same(|c| message(c).map(&read)).flatten()
}

/// Edits the message of each chosen cue, as one undo step.
fn edit(view: &mut View<'_>, chosen: Chosen<'_>, edit: impl Fn(&mut MidiCue)) {
    change(view, chosen, None, |kind| {
        if let CueKind::Midi { message, .. } = kind {
            edit(message);
        }
    });
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    shared::ask_devices(view);
    patch(ui, view, chosen);
    ui.add_space(6.0);
    let kind = read(chosen, |m| m.message_type);
    match kind {
        Some(MidiMessageType::Voice) => voice(ui, view, chosen),
        Some(MidiMessageType::Msc) => msc(ui, view, chosen),
        Some(MidiMessageType::Sysex) => sysex(ui, view, chosen),
        None => {
            ui.label(RichText::new(strings::MIXED).color(view.look.dim));
        }
    }
    if !chosen.many()
        && let Some(why) = cue_list::state_detail(&view.doc.store, chosen.first().id)
    {
        ui.add_space(6.0);
        ui.label(RichText::new(why).size(12.0).color(view.look.yellow));
    }
}

fn patch(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(strings::MIDI_PATCH);
        let none: Option<MidiPatchId> = None;
        let patches = view.doc.store.workspace().midi_patches.clone();
        let items: Vec<_> = patches
            .iter()
            .map(|p| (Some(p.id), p.name.clone()))
            .chain([(none, strings::MIDI_NO_PATCH.to_owned())])
            .collect();
        let now = chosen.same(|c| match &c.kind {
            CueKind::Midi { patch, .. } => *patch,
            _ => None,
        });
        if let Some(to) = pick(ui, strings::MIDI_PATCH, 220.0, now.as_ref(), &items) {
            change(view, chosen, None, |kind| {
                if let CueKind::Midi { patch, .. } = kind {
                    *patch = to;
                }
            });
        }
        new_patch(ui, view, chosen, &patches);
        if ui.button(strings::MIDI_EDIT_PATCHES).clicked() {
            view.win.settings_open = true;
            view.win.settings_page = Page::MidiOutputs;
        }
        ui.add_space(6.0);
        ui.label(strings::MIDI_MESSAGE);
        let types = [
            MidiMessageType::Voice,
            MidiMessageType::Msc,
            MidiMessageType::Sysex,
        ]
        .map(|t| (t, strings::midi_message_type(t).to_owned()));
        let now = read(chosen, |m| m.message_type);
        if let Some(to) = pick(ui, strings::MIDI_MESSAGE, 190.0, now.as_ref(), &types) {
            edit(view, chosen, |m| m.message_type = to);
        }
        if ui.button(strings::MIDI_SEND).clicked() {
            // What was being typed went when the button took the focus.
            let actions = chosen
                .iter()
                .map(|c| TransportAction::Preview { cue: c.id })
                .collect();
            view.out.push(Do::Transport(actions));
        }
    });
}

/// A patch on an output no patch sends to yet, named after it and chosen for the cues, as one
/// undo step.
fn new_patch(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, patches: &[MidiPatch]) {
    let outputs = view
        .doc
        .store
        .midi_devices
        .as_ref()
        .map(|d| d.outputs.clone())
        .unwrap_or_default();
    let free: Vec<&String> = outputs
        .iter()
        .filter(|o| !patches.iter().any(|p| p.device.as_ref() == Some(*o)))
        .collect();
    let mut made = None;
    ui.menu_button(strings::MIDI_NEW_PATCH, |ui| {
        if free.is_empty() {
            ui.label(RichText::new(strings::MIDI_NO_OUTPUTS).color(view.look.dim));
        }
        for device in free {
            if ui.button(device).clicked() {
                made = Some(device.clone());
                ui.close();
            }
        }
    });
    let Some(device) = made else {
        return;
    };
    let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
    let id = MidiPatchId(uuid::Uuid::new_v4());
    let patch = MidiPatch {
        id,
        name: crate::strings::settings::distinct(&device, &names),
        device: Some(device),
    };
    let mut commands = vec![Command::AddMidiPatch {
        index: patches.len(),
        patch,
    }];
    commands.extend(chosen.iter().filter_map(|cue| {
        cues::change(cue, |kind| {
            if let CueKind::Midi { patch, .. } = kind {
                *patch = Some(id);
            }
        })
    }));
    if let Some(command) = cues::all(commands) {
        view.edit(command);
    }
}

/// A whole number in `range` typed into a field of the message.
fn number(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    range: (u32, u32),
    why: &'static str,
    value: fn(&MidiCue) -> u32,
    write: fn(&mut MidiCue, u32),
) {
    typed(
        ui,
        view,
        chosen,
        name,
        move |cue| message(cue).map_or(String::new(), |m| value(m).to_string()),
        move |_, cue, text| {
            let n: u32 = text.trim().parse().map_err(|_| why)?;
            if n < range.0 || n > range.1 {
                return Err(why);
            }
            Ok(cues::change(cue, |kind| {
                if let CueKind::Midi { message, .. } = kind {
                    write(message, n);
                }
            }))
        },
        |text| short(text).desired_width(56.0),
    );
}

fn voice(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let Some(command) = read(chosen, |m| m.command) else {
        ui.label(strings::MIXED);
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(strings::MIDI_COMMAND);
        let items = [
            MidiCommand::NoteOn,
            MidiCommand::NoteOff,
            MidiCommand::ProgramChange,
            MidiCommand::ControlChange,
            MidiCommand::KeyPressure,
            MidiCommand::ChannelPressure,
            MidiCommand::PitchBend,
        ]
        .map(|c| (c, strings::midi_command(c).to_owned()));
        if let Some(to) = pick(ui, strings::MIDI_COMMAND, 150.0, Some(&command), &items) {
            edit(view, chosen, |m| m.command = to);
        }
        ui.label(strings::MIDI_CHANNEL);
        number(
            ui,
            view,
            chosen,
            strings::MIDI_CHANNEL,
            (1, 16),
            strings::MIDI_REFUSED_CHANNEL,
            |m| u32::from(m.channel),
            |m, n| m.channel = n as u8,
        );
        if command == MidiCommand::PitchBend {
            ui.label(strings::midi_byte_1(command));
            number(
                ui,
                view,
                chosen,
                strings::MIDI_BEND,
                (0, u32::from(PITCH_BEND_MAX)),
                strings::MIDI_REFUSED_BEND,
                |m| u32::from(m.bend),
                |m, n| m.bend = n as u16,
            );
        } else {
            ui.label(strings::midi_byte_1(command));
            number(
                ui,
                view,
                chosen,
                strings::MIDI_BYTE_1,
                (0, 127),
                strings::MIDI_REFUSED_DATA,
                |m| u32::from(m.byte1),
                |m, n| m.byte1 = n as u8,
            );
            if let Some(name) = strings::midi_byte_2(command) {
                ui.label(name);
                number(
                    ui,
                    view,
                    chosen,
                    strings::MIDI_BYTE_2,
                    (0, 127),
                    strings::MIDI_REFUSED_DATA,
                    |m| u32::from(m.byte2),
                    |m, n| m.byte2 = n as u8,
                );
            }
        }
    });
    if command.fades() {
        fade(ui, view, chosen, command);
    }
}

fn fade(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, command: MidiCommand) {
    ui.add_space(4.0);
    let doc = view.doc;
    let store = &doc.store;
    ui.horizontal_wrapped(|ui| {
        let now = read(chosen, |m| m.fade);
        let mut on = now.unwrap_or(false);
        let tick = egui::Checkbox::new(&mut on, strings::MIDI_FADE).indeterminate(now.is_none());
        if ui.add(tick).changed() {
            edit(view, chosen, |m| m.fade = on || now.is_none());
        }
        let fading = chosen.iter().all(|c| message(c).is_some_and(|m| m.fade));
        ui.add_enabled_ui(fading, |ui| {
            typed(
                ui,
                view,
                chosen,
                strings::MIDI_FADE_TIME,
                |cue| Field::Duration.text(store, cue),
                |store, cue, text| Field::Duration.command(store, cue, text),
                short,
            );
            ui.label(strings::MIDI_FADE_TO);
            let (top, why): (u32, &'static str) = if command == MidiCommand::PitchBend {
                (u32::from(PITCH_BEND_MAX), strings::MIDI_REFUSED_BEND)
            } else {
                (127, strings::MIDI_REFUSED_DATA)
            };
            number(
                ui,
                view,
                chosen,
                strings::MIDI_FADE_TO,
                (0, top),
                why,
                |m| u32::from(m.fade_to),
                |m, n| m.fade_to = n as u16,
            );
        });
    });
}

fn msc(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(strings::MIDI_FORMAT);
        let now = read(chosen, |m| m.msc_format);
        let mut formats: Vec<u8> = FORMATS.to_vec();
        if let Some(n) = now.filter(|n| !FORMATS.contains(n)) {
            formats.push(n);
        }
        let items: Vec<_> = formats
            .into_iter()
            .map(|f| (f, strings::midi_msc_format(f)))
            .collect();
        if let Some(to) = pick(ui, strings::MIDI_FORMAT, 140.0, now.as_ref(), &items) {
            edit(view, chosen, |m| m.msc_format = to);
        }
        ui.label(strings::MIDI_COMMAND);
        let items = MscCommand::ALL.map(|c| (c, strings::midi_msc_command(c).to_owned()));
        let now = read(chosen, |m| m.msc_command);
        if let Some(to) = pick(ui, strings::MIDI_COMMAND, 120.0, now.as_ref(), &items) {
            edit(view, chosen, |m| m.msc_command = to);
        }
        ui.label(strings::MIDI_DEVICE);
        number(
            ui,
            view,
            chosen,
            strings::MIDI_DEVICE,
            (0, 127),
            strings::MIDI_REFUSED_DEVICE,
            |m| u32::from(m.msc_device_id),
            |m, n| m.msc_device_id = n as u8,
        );
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (name, read, write) in [
            (
                strings::MIDI_Q_NUMBER,
                (|m: &MidiCue| m.q_number.clone()) as fn(&MidiCue) -> String,
                (|m: &mut MidiCue, t: &str| m.q_number = t.to_owned()) as fn(&mut MidiCue, &str),
            ),
            (
                strings::MIDI_Q_LIST,
                |m| m.q_list.clone(),
                |m, t| m.q_list = t.to_owned(),
            ),
            (
                strings::MIDI_Q_PATH,
                |m| m.q_path.clone(),
                |m, t| m.q_path = t.to_owned(),
            ),
        ] {
            ui.label(name);
            typed(
                ui,
                view,
                chosen,
                name,
                move |cue| message(cue).map(read).unwrap_or_default(),
                move |_, cue, text| {
                    if msc_field_problem(text).is_some() {
                        return Err(if text.chars().count() > MAX_MSC_FIELD {
                            strings::MIDI_MSC_FIELD_LONG
                        } else {
                            strings::MIDI_MSC_FIELD_CHARACTERS
                        });
                    }
                    Ok(cues::change(cue, |kind| {
                        if let CueKind::Midi { message, .. } = kind {
                            write(message, text);
                        }
                    }))
                },
                |text| short(text).desired_width(110.0),
            );
        }
    });
}

fn sysex(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.label(strings::MIDI_SYSEX);
    let size = egui::vec2(
        ui.available_width() - 4.0,
        (ui.available_height() - 60.0).clamp(48.0, 160.0),
    );
    typed(
        ui,
        view,
        chosen,
        strings::MIDI_SYSEX,
        |cue| message(cue).map(|m| m.sysex.clone()).unwrap_or_default(),
        |_, cue, text| {
            Ok(cues::change(cue, |kind| {
                if let CueKind::Midi { message, .. } = kind {
                    message.sysex = text.to_owned();
                }
            }))
        },
        |text| {
            TextEdit::multiline(text)
                .font(egui::TextStyle::Monospace)
                .hint_text(strings::MIDI_SYSEX_HINT)
                .desired_width(size.x)
                .min_size(size)
                .desired_rows(2)
        },
    );
    ui.label(
        RichText::new(strings::MIDI_SYSEX_NOTE)
            .size(12.0)
            .color(view.look.dim),
    );
}
