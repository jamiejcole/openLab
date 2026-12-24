// SPDX-License-Identifier: GPL-3.0-or-later

//! A MIDI cue's settings: the patch it sends through, what it sends (a voice message with an
//! optional fade of its value, a MIDI Show Control message, or SysEx bytes as hex text), and Send
//! Now. A number out of range is said and the field keeps the cue's value; SysEx text is taken as
//! typed, and the engine says in the cue's problem why it cannot be sent.

use eframe::egui::{self, RichText, Role, Sense, TextEdit, Ui, WidgetInfo};
use openlab_core::protocol::TransportAction;
use openlab_core::{
    Command, Cue, CueKind, MAX_MSC_FIELD, MidiCommand, MidiCue, MidiMessageType, MidiPatch,
    MidiPatchId, MscCommand, PITCH_BEND_MAX, msc_field_problem,
};

use super::{
    Chosen, Entry, caption, change, entry, label_sized, notes_keys, pick, popup_width, typed_in,
};
use crate::cues::{self, Field};
use crate::ui::controls::{self as ctl, Size};
use crate::ui::midi as shared;
use crate::ui::settings::Page;
use crate::ui::theme::{self, Look};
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

/// The tab starts this much lower than the others.
const TOP: f32 = 4.0;
/// Between the column's lines; the patch line keeps its problem close under it.
const SPACING: f32 = 10.0;
const UNDER_TOP: f32 = 4.0;
/// Between controls on a line.
const GAP: f32 = 8.0;
/// Between a voice message's numbers.
const FIELD_GAP: f32 = 10.0;
/// A number's name under its box.
const FIELD_NAME: f32 = 9.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    shared::ask_devices(view);
    ui.spacing_mut().item_spacing.y = SPACING;
    ui.spacing_mut().interact_size.y = Size::Small.height();
    ui.add_space(TOP);
    let top = patch(ui, view, chosen);
    ui.add_space(UNDER_TOP - SPACING);
    if !chosen.many()
        && let Some(why) = cue_list::state_detail(&view.doc.store, chosen.first().id)
    {
        let red = view.look.red;
        ctl::label(ui, &why, ctl::font(Size::Small), red, None);
    }
    let kind = read(chosen, |m| m.message_type);
    match kind {
        Some(MidiMessageType::Voice) => voice(ui, view, chosen),
        Some(MidiMessageType::Msc) => msc(ui, view, chosen, top),
        Some(MidiMessageType::Sysex) => sysex(ui, view, chosen),
        None => {
            caption(ui, strings::MIXED);
        }
    }
}

/// A line of controls, their tops level.
fn line<R>(ui: &mut Ui, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        add(ui)
    })
    .inner
}

/// The top line; gives its width.
fn patch(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) -> f32 {
    line(ui, GAP, |ui| {
        caption(ui, strings::MIDI_PATCH);
        patch_popup(ui, view, chosen);
        caption(ui, strings::MIDI_MESSAGE);
        let types = [
            MidiMessageType::Voice,
            MidiMessageType::Msc,
            MidiMessageType::Sysex,
        ]
        .map(|t| (t, strings::midi_message_type(t).to_owned()));
        let now = read(chosen, |m| m.message_type);
        let width = popup_width(ui, types.iter().map(|t| t.1.as_str()), Size::Small);
        if let Some(to) = pick(ui, strings::MIDI_MESSAGE, width, now.as_ref(), &types) {
            edit(view, chosen, |m| m.message_type = to);
        }
        let send = ctl::Button::new(strings::MIDI_SEND).size(Size::Small);
        if send.show(ui).clicked() {
            // What was being typed went when the button took the focus.
            let actions = chosen
                .iter()
                .map(|c| TransportAction::Preview {
                    cue: c.id,
                    audition: view.doc.store.always_audition(),
                })
                .collect();
            view.out.push(Do::Transport(actions));
        }
        ui.min_rect().width()
    })
}

