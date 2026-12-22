// SPDX-License-Identifier: GPL-3.0-or-later

//! OSC Access: whether OSC reaches the workspace, its ports, what a peer may do with and without
//! a passcode, and what the log records of it.

use std::sync::mpsc::TryRecvError;

use crate::ui::theme::semibold;
use eframe::egui::{Color32, FontId, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_core::{
    Command, MAX_OSC_PASSCODES, OscAccess, OscRights, OscRightsTarget, WorkspaceSetting,
};

use super::{Form, State, set, tick_of};
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons;
use crate::ui::window::View;

/// The page's measures: its stack's gap and the larger one after New Passcode, a port row's
/// gap and field, the wrap of the notes, the table's columns and their gap, its width, inset
/// and row gap, and the header's inset.
const STACK_GAP: f32 = 6.0;
const AFTER_ADD: f32 = 12.0;
const PORT_GAP: f32 = 8.0;
const PORT_FIELD: f32 = 70.0;
const STATUS_WIDTH: f32 = 420.0;
const NOTE_WIDTH: f32 = 300.0;
const FIRST_COLUMN: f32 = 130.0;
const RIGHT_COLUMN: f32 = 64.0;
const COLUMN_GAP: f32 = 8.0;
const TABLE_WIDTH: f32 = 460.0;
const TABLE_INSET: f32 = 8.0;
const ROW_GAP: f32 = 8.0;
const HEADER_INSET: f32 = 9.0;
const CODE_FIELD: f32 = 100.0;
const CHECK_ROW: f32 = 17.0;
const HEADER_FONT: f32 = 12.0;
const TABLE_LEAST: f32 = 200.0;
const DELETE: f32 = 20.0;

/// The left of table column `at`, from the table's left.
fn column(at: usize) -> f32 {
    if at == 0 {
        HEADER_INSET
    } else {
        HEADER_INSET + FIRST_COLUMN + COLUMN_GAP + (at - 1) as f32 * (RIGHT_COLUMN + COLUMN_GAP)
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let settings = view.doc.store.workspace().settings.clone();
    let page = ui.max_rect();
    let width = ui.available_width();
    let mut form = Form::new(ui);

    let mut on = settings.osc_enabled;
    let mut cell = form.cell(
        ui,
        0.0,
        super::check_width(ui, words::OSC_ENABLED),
        Size::Regular.line(),
    );
    if controls::checkbox(&mut cell, &mut on, words::OSC_ENABLED).changed() {
        setting(view, WorkspaceSetting::OscEnabled { value: on });
    }
    form.y += Size::Regular.line() + STACK_GAP;

    let state = view.win.settings.osc_state.clone();
    let running = state.as_ref().is_none_or(|s| s.running);
    let small = controls::font(Size::Small);

    // The listening port and how it is.
    if let Some(value) = port_row(ui, view, &mut form, words::OSC_PORT, settings.osc_port) {
        setting(view, WorkspaceSetting::OscPort { value });
        view.win.settings.refresh();
    }
    let (line, colour) = match &state {
        None => (String::new(), look.label_dim),
        Some(s) if !s.running => (words::OSC_NOT_RUNNING.to_owned(), look.label_dim),
        Some(s) => {
            let line = words::osc_state(s.port, s.open, s.error.as_deref(), settings.osc_enabled);
            let colour = match (s.open, s.error.is_some(), settings.osc_enabled) {
                (true, false, false) => look.orange,
                (true, false, true) => look.green,
                _ => look.red,
            };
            (line, colour)
        }
    };
    status(ui, &mut form, &line, colour, small.clone());

    // The plain-text port and how it is.
    let shown = state
        .as_ref()
        .and_then(|s| s.text.as_ref())
        .map_or(settings.osc_text_port, |t| t.port);
    if let Some(value) = port_row(ui, view, &mut form, words::OSC_TEXT_PORT, shown) {
        setting(view, WorkspaceSetting::OscTextPort { value });
        view.win.settings.refresh();
    }
    let text = state.as_ref().and_then(|s| s.text.clone());
    let (line, colour) = match (&text, running) {
        (None, false) => (words::OSC_NOT_RUNNING.to_owned(), look.label_dim),
        (None, true) => (String::new(), look.label_dim),
        (Some(t), _) if t.open => {
            let line = words::osc_text_state(t.port, true, None);
            let colour = if settings.osc_enabled {
                look.green
            } else {
                look.orange
            };
            (line, colour)
        }
        (Some(t), _) => (
            words::osc_text_state(t.port, false, t.error.as_deref()),
            look.red,
        ),
    };
    status(ui, &mut form, &line, colour, small.clone());

    // The computer's addresses: a console is pointed at one of them.
    let line = addresses(ui, &mut view.win.settings);
    status(ui, &mut form, &line, look.label_dim, small.clone());

    // New Passcode and the note beside it.
    let access = settings.osc_access.clone();
    let add = Button::new(words::NEW_PASSCODE);
    let add_size = add.fitting(ui);
    let top = form.y;
    let mut cell = form.cell(ui, 0.0, add_size.x, add_size.y);
    if add.show(&mut cell).clicked() {
        add_passcode(view, &access);
    }
    let note_x = add_size.x + AFTER_ADD;
    let note_w = NOTE_WIDTH.min(width - note_x).max(0.0);
    let note_h = super::text_height(ui, words::PASSCODE_NOTE, note_w, small.clone());
    form.y = top + (add_size.y - note_h) / 2.0;
    form.words(
        ui,
        note_x,
        note_w,
        words::PASSCODE_NOTE,
        small,
        look.label_dim,
    );
    form.y = top + add_size.y.max(note_h) + AFTER_ADD;

    // The headers over the table.
    let header = (HEADER_FONT * 1.19).ceil();
    for (at, text) in [
        words::PASSCODE,
        words::RIGHT_VIEW,
        words::RIGHT_EDIT,
        words::RIGHT_CONTROL,
        words::COL_DELETE,
    ]
    .into_iter()
    .enumerate()
    {
        let w = if at == 0 { FIRST_COLUMN } else { RIGHT_COLUMN };
        let mut cell = form.cell(ui, column(at), w, header);
        if at == 0 {
            controls::label(&mut cell, text, semibold(HEADER_FONT), look.label, None);
        } else {
            cell.vertical_centered(|ui| {
                controls::label(ui, text, semibold(HEADER_FONT), look.label, None)
            });
        }
    }
    form.y += header + STACK_GAP;

    // The table, down to the bottom of the page.
    let top = page.top() + form.y;
    let bottom = (ui.clip_rect().bottom() - AFTER_ADD).max(top + TABLE_LEAST);
    let table = Rect::from_min_max(
        pos2(page.left(), top),
        pos2(page.left() + TABLE_WIDTH.min(width), bottom),
    );
    super::list_border(ui, table);
    passcodes(ui, view, table, &access);
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
}

/// Starts reading this computer's addresses, afresh each time the page is shown.
pub(super) fn read_addresses(state: &mut State) {
    let (send, receive) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("own addresses".into())
        .spawn(move || {
            // The page may be gone by the time they are known: nobody to tell is fine.
            let _ = send.send(crate::addresses::ipv4());
        });
    state.addresses_reading = started.is_ok().then_some(receive);
}

/// The line that tells the computer's addresses, empty until they are read.
fn addresses(ui: &Ui, state: &mut State) -> String {
    if let Some(reading) = &state.addresses_reading {
        match reading.try_recv() {
            Ok(found) => {
                state.addresses = Some(found);
                state.addresses_reading = None;
            }
            Err(TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => state.addresses_reading = None,
        }
    }
    let found = state.addresses.as_deref();
    found.map_or_else(String::new, words::addresses)
}

/// A port's label and field on one row: the port typed, once it is one.
fn port_row(
    ui: &mut Ui,
    view: &mut View<'_>,
    form: &mut Form,
    name: &str,
    now: u16,
) -> Option<u16> {
    let look = view.look;
    let field_h = Size::Regular.field_height();
    let top = form.y;
    form.y += (field_h - Size::Regular.line()) / 2.0;
    super::label_at(form, ui, 0.0, name, look.label);
    form.y = top;
    let x = super::label_width(ui, name) + PORT_GAP;
    let mut cell = form.cell(ui, x, PORT_FIELD, field_h);
    let typed = super::field(
        &mut cell,
        &mut view.win.settings,
        name,
        &now.to_string(),
        PORT_FIELD,
        eframe::egui::Align::Max,
    );
    form.y += field_h + STACK_GAP;
    let typed = typed?;
    match typed.trim().parse::<u16>() {
        Ok(value) if value >= 1 => Some(value),
        _ => {
            view.win.settings.problem = Some(words::out_of_range(1.0, 65535.0));
            None
        }
    }
}

/// A port's state under its row, in the small font: a line even when there is nothing to say,
/// as AppKit's empty label keeps its height.
fn status(ui: &mut Ui, form: &mut Form, line: &str, colour: Color32, font: FontId) {
    let h = if line.is_empty() {
        (font.size * 1.19).ceil()
    } else {
        form.words(ui, 0.0, STATUS_WIDTH, line, font, colour)
    };
    form.y += h + STACK_GAP;
}

/// A new passcode: four digits no row has, with every right.
fn add_passcode(view: &mut View<'_>, access: &OscAccess) {
    if access.passcodes.len() >= MAX_OSC_PASSCODES {
        view.win.settings.problem = Some(words::PASSCODES_FULL.to_owned());
        return;
    }
    // At most 16 of the 9000 codes are taken, so a free one turns up at once.
    let passcode = loop {
        let code = (1000 + uuid::Uuid::new_v4().as_u128() % 9000).to_string();
        if access.entry(&code).is_none() {
            break code;
        }
    };
    view.win.settings.osc_added = Some(passcode.clone());
    set(
        view,
        Command::AddOscPasscode {
            index: access.passcodes.len(),
            passcode,
            rights: OscRights::ALL,
        },
    );
}

/// Whether `text` is a passcode the table takes: four digits.
fn is_passcode(text: &str) -> bool {
    text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit())
}

/// The table: the row without a passcode, then each passcode's field, rights and Delete.
fn passcodes(ui: &mut Ui, view: &mut View<'_>, table: Rect, access: &OscAccess) {
    let look = view.look;
    let mut inner = super::part(ui, table.shrink(1.0), table.shrink(1.0));
    let mut remove = None;
    let mut renamed = None;
    ScrollArea::vertical()
        .id_salt("osc passcodes")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(TABLE_INSET - 1.0);
            let left = table.left();
            let mut y = room.top();
            let clip = ui.clip_rect();
            let cell_at = |at: usize, y: f32, w: f32, h: f32| {
                Rect::from_min_size(pos2(left + column(at), y), vec2(w, h))
            };
            let mut cell = super::part(ui, cell_at(0, y, FIRST_COLUMN, CHECK_ROW), clip);
            let font = controls::font(Size::Regular);
            cell.add_space((CHECK_ROW - Size::Regular.line()) / 2.0);
            controls::label(&mut cell, words::NO_PASSCODE, font, look.label, None);
            let none = OscRightsTarget::NoPasscode;
            rights(ui, view, none, access.no_passcode, "none", |at| {
                cell_at(at, y, RIGHT_COLUMN, CHECK_ROW)
            });
            y += CHECK_ROW + ROW_GAP;
            let field_h = Size::Regular.field_height();
            for (at, row) in access.passcodes.iter().enumerate() {
                let added = &mut view.win.settings.osc_added;
                if added.take_if(|code| *code == row.passcode).is_some() {
                    ui.scroll_to_rect(cell_at(0, y, CODE_FIELD, field_h), None);
                }
                let mut cell = super::part(ui, cell_at(0, y, CODE_FIELD, field_h), clip);
                let name = words::row_field(words::PASSCODE, at);
                let state = &mut view.win.settings;
                if let Some(typed) = super::text(&mut cell, state, &name, &row.passcode, CODE_FIELD)
                {
                    renamed = Some((at, row.passcode.clone(), row.rights, typed));
                }
                let target = OscRightsTarget::Passcode {
                    passcode: row.passcode.clone(),
                };
                rights(ui, view, target, row.rights, &row.passcode, |at| {
                    cell_at(at, y, RIGHT_COLUMN, field_h)
                });
                let x = Rect::from_center_size(
                    cell_at(4, y, RIGHT_COLUMN, field_h).center(),
                    vec2(DELETE, DELETE),
                );
                let mut cell = super::part(ui, x, clip);
                let said = words::delete_passcode(&row.passcode);
                if icons::remove(&mut cell, vec2(DELETE, DELETE), &said).clicked() {
                    remove = Some(row.passcode.clone());
                }
                y += field_h + ROW_GAP;
            }
            let used = Rect::from_min_max(room.min, pos2(room.right(), y - ROW_GAP));
            ui.allocate_rect(used, Sense::hover());
        });
    if let Some(passcode) = remove {
        set(view, Command::RemoveOscPasscode { passcode });
    }
    if let Some((index, old, rights, typed)) = renamed {
        let new = typed.trim().to_owned();
        if new == old {
            return;
        }
        if !is_passcode(&new) {
            view.win.settings.problem = Some(words::PASSCODE_INVALID.to_owned());
        } else if access.entry(&new).is_some() {
            view.win.settings.problem = Some(words::PASSCODE_TAKEN.to_owned());
        } else {
            // The engine has no rename: the old code goes and the new one takes its place, in
            // one undo step.
            let commands = vec![
                Command::RemoveOscPasscode { passcode: old },
                Command::AddOscPasscode {
                    index,
                    passcode: new,
                    rights,
                },
            ];
            set(view, Command::Transaction { commands });
        }
    }
}

