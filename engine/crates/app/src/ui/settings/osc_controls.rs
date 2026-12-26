// SPDX-License-Identifier: GPL-3.0-or-later

//! OSC Controls, laid out as the macOS app's: three lines that say what the page is for and that
//! OSC must be allowed on the OSC Access page (with a button there), then a grid of an OSC address
//! of the operator's own for each workspace action, typed or taken from the next message that
//! arrives (Capture), with a note beside each group of actions. An emptied field clears the
//! address. The engine checks the address and refuses one another action has; the refusal is said
//! and the old address stays.

use eframe::egui::{Align, FontId, Ui};
use openlab_core::{Command, OscControlAction, WorkspaceSetting, osc_address_problem};

use super::{Form, NetworkInput, Page, label_width};
use crate::strings::{self, settings as words};
use crate::ui::controls::{self, Bezel, Button, Size};
use crate::ui::theme::semibold;
use crate::ui::window::{Do, View};

/// The page's spacing: between its parts, after the last line over the grid, and in the grid.
const STACK_GAP: f32 = 12.0;
const GRID_GAP_AFTER: f32 = 18.0;
const COLUMN_GAP: f32 = 6.0;
const ROW_GAP: f32 = 4.0;
/// The least width of an address, and the notes' width.
const FIELD_LEAST: f32 = 160.0;
const NOTE_WIDTH: f32 = 120.0;
/// The room between the line about OSC Access and its button.
const BUTTON_GAP: f32 = 16.0;
/// The intro lines' size and the notes'.
const INTRO_FONT: f32 = 12.0;
const NOTE_FONT: f32 = 10.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    take_captured(view);
    let width = ui.available_width();
    let look = view.look;
    let intro = FontId::proportional(INTRO_FONT);
    let mut form = Form::new(ui);

    let h = form.words(
        ui,
        0.0,
        width,
        words::OSC_CONTROLS_INTRO,
        intro.clone(),
        look.label,
    );
    form.y += h + STACK_GAP;

    // The line about OSC Access, and the button to that page on its first line.
    let go = Button::new(words::TO_OSC_ACCESS)
        .size(Size::Small)
        .bezel(Bezel::RoundRect);
    let go_size = go.fitting(ui);
    let room = (width - go_size.x - BUTTON_GAP).max(0.0);
    let h = form.words(
        ui,
        0.0,
        room,
        &words::osc_access_line(),
        intro.clone(),
        look.label,
    );
    // On the words' first baseline, as AppKit's stack row puts it.
    let baseline = (controls::Size::Regular.line() - go_size.y) / 2.0 - 1.0;
    form.y += baseline;
    let mut cell = form.cell(ui, width - go_size.x, go_size.x, go_size.y);
    if go.show(&mut cell).clicked() {
        view.win.settings_page = Page::Osc;
    }
    form.y -= baseline;
    form.y += h + STACK_GAP;

    let input = NetworkInput::of(&view.doc.store);
    let off = if input.hears_nothing() {
        Some(words::CAPTURE_HEARS_NOTHING)
    } else {
        input.sentence()
    };
    if let Some(off) = off {
        let h = form.words(ui, 0.0, width, off, semibold(INTRO_FONT), look.red);
        form.y += h + STACK_GAP;
    }

    let h = form.words(
        ui,
        0.0,
        width,
        words::OSC_CONTROLS_OPTIONAL,
        intro,
        look.label,
    );
    form.y += h + GRID_GAP_AFTER;

    grid(ui, view, &mut form, width);
    form.right = width;
    form.end(ui);
}