/// The patch pop-up: no patch, the workspace's patches, then opening the MIDI patches in the
/// settings and a new patch for an output no patch sends to yet.
fn patch_popup(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let none: Option<MidiPatchId> = None;
    let patches = view.doc.store.workspace().midi_patches.clone();
    let items: Vec<_> = [(none, strings::MIDI_NO_PATCH.to_owned())]
        .into_iter()
        .chain(patches.iter().map(|p| (Some(p.id), p.name.clone())))
        .collect();
    let now = chosen.same(|c| match &c.kind {
        CueKind::Midi { patch, .. } => *patch,
        _ => None,
    });
    let text = match &now {
        None => strings::MIXED,
        Some(now) => items
            .iter()
            .find(|(item, _)| item == now)
            .map_or(strings::PATCH_GONE, |(_, text)| text.as_str()),
    };
    let names = items.iter().map(|i| i.1.as_str());
    let width = popup_width(ui, names, Size::Small).max(PATCH_WIDTH);
    let outputs = view
        .doc
        .store
        .midi_devices
        .as_ref()
        .map(|d| d.outputs.clone())
        .unwrap_or_default();
    let free: Vec<String> = outputs
        .into_iter()
        .filter(|o| !patches.iter().any(|p| p.device.as_ref() == Some(o)))
        .collect();
    let dim = view.look.dim;
    let (response, chose) = ctl::popup(ui, text, Some(width), Size::Small, false, |ui| {
        let mut chose = Chose::Nothing;
        for (item, text) in &items {
            let on = now.as_ref() == Some(item);
            if ctl::menu_choice(ui, on, text).clicked() && !on {
                chose = Chose::Patch(*item);
            }
        }
        ui.separator();
        if ui.button(strings::MIDI_EDIT_PATCHES).clicked() {
            chose = Chose::Settings;
        }
        ctl::submenu(ui, strings::MIDI_NEW_PATCH, |ui| {
            if free.is_empty() {
                ui.label(RichText::new(strings::MIDI_NO_OUTPUTS).color(dim));
            }
            for device in &free {
                if ui.button(device).clicked() {
                    chose = Chose::New(device.clone());
                    ui.close();
                }
            }
        });
        chose
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, strings::MIDI_PATCH);
        info.current_text_value = Some(text.to_owned());
        info
    });
    match chose.unwrap_or(Chose::Nothing) {
        Chose::Nothing => {}
        Chose::Patch(to) => change(view, chosen, None, |kind| {
            if let CueKind::Midi { patch, .. } = kind {
                *patch = to;
            }
        }),
        Chose::Settings => {
            if !view.refuses_settings() {
                view.win.settings_open = true;
                view.win.settings_page = Page::MidiOutputs;
            }
        }
        Chose::New(device) => new_patch(view, chosen, &patches, device),
    }
}

/// Each of an MSC cue number's three fields.
const MSC_FIELD: f32 = 90.0;

/// The patch pop-up's least width.
const PATCH_WIDTH: f32 = 180.0;

enum Chose {
    Nothing,
    Patch(Option<MidiPatchId>),
    Settings,
    New(String),
}

/// A patch on an output no patch sends to yet, named after it and chosen for the cues, as one
/// undo step.
fn new_patch(view: &mut View<'_>, chosen: Chosen<'_>, patches: &[MidiPatch], device: String) {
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

/// A whole number in `range` typed into a field of the message, `width` wide.
fn number(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    (name, range, why): (&str, (u32, u32), &'static str),
    width: f32,
    value: fn(&MidiCue) -> u32,
    write: fn(&mut MidiCue, u32),
) {
    entry(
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
        Entry::new(width).small().centred(),
    );
}

/// A voice message's number with its name small under it.
fn named(ui: &mut Ui, name: &str, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.set_width(width);
        add(ui);
        let look = Look::from(ui);
        let font = egui::FontId::proportional(FIELD_NAME);
        let galley = ui
            .painter()
            .layout_no_wrap(name.to_owned(), font, look.label_dim);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, galley.size().y), Sense::hover());
        let at = egui::pos2(rect.center().x - galley.size().x / 2.0, rect.top());
        ui.painter().galley(at.round(), galley, look.label_dim);
    });
}

