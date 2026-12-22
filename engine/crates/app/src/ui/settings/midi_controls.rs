// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI Controls, laid out as the macOS app's: a line on what MIDI can do, the channel the
//! workspace listens on, MIDI Show Control with its device ID, whether voice messages run the
//! actions, then a grid of the voice message that runs each workspace action, typed or taken from
//! the next message an input device sends (Capture), with a note beside each group of actions.

use crate::ui::theme::semibold;
use eframe::egui::{Align, FontId, Ui, WidgetInfo};
use openlab_core::{ByteMatch, MidiCommand, MidiControl, MidiControls, OscControlAction};

use super::{Form, check_width, field_sized, label_width, tick_of};
use crate::strings::settings as words;
use crate::ui::controls::{self, Bezel, Button, Size};
use crate::ui::midi::{self, Wait};
use crate::ui::window::View;

/// The commands a control row can have.
const COMMANDS: [MidiCommand; 4] = [
    MidiCommand::NoteOn,
    MidiCommand::NoteOff,
    MidiCommand::ProgramChange,
    MidiCommand::ControlChange,
];

/// The page's spacing: between its parts, after the last line over the grid, within a line of
/// parts, and in the grid.
const STACK_GAP: f32 = 12.0;
const GRID_GAP_AFTER: f32 = 16.0;
const PART_GAP: f32 = 8.0;
const COLUMN_GAP: f32 = 6.0;
const ROW_GAP: f32 = 4.0;
/// The widths of a row's message, its bytes, the device ID and the group notes.
const MESSAGE_WIDTH: f32 = 128.0;
const BYTE_WIDTH: f32 = 46.0;
const DEVICE_WIDTH: f32 = 44.0;
const NOTE_WIDTH: f32 = 96.0;
const NOTE_FONT: f32 = 10.0;
/// A row of the grid: the small field a point taller, as AppKit's sits on the row's baseline.
const ROW_HEIGHT: f32 = 22.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let controls = view.doc.store.workspace().settings.midi_controls.clone();
    let width = ui.available_width();
    let look = view.look;
    let small = controls::font(Size::Small);
    let mut form = Form::new(ui);
    let h = form.words(
        ui,
        0.0,
        width,
        words::MIDI_CONTROLS_INTRO,
        small.clone(),
        look.label_dim,
    );
    form.y += h + STACK_GAP;
    channel(ui, view, &mut form, &controls, width);
    form.y += STACK_GAP;
    msc(ui, view, &mut form, &controls, width);
    form.y += STACK_GAP;

    let line = Size::Regular.line();
    let mut cell = form.cell(ui, 0.0, check_width(ui, words::MIDI_MUSICAL), line);
    let tick = tick_of(controls.musical);
    if controls::check(&mut cell, tick, words::MIDI_MUSICAL, Size::Regular).clicked() {
        midi::put(view, &controls, |c| c.musical = !controls.musical);
    }
    form.y += line + GRID_GAP_AFTER;
    grid(ui, view, &mut form, &controls);
    form.right = width;
    form.end(ui);
}

/// "Listen on", the channel, and its note after it.
fn channel(ui: &mut Ui, view: &mut View<'_>, form: &mut Form, controls: &MidiControls, width: f32) {
    let look = view.look;
    let height = Size::Regular.height();
    let text_top = (height - Size::Regular.line()) / 2.0;
    let top = form.y;
    form.y += text_top;
    super::label_at(form, ui, 0.0, words::MIDI_CHANNEL, look.label);
    form.y = top;
    let mut x = label_width(ui, words::MIDI_CHANNEL) + PART_GAP;
    let shown = match controls.channel {
        None => words::MIDI_ANY_CHANNEL.to_owned(),
        Some(n) => words::midi_channel(n),
    };
    let (left, right) = (12.0, 36.0);
    let popup_w = [words::MIDI_ANY_CHANNEL.to_owned(), words::midi_channel(16)]
        .iter()
        .map(|t| controls::text_width(ui, t, Size::Regular).ceil())
        .fold(0.0_f32, f32::max)
        + left
        + right;
    let mut cell = form.cell(ui, x, popup_w, height);
    let mut picked = None;
    let (response, _) = controls::popup(
        &mut cell,
        &shown,
        Some(popup_w),
        Size::Regular,
        false,
        |ui| {
            if controls::menu_choice(ui, controls.channel.is_none(), words::MIDI_ANY_CHANNEL)
                .clicked()
            {
                picked = Some(None);
            }
            for n in 1..=16u8 {
                if controls::menu_choice(ui, controls.channel == Some(n), words::midi_channel(n))
                    .clicked()
                {
                    picked = Some(Some(n));
                }
            }
        },
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, words::MIDI_CHANNEL);
        info.current_text_value = Some(shown.clone());
        info
    });
    if let Some(channel) = picked.filter(|c| *c != controls.channel) {
        midi::put(view, controls, |c| c.channel = channel);
    }
    x += popup_w + PART_GAP;
    form.y += text_top + 1.0;
    let small = controls::font(Size::Small);
    form.words(
        ui,
        x,
        (width - x).max(40.0),
        words::MIDI_CHANNEL_NOTE,
        small,
        look.label_dim,
    );
    form.y = top + height;
}