fn setting(view: &mut View<'_>, setting: WorkspaceSetting) {
    set(view, Command::SetWorkspaceSetting { setting });
}

/// The three boxes of a row, each centred in its column (`place` gives a column's cell). Edit
/// and Control need View: they are off and dimmed without it, and unticking View unticks them.
fn rights(
    ui: &mut Ui,
    view: &mut View<'_>,
    target: OscRightsTarget,
    now: OscRights,
    row: &str,
    place: impl Fn(usize) -> Rect,
) {
    let mut new = now;
    let names = [words::RIGHT_VIEW, words::RIGHT_EDIT, words::RIGHT_CONTROL];
    let clip = ui.clip_rect();
    for (i, name) in names.into_iter().enumerate() {
        let on = match i {
            0 => now.view,
            1 => now.edit,
            _ => now.control,
        };
        let column = place(i + 1);
        let side = 16.0;
        let at = Rect::from_center_size(column.center(), vec2(side, side));
        let mut cell = super::part(ui, at, clip);
        let response = cell
            .add_enabled_ui(i == 0 || now.view, |ui| {
                controls::check(ui, tick_of(on), "", Size::Regular)
            })
            .inner;
        let said = format!("{name} {row}");
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &said));
        if response.clicked() {
            let on = !on;
            match i {
                0 => {
                    new.view = on;
                    if !on {
                        new.edit = false;
                        new.control = false;
                    }
                }
                1 => {
                    new.edit = on;
                    new.view |= on;
                }
                _ => {
                    new.control = on;
                    new.view |= on;
                }
            }
        }
    }
    if new != now {
        set(
            view,
            Command::SetOscRights {
                target,
                rights: new,
            },
        );
    }
}