fn voice(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let Some(command) = read(chosen, |m| m.command) else {
        caption(ui, strings::MIXED);
        return;
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.allocate_ui_with_layout(
            egui::vec2(0.0, Size::Small.field_height()),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                caption(ui, strings::MIDI_COMMAND);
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
                let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small);
                if let Some(to) = pick(ui, strings::MIDI_COMMAND, width, Some(&command), &items) {
                    edit(view, chosen, |m| m.command = to);
                }
            },
        );
        ui.spacing_mut().item_spacing.x = FIELD_GAP;
        named(ui, strings::MIDI_CHANNEL, 44.0, |ui| {
            number(
                ui,
                view,
                chosen,
                (
                    strings::MIDI_CHANNEL,
                    (1, 16),
                    strings::MIDI_REFUSED_CHANNEL,
                ),
                44.0,
                |m| u32::from(m.channel),
                |m, n| m.channel = n as u8,
            );
        });
        if command == MidiCommand::PitchBend {
            named(ui, strings::midi_byte_1(command), 64.0, |ui| {
                number(
                    ui,
                    view,
                    chosen,
                    (
                        strings::MIDI_BEND,
                        (0, u32::from(PITCH_BEND_MAX)),
                        strings::MIDI_REFUSED_BEND,
                    ),
                    64.0,
                    |m| u32::from(m.bend),
                    |m, n| m.bend = n as u16,
                );
            });
        } else {
            named(ui, strings::midi_byte_1(command), 48.0, |ui| {
                number(
                    ui,
                    view,
                    chosen,
                    (strings::MIDI_BYTE_1, (0, 127), strings::MIDI_REFUSED_DATA),
                    48.0,
                    |m| u32::from(m.byte1),
                    |m, n| m.byte1 = n as u8,
                );
            });
            if let Some(name) = strings::midi_byte_2(command) {
                named(ui, name, 48.0, |ui| {
                    number(
                        ui,
                        view,
                        chosen,
                        (strings::MIDI_BYTE_2, (0, 127), strings::MIDI_REFUSED_DATA),
                        48.0,
                        |m| u32::from(m.byte2),
                        |m, n| m.byte2 = n as u8,
                    );
                });
            }
        }
    });
    if command.fades() {
        ui.add_space(12.0 - SPACING);
        fade(ui, view, chosen, command);
    }
}

fn fade(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, command: MidiCommand) {
    let doc = view.doc;
    let store = &doc.store;
    line(ui, GAP, |ui| {
        let now = read(chosen, |m| m.fade);
        let mark = match now {
            None => ctl::Tick::Mixed,
            Some(true) => ctl::Tick::On,
            Some(false) => ctl::Tick::Off,
        };
        if ctl::check(ui, mark, strings::MIDI_FADE, Size::Small).clicked() {
            let on = now != Some(true);
            edit(view, chosen, |m| m.fade = on);
        }
        let fading = chosen.iter().all(|c| message(c).is_some_and(|m| m.fade));
        ui.add_enabled_ui(fading, |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            entry(
                ui,
                view,
                chosen,
                strings::MIDI_FADE_TIME,
                |cue| Field::Duration.text(store, cue),
                |store, cue, text| Field::Duration.command(store, cue, text),
                Entry::new(80.0).small().centred(),
            );
            caption(ui, strings::MIDI_FADE_TO);
            let (top, why): (u32, &'static str) = if command == MidiCommand::PitchBend {
                (u32::from(PITCH_BEND_MAX), strings::MIDI_REFUSED_BEND)
            } else {
                (127, strings::MIDI_REFUSED_DATA)
            };
            number(
                ui,
                view,
                chosen,
                (strings::MIDI_FADE_TO, (0, top), why),
                64.0,
                |m| u32::from(m.fade_to),
                |m, n| m.fade_to = n as u16,
            );
        });
    });
}