/// MIDI Show Control: the box, "as device", the device ID and its note.
fn msc(ui: &mut Ui, view: &mut View<'_>, form: &mut Form, controls: &MidiControls, width: f32) {
    let look = view.look;
    let height = Size::Regular.field_height();
    let text_top = (height - Size::Regular.line()) / 2.0;
    let top = form.y;
    form.y += text_top;
    let check_w = check_width(ui, words::MIDI_MSC);
    let mut cell = form.cell(ui, 0.0, check_w, Size::Regular.line());
    if controls::check(
        &mut cell,
        tick_of(controls.msc),
        words::MIDI_MSC,
        Size::Regular,
    )
    .clicked()
    {
        midi::put(view, controls, |c| c.msc = !controls.msc);
    }
    let mut x = check_w + PART_GAP;
    super::label_at(form, ui, x, words::MIDI_MSC_DEVICE, look.label);
    x += label_width(ui, words::MIDI_MSC_DEVICE) + PART_GAP;
    form.y = top;
    let mut cell = form.cell(ui, x, DEVICE_WIDTH, height);
    let shown = controls.msc_device_id.to_string();
    let typed = field_sized(
        &mut cell,
        &mut view.win.settings,
        words::MIDI_MSC_DEVICE,
        &shown,
        DEVICE_WIDTH,
        Align::Center,
        Size::Regular,
    );
    if let Some(typed) = typed {
        match typed.trim().parse::<u8>() {
            Ok(id) if id <= 126 => midi::put(view, controls, |c| c.msc_device_id = id),
            _ => view.win.settings.say(words::MIDI_BAD_DEVICE.to_owned()),
        }
    }
    x += DEVICE_WIDTH + PART_GAP;
    form.y += text_top + 1.0;
    let note = form.words(
        ui,
        x,
        (width - x).max(40.0),
        words::MIDI_MSC_NOTE,
        controls::font(Size::Small),
        look.label_dim,
    );
    // The note's second line, in a narrow window, makes the row taller.
    form.y = top + height.max(text_top + 1.0 + note);
}

/// The actions' rows under their headers.
fn grid(ui: &mut Ui, view: &mut View<'_>, form: &mut Form, controls: &MidiControls) {
    let look = view.look;
    let names = OscControlAction::ALL
        .iter()
        .map(|a| label_width(ui, a.words()))
        .fold(0.0_f32, f32::max);
    let message_x = names + COLUMN_GAP;
    let byte1_x = message_x + MESSAGE_WIDTH + COLUMN_GAP;
    let byte2_x = byte1_x + BYTE_WIDTH + COLUMN_GAP;
    let capture_x = byte2_x + BYTE_WIDTH + COLUMN_GAP;
    let capture_w = [words::CAPTURE, words::WAITING]
        .iter()
        .map(|t| capture_button(t, false).fitting(ui).x)
        .fold(0.0_f32, f32::max);
    let line_x = capture_x + capture_w + COLUMN_GAP;
    let note_x = line_x + 1.0 + COLUMN_GAP;

    // The headers: small, semibold, secondary.
    let header = controls::label_line(&controls::font(Size::Small));
    for (x, w, text) in [
        (message_x, MESSAGE_WIDTH, words::COL_MESSAGE),
        (
            byte1_x,
            BYTE_WIDTH + COLUMN_GAP + BYTE_WIDTH,
            words::COL_BYTE_1,
        ),
        (byte2_x, BYTE_WIDTH, words::COL_BYTE_2),
    ] {
        let mut cell = form.cell(ui, x, w, header);
        controls::label(
            &mut cell,
            text,
            semibold(Size::Small.font()),
            look.label_dim,
            None,
        );
    }
    form.y += header + ROW_GAP;

    let row_h = ROW_HEIGHT;
    let rows_of = |wide: bool| {
        OscControlAction::ALL
            .iter()
            .filter(|a| is_wide(**a) == wide)
            .count() as f32
    };
    for action in OscControlAction::ALL {
        let top = form.y;
        if let Some(note) = group_note(action) {
            let rows = rows_of(is_wide(action));
            let tall = rows * row_h + (rows - 1.0) * ROW_GAP;
            let cell = form.cell(ui, line_x, 1.0, tall);
            cell.painter().rect_filled(cell.max_rect(), 0, look.line);
            form.y += 2.0;
            form.words(
                ui,
                note_x,
                NOTE_WIDTH,
                note,
                FontId::proportional(NOTE_FONT),
                look.label_dim,
            );
            form.y = top;
        }
        row(
            ui,
            view,
            form,
            controls,
            action,
            names,
            [message_x, byte1_x, byte2_x, capture_x],
            capture_w,
        );
        form.y = top + row_h + ROW_GAP;
    }
    form.y -= ROW_GAP;
}

