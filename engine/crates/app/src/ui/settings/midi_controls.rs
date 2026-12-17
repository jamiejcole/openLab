// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI Controls: the channel the workspace listens on, MIDI Show Control with its device ID, and
//! for each workspace action the voice message that runs it, typed or taken from the next message
//! an input device sends (Capture).

use eframe::egui::{Button, ComboBox, Grid, RichText, Ui, WidgetInfo};
use openlab_core::{
    ByteMatch, Command, MidiCommand, MidiControl, MidiControls, OscControlAction, WorkspaceSetting,
};

use super::{note, number, text};
use crate::strings::settings as words;
use crate::ui::midi::{self, Wait};
use crate::ui::window::View;

/// The commands a control row can have.
const COMMANDS: [MidiCommand; 4] = [
    MidiCommand::NoteOn,
    MidiCommand::NoteOff,
    MidiCommand::ProgramChange,
    MidiCommand::ControlChange,
];

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    note(ui, view, words::MIDI_CONTROLS_INTRO);
    let controls = view.doc.store.workspace().settings.midi_controls.clone();
    channel(ui, view, &controls);
    msc(ui, view, &controls);
    let mut musical = controls.musical;
    if ui.checkbox(&mut musical, words::MIDI_MUSICAL).changed() {
        midi::put(view, &controls, |c| c.musical = musical);
    }
    let show_mode = view.doc.show_mode();
    Grid::new("midi controls")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            ui.label("");
            for title in [words::COL_MESSAGE, words::COL_BYTE_1, words::COL_BYTE_2] {
                ui.label(RichText::new(title).strong());
            }
            ui.end_row();
            for action in OscControlAction::ALL {
                row(ui, view, &controls, action, show_mode);
                ui.end_row();
            }
        });
    super::heading(ui, words::MIDI_LOG);
    let settings = &view.doc.store.workspace().settings;
    let (mut input, mut output) = (settings.log_midi_in, settings.log_midi_out);
    if ui.checkbox(&mut input, words::LOG_MIDI_IN).changed() {
        let setting = WorkspaceSetting::LogMidiIn { value: input };
        super::set(view, Command::SetWorkspaceSetting { setting });
    }
    if ui.checkbox(&mut output, words::LOG_MIDI_OUT).changed() {
        let setting = WorkspaceSetting::LogMidiOut { value: output };
        super::set(view, Command::SetWorkspaceSetting { setting });
    }
}

fn channel(ui: &mut Ui, view: &mut View<'_>, controls: &MidiControls) {
    ui.horizontal(|ui| {
        ui.label(words::MIDI_CHANNEL);
        let shown = match controls.channel {
            None => words::MIDI_ANY_CHANNEL.to_owned(),
            Some(n) => words::midi_channel(n),
        };
        let mut picked = None;
        let response = ComboBox::from_id_salt("midi workspace channel")
            .selected_text(&shown)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(controls.channel.is_none(), words::MIDI_ANY_CHANNEL)
                    .clicked()
                {
                    picked = Some(None);
                }
                for n in 1..=16u8 {
                    let on = controls.channel == Some(n);
                    if ui.selectable_label(on, words::midi_channel(n)).clicked() {
                        picked = Some(Some(n));
                    }
                }
            })
            .response;
        response.widget_info(|| {
            let mut info =
                WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, words::MIDI_CHANNEL);
            info.current_text_value = Some(shown.clone());
            info
        });
        if let Some(channel) = picked.filter(|c| *c != controls.channel) {
            midi::put(view, controls, |c| c.channel = channel);
        }
    });
    note(ui, view, words::MIDI_CHANNEL_NOTE);
}

fn msc(ui: &mut Ui, view: &mut View<'_>, controls: &MidiControls) {
    ui.horizontal(|ui| {
        let mut on = controls.msc;
        if ui.checkbox(&mut on, words::MIDI_MSC).changed() {
            midi::put(view, controls, |c| c.msc = on);
        }
        ui.label(words::MIDI_MSC_DEVICE);
        let shown = f64::from(controls.msc_device_id);
        if let Some(value) = number(ui, view, words::MIDI_MSC_DEVICE, shown, 0.0..=126.0, 50.0) {
            if value.fract() == 0.0 {
                midi::put(view, controls, |c| c.msc_device_id = value as u8);
            } else {
                view.win.settings.say(words::MIDI_BAD_DEVICE.to_owned());
            }
        }
    });
    note(ui, view, words::MIDI_MSC_NOTE);
}

fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    controls: &MidiControls,
    action: OscControlAction,
    show_mode: bool,
) {
    ui.label(action.words());
    let set = controls.get(action).copied();
    let waiting = midi::waiting_for(view, &Wait::Control(action));
    command(ui, view, controls, action, set);
    for which in [1, 2] {
        let uses = set.is_some_and(|r| which == 1 || r.command.data_len() == 2);
        let name = format!(
            "{} {}",
            action.words(),
            if which == 1 {
                words::COL_BYTE_1
            } else {
                words::COL_BYTE_2
            }
        );
        if waiting {
            ui.label(words::MIDI_WAITING);
        } else if uses && let Some(r) = set {
            let shown = if which == 1 { r.byte1 } else { r.byte2 }.to_string();
            if let Some(typed) = text(ui, &mut view.win.settings, &name, &shown, 64.0) {
                match midi::byte_match(&typed) {
                    Some(found) => midi::put(view, controls, |c| {
                        if let Some(row) = c.controls.iter_mut().find(|x| x.action == action) {
                            if which == 1 {
                                row.byte1 = found;
                            } else {
                                row.byte2 = found;
                            }
                        }
                    }),
                    None => view.win.settings.say(words::MIDI_BYTE_REFUSED.to_owned()),
                }
            }
        } else {
            ui.label("");
        }
    }
    let capture = Button::selectable(waiting, words::CAPTURE);
    if ui.add_enabled(!show_mode, capture).clicked() {
        if waiting {
            midi::end(view);
        } else {
            midi::begin(view, Wait::Control(action));
        }
    }
}

fn command(
    ui: &mut Ui,
    view: &mut View<'_>,
    controls: &MidiControls,
    action: OscControlAction,
    set: Option<MidiControl>,
) {
    let shown = set.map_or(words::MIDI_NONE, |r| {
        crate::strings::midi_command(r.command)
    });
    let mut picked: Option<Option<MidiCommand>> = None;
    let response = ComboBox::from_id_salt(("midi control", action.words()))
        .selected_text(shown)
        .width(130.0)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(set.is_none(), words::MIDI_NONE)
                .clicked()
            {
                picked = Some(None);
            }
            for command in COMMANDS {
                let on = set.is_some_and(|r| r.command == command);
                if ui
                    .selectable_label(on, crate::strings::midi_command(command))
                    .clicked()
                {
                    picked = Some(Some(command));
                }
            }
        })
        .response;
    let name = format!("{} {}", action.words(), words::COL_MESSAGE);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, &name);
        info.current_text_value = Some(shown.to_owned());
        info
    });
    let Some(picked) = picked else {
        return;
    };
    midi::put(view, controls, |c| match picked {
        None => c.controls.retain(|r| r.action != action),
        Some(command) => match c.controls.iter_mut().find(|r| r.action == action) {
            Some(row) => row.command = command,
            None => c.controls.push(MidiControl {
                action,
                command,
                byte1: ByteMatch::Is(0),
                byte2: ByteMatch::Any,
            }),
        },
    });
}