/// An MSC message's lines: their words at the right of one column. As the Mac's grid, they are as
/// wide together as the line over them (`top`), and the words' column takes what is left over.
fn msc(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, top: f32) {
    let word = |ui: &Ui, t| ctl::text_width(ui, t, Size::Small).ceil();
    let cue = 3.0 * MSC_FIELD
        + word(ui, strings::MIDI_Q_LIST)
        + word(ui, strings::MIDI_Q_PATH)
        + 4.0 * GAP;
    let labels = [
        strings::MIDI_FORMAT,
        strings::MIDI_COMMAND,
        strings::MIDI_DEVICE,
        strings::MIDI_Q_NUMBER,
    ]
    .iter()
    .map(|t| word(ui, t))
    .fold(top - GAP - cue, f32::max);
    let height = Size::Small.field_height();
    ui.spacing_mut().item_spacing.y = GAP;
    line(ui, GAP, |ui| {
        label_sized(ui, labels, strings::MIDI_FORMAT, height);
        let now = read(chosen, |m| m.msc_format);
        let mut formats: Vec<u8> = FORMATS.to_vec();
        if let Some(n) = now.filter(|n| !FORMATS.contains(n)) {
            formats.push(n);
        }
        let items: Vec<_> = formats
            .into_iter()
            .map(|f| (f, strings::midi_msc_format(f)))
            .collect();
        let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small);
        if let Some(to) = pick(ui, strings::MIDI_FORMAT, width, now.as_ref(), &items) {
            edit(view, chosen, |m| m.msc_format = to);
        }
    });
    line(ui, GAP, |ui| {
        label_sized(ui, labels, strings::MIDI_COMMAND, height);
        let items = MscCommand::ALL.map(|c| (c, strings::midi_msc_command(c).to_owned()));
        let now = read(chosen, |m| m.msc_command);
        let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small);
        if let Some(to) = pick(ui, strings::MIDI_COMMAND, width, now.as_ref(), &items) {
            edit(view, chosen, |m| m.msc_command = to);
        }
    });
    line(ui, GAP, |ui| {
        label_sized(ui, labels, strings::MIDI_DEVICE, height);
        number(
            ui,
            view,
            chosen,
            (strings::MIDI_DEVICE, (0, 127), strings::MIDI_REFUSED_DEVICE),
            44.0,
            |m| u32::from(m.msc_device_id),
            |m, n| m.msc_device_id = n as u8,
        );
    });
    line(ui, GAP, |ui| {
        label_sized(ui, labels, strings::MIDI_Q_NUMBER, height);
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
            if name != strings::MIDI_Q_NUMBER {
                caption(ui, name);
            }
            entry(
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
                Entry::new(MSC_FIELD).small(),
            );
        }
    });
}

/// The SysEx bytes as hex text, with a note under them on how they are written.
fn sysex(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.spacing_mut().item_spacing.y = 6.0;
    // As wide as the note under it, and no narrower than the least.
    let note = ctl::text_width(ui, strings::MIDI_SYSEX_NOTE, Size::Small).ceil();
    let width = note.max(SYSEX_WIDTH).min(ui.available_width());
    let size = egui::vec2(width, SYSEX_HEIGHT);
    typed_in(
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
        |ui, text, id, mixed| {
            let hint = if mixed {
                strings::MIXED
            } else {
                strings::MIDI_SYSEX_HINT
            };
            let edit = TextEdit::multiline(text)
                .id(id)
                .font(theme::fixed(Size::Small.font()))
                .hint_text(hint)
                .margin(SYSEX_MARGIN)
                .desired_width(size.x - SYSEX_MARGIN.sum().x)
                .min_size(size)
                .desired_rows(2);
            // Return ends the typing, as on the Mac; Shift-Return is a new line.
            notes_keys(ui, id, edit, |ui, edit| ui.add(edit))
        },
    );
    let look = Look::from(ui);
    ui.add(
        egui::Label::new(
            RichText::new(strings::MIDI_SYSEX_NOTE)
                .size(Size::Small.font())
                .color(look.label_dim),
        )
        .wrap(),
    );
}

/// The SysEx box: at least this wide, and this tall.
const SYSEX_WIDTH: f32 = 360.0;
const SYSEX_HEIGHT: f32 = 64.0;
const SYSEX_MARGIN: egui::Margin = egui::Margin::symmetric(6, 5);