#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    form: &mut Form,
    controls: &MidiControls,
    action: OscControlAction,
    names: f32,
    [message_x, byte1_x, byte2_x, capture_x]: [f32; 4],
    capture_w: f32,
) {
    let look = view.look;
    let top = form.y;
    let row_h = ROW_HEIGHT;
    let title = action.words();
    let name_w = label_width(ui, title);
    form.y = top + (row_h - Size::Regular.line()) / 2.0;
    super::label_at(form, ui, (names - name_w).max(0.0), title, look.label);

    let set = controls.get(action).copied();
    let waiting = midi::waiting_for(view, &Wait::Control(action));
    let popup_h = Size::Small.height();
    form.y = top + (row_h - popup_h) / 2.0;
    let mut cell = form.cell(ui, message_x, MESSAGE_WIDTH, popup_h);
    command(&mut cell, view, controls, action, set);

    form.y = top;
    for (which, x) in [(1, byte1_x), (2, byte2_x)] {
        let uses = set.is_some_and(|r| which == 1 || r.command.data_len() == 2);
        let column = if which == 1 {
            words::COL_BYTE_1
        } else {
            words::COL_BYTE_2
        };
        let name = format!("{title} {column}");
        let shown = match set {
            _ if waiting => words::MIDI_WAITING.to_owned(),
            Some(r) if uses => if which == 1 { r.byte1 } else { r.byte2 }.to_string(),
            _ => String::new(),
        };
        let field_h = Size::Small.field_height();
        form.y = top + (row_h - field_h) / 2.0;
        let mut cell = form.cell(ui, x, BYTE_WIDTH, field_h);
        form.y = top;
        let typed = cell
            .add_enabled_ui(uses && !waiting, |ui| {
                field_sized(
                    ui,
                    &mut view.win.settings,
                    &name,
                    &shown,
                    BYTE_WIDTH,
                    Align::Center,
                    Size::Small,
                )
            })
            .inner;
        if let Some(typed) = typed {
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
    }

    let small = Size::Small.height();
    form.y = top + (row_h - small) / 2.0;
    let mut cell = form.cell(ui, capture_x, capture_w, small);
    let shown = if waiting {
        words::WAITING
    } else {
        words::CAPTURE
    };
    let pressed = capture_button(shown, waiting)
        .width(capture_w)
        .show(&mut cell)
        .on_hover_text(words::osc_capture_for(title));
    if pressed.clicked() {
        if waiting {
            midi::end(view);
        } else {
            midi::begin(view, Wait::Control(action));
        }
    }
    form.y = top;
}

fn capture_button(title: &str, on: bool) -> Button<'_> {
    Button::new(title)
        .size(Size::Small)
        .bezel(Bezel::RoundRect)
        .on(on)
}

fn is_wide(action: OscControlAction) -> bool {
    matches!(
        action,
        OscControlAction::PanicAll
            | OscControlAction::PauseAll
            | OscControlAction::ResumeAll
            | OscControlAction::ResetAll
    )
}

/// The note at the top of a group: the selected cue's actions, then the workspace's.
fn group_note(action: OscControlAction) -> Option<&'static str> {
    match action {
        OscControlAction::Go => Some(words::OSC_CONTROLS_SELECTED),
        OscControlAction::PanicAll => Some(words::OSC_CONTROLS_ALL),
        _ => None,
    }
}

/// The row's message: none, or one of the voice commands.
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
    let (response, _) = controls::popup(ui, shown, Some(MESSAGE_WIDTH), Size::Small, false, |ui| {
        if controls::menu_choice(ui, shown == words::MIDI_NONE, words::MIDI_NONE).clicked() {
            picked = Some(None);
        }
        for command in COMMANDS {
            let words = crate::strings::midi_command(command);
            if controls::menu_choice(ui, shown == words, words).clicked() {
                picked = Some(Some(command));
            }
        }
    });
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