/// The actions' rows: the name, right-aligned; the address, as wide as the rest leaves; Capture;
/// a thin line and the note of the group in the last columns.
fn grid(ui: &mut Ui, view: &mut View<'_>, form: &mut Form, width: f32) {
    let look = view.look;
    let controls_now = view.doc.store.workspace().settings.osc_controls.clone();
    let show_mode = view.doc.show_mode();
    // Nothing would ever end a wait with all input off.
    let deaf = NetworkInput::of(&view.doc.store).hears_nothing();
    if (show_mode || deaf) && view.win.settings.osc_capture.take().is_some() {
        view.out.push(Do::OscCapture(false));
    }
    let names = listed()
        .map(|a| label_width(ui, a.words()))
        .fold(0.0_f32, f32::max);
    let capture_w = [words::CAPTURE, words::WAITING]
        .iter()
        .map(|t| capture_button(t, false).fitting(ui).x)
        .fold(0.0_f32, f32::max);
    let field_w =
        (width - names - capture_w - 1.0 - NOTE_WIDTH - 4.0 * COLUMN_GAP).max(FIELD_LEAST);
    let field_x = names + COLUMN_GAP;
    let capture_x = field_x + field_w + COLUMN_GAP;
    let line_x = capture_x + capture_w + COLUMN_GAP;
    let note_x = line_x + 1.0 + COLUMN_GAP;
    let field_h = Size::Regular.field_height();
    let small = Size::Small.height();
    let text_top = (field_h - Size::Regular.line()) / 2.0;

    for action in listed() {
        let top = form.y;
        if let Some(note) = group_note(action) {
            // The group's thin line runs down its rows; the note is at the top of the first.
            let rows = group_len(action) as f32;
            let tall = rows * field_h + (rows - 1.0) * ROW_GAP;
            let cell = form.cell(ui, line_x, 1.0, tall);
            let rect = cell.max_rect();
            cell.painter().rect_filled(rect, 0, look.line);
            form.y += text_top;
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

        let title = action.words();
        let name_w = label_width(ui, title);
        form.y += text_top;
        super::label_at(form, ui, names - name_w, title, look.label);
        form.y = top;

        let shown = controls_now.get(action).unwrap_or_default();
        let mut cell = form.cell(ui, field_x, field_w, field_h);
        let typed = cell
            .add_enabled_ui(!show_mode, |ui| {
                super::field(
                    ui,
                    &mut view.win.settings,
                    title,
                    shown,
                    field_w,
                    Align::Min,
                )
            })
            .inner;
        if let Some(typed) = typed {
            let address = typed.trim();
            if address.is_empty() {
                put(view, action, None);
            } else if let Some(problem) = osc_address_problem(address) {
                view.win.settings.problem = Some(words::osc_address(address, problem));
            } else {
                put(view, action, Some(address.to_owned()));
            }
        }

        let waiting = view.win.settings.osc_capture == Some(action);
        let shown_title = if waiting {
            words::WAITING
        } else {
            words::CAPTURE
        };
        form.y += (field_h - small) / 2.0;
        let mut cell = form.cell(ui, capture_x, capture_w, small);
        let pressed = cell
            .add_enabled_ui(!show_mode && !deaf && !view.doc.is_remote(), |ui| {
                capture_button(shown_title, waiting)
                    .width(capture_w)
                    .show(ui)
                    .on_hover_text(words::osc_capture_for(title))
            })
            .inner;
        if pressed.clicked() {
            view.win.settings.osc_capture = (!waiting).then_some(action);
            view.out.push(Do::OscCapture(!waiting));
        }
        form.y = top + field_h + ROW_GAP;
    }
    form.y -= ROW_GAP;
}

fn capture_button(title: &str, on: bool) -> Button<'_> {
    Button::new(title)
        .size(Size::Small)
        .bezel(Bezel::RoundRect)
        .on(on)
}

/// The actions with a row here and on the MIDI page, in core's order.
pub(super) fn listed() -> impl Iterator<Item = OscControlAction> {
    OscControlAction::ALL.into_iter()
}

/// The note at the top of a group: the selected cue's actions, then the workspace's.
fn group_note(action: OscControlAction) -> Option<&'static str> {
    match action {
        OscControlAction::Go => Some(words::OSC_CONTROLS_SELECTED),
        OscControlAction::PanicAll => Some(words::OSC_CONTROLS_ALL),
        _ => None,
    }
}

/// How many rows the group that starts at `action` has.
fn group_len(action: OscControlAction) -> usize {
    let wide = |a: &OscControlAction| {
        matches!(
            a,
            OscControlAction::PanicAll
                | OscControlAction::PauseAll
                | OscControlAction::ResumeAll
                | OscControlAction::ResetAll
        )
    };
    let all = listed();
    if wide(&action) {
        all.filter(wide).count()
    } else {
        all.filter(|a| !wide(a)).count()
    }
}

fn put(view: &mut View<'_>, action: OscControlAction, address: Option<String>) {
    let typed = address.clone().unwrap_or_default();
    let setting = WorkspaceSetting::OscControl { action, address };
    view.out.push(Do::SettingsThen(
        Command::SetWorkspaceSetting { setting },
        None,
        Box::new(move |app, key, answer| {
            if let (Err(why), Some(window)) = (answer, app.window_mut(key)) {
                let why = strings::failure(&why);
                window
                    .settings
                    .say(words::osc_address_refused(&typed, &why));
            }
        }),
    ));
}

/// The address the engine caught for the action waiting for one.
fn take_captured(view: &mut View<'_>) {
    let Some(action) = view.win.settings.osc_capture else {
        return;
    };
    if let Some(address) = view.doc.store.osc_captured.clone() {
        view.win.settings.osc_capture = None;
        view.out.push(Do::OscCapture(false));
        put(view, action, Some(address));
    }
}
