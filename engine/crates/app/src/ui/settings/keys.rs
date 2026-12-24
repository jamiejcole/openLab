// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace's key map, laid out as the macOS app's: the workspace actions in one column and
//! the cue-editing actions in the other, each a row of the key, Capture, Clear and the action's
//! name; Esc's two fixed actions under the first column. A key is set by pressing it after
//! Capture. Esc is panic and cannot be taken. The engine refuses a key another action or a cue
//! already has; the refusal is said under the action's name and the old key stays.

use crate::ui::icons::{self, Icon};
use crate::ui::theme::{Look, semibold};
use eframe::egui::{Align2, Response, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_core::{Command, Hotkey, TransportKey, WorkspaceSetting};

use super::Form;
use crate::store::Store;
use crate::strings::{self, settings as words};
use crate::ui::controls::{self, Bezel, Button, Size};
use crate::ui::window::{Do, Then, View};

/// The key's box, the room between a row's parts and between rows, and between the columns.
const KEY_BOX: f32 = 82.0;
const SPACING: f32 = 4.0;
const ROW_GAP: f32 = 2.0;
const COLUMN_GAP: f32 = 12.0;
/// What the workspace actions' column has over the other: they have the longer names.
const LONG_NAME_EXTRA: f32 = 50.0;
/// The cross that takes a key away.
const CROSS: f32 = 16.0;
/// Between an action's name and why its last key was refused.
const REASON_GAP: f32 = 1.0;

/// The slots of the key map, as the show file names them, with what each does.
pub fn key_of(name: &str) -> Option<TransportKey> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// The two columns' widths. Never negative: on a window's first frame there is no room yet,
/// and egui refuses a cell of negative size.
fn columns(width: f32) -> [f32; 2] {
    let editing = ((width - COLUMN_GAP - LONG_NAME_EXTRA) / 2.0)
        .floor()
        .max(0.0);
    let workspace = (width - COLUMN_GAP - editing).max(0.0);
    [workspace, editing]
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let hotkeys = view.doc.store.workspace().settings.hotkeys.clone();
    let slots = hotkeys.slots();
    let is_editing = |name: &str| {
        name.starts_with("edit_") || name.starts_with("cycle_") || name == "toggle_flag"
    };
    let (editing, others): (Vec<_>, Vec<_>) =
        slots.into_iter().partition(|(name, _)| is_editing(name));
    // Each audition action under the one it is like, as the Mac's.
    let (auditions, mut workspace): (Vec<_>, Vec<_>) = (others.into_iter())
        .partition(|(name, _)| matches!(*name, "audition_go" | "audition_preview"));
    for slot in auditions {
        let like = if slot.0 == "audition_go" {
            "go"
        } else {
            "preview_selected"
        };
        let at = workspace.iter().position(|(name, _)| *name == like);
        workspace.insert(at.map_or(workspace.len(), |i| i + 1), slot);
    }
    let width = ui.available_width();
    let widths = columns(width);
    // What is left of the first column beside a key box, for Esc's two rows.
    let room = (widths[0] - KEY_BOX - SPACING).max(0.0);
    let mut bottom = 0.0_f32;
    for (i, (title, part)) in [
        (words::KEYS_WORKSPACE, workspace),
        (words::KEYS_EDITING, editing),
    ]
    .into_iter()
    .enumerate()
    {
        let [first, second] = widths;
        let (x, column) = if i == 0 {
            (0.0, first)
        } else {
            (first + COLUMN_GAP, second)
        };
        let mut form = Form::new(ui);
        let line = Size::Regular.line();
        let mut cell = form.cell(ui, x, column, line);
        controls::label(
            &mut cell,
            title,
            semibold(13.0),
            view.look.label,
            Some(column),
        );
        form.y += line + ROW_GAP;
        for (name, hotkey) in part {
            let Some(key) = key_of(name) else { continue };
            let height = row(ui, view, &mut form, x, column, key, name, hotkey.as_ref());
            form.y += height + ROW_GAP;
        }
        if i == 0 {
            for (key, action) in [
                (words::ESC, words::PANIC_ALL),
                (words::ESC_TWICE, words::STOP_ALL),
            ] {
                let colour = view.look.label_dim;
                let mut cell = form.cell(ui, x, KEY_BOX, line);
                let (rect, _) = cell.allocate_exact_size(vec2(KEY_BOX, line), Sense::hover());
                cell.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    key,
                    controls::font(Size::Regular),
                    colour,
                );
                let mut cell = form.cell(ui, x + KEY_BOX + SPACING, room, line);
                controls::label(
                    &mut cell,
                    action,
                    controls::font(Size::Regular),
                    colour,
                    Some(room),
                );
                form.y += line + ROW_GAP;
            }
        }
        bottom = bottom.max(form.y);
    }
    let mut form = Form::new(ui);
    form.y = bottom;
    form.right = width;
    form.end(ui);
}

/// One action's row: the key, Capture, Clear and the action's name, which wraps in what is
/// left. Gives the row's height.
#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    form: &mut Form,
    x: f32,
    column: f32,
    key: TransportKey,
    name: &str,
    hotkey: Option<&Hotkey>,
) -> f32 {
    let look = view.look;
    let field_h = Size::Regular.field_height();
    let waiting = view.win.settings.capture == Some(key);
    let title = words::transport_key(name);

    // The key, in a box as a field's; a click on it waits for a key, as Capture does.
    let mut cell = form.cell(ui, x, KEY_BOX, field_h);
    let (rect, response) = cell.allocate_exact_size(vec2(KEY_BOX, field_h), Sense::click());
    let (shown, colour) = match (waiting, hotkey) {
        (true, _) => (words::PRESS_A_KEY.to_owned(), look.faint),
        (false, Some(h)) => (strings::hotkey(h), look.label),
        (false, None) => (words::NO_KEY.to_owned(), look.faint),
    };
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, true, title);
        info.current_text_value = Some(shown.clone());
        info
    });
    // What the box says is read out as its own label, as the macOS field's text is.
    let words_id = response.id.with("shown");
    let said = cell.interact(rect, words_id, Sense::hover());
    said.widget_info(|| WidgetInfo::labeled(Role::Label, true, &shown));
    controls::field_bezel(cell.painter(), rect, Size::Regular, waiting, &look);
    let galley = controls::truncated(&cell, &shown, Size::Regular, KEY_BOX - 12.0, colour);
    cell.painter().galley(
        pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        colour,
    );
    let mut toggle = response.clicked();

    // Capture (pressed in while it waits) and Clear, small, centred on the key's box.
    let mut bx = x + KEY_BOX + SPACING;
    let small = Size::Small.height();
    let by = (field_h - small) / 2.0;
    let capture = Button::new(if waiting {
        words::WAITING
    } else {
        words::CAPTURE
    })
    .size(Size::Small)
    .bezel(Bezel::RoundRect)
    .on(waiting);
    let capture_w = Button::new(words::CAPTURE)
        .size(Size::Small)
        .bezel(Bezel::RoundRect)
        .fitting(ui)
        .x
        .max(capture.fitting(ui).x);
    form.y += by;
    let mut cell = form.cell(ui, bx, capture_w, small);
    let pressed = capture.width(capture_w).show(&mut cell);
    let pressed = pressed.on_hover_text(words::capture_for(name));
    toggle |= pressed.clicked();
    if waiting && !toggle && pressed.clicked_elsewhere() && !response.clicked() {
        view.win.settings.end_capture();
    }
    bx += capture_w + SPACING;
    form.y += (small - CROSS) / 2.0;
    let mut cell = form.cell(ui, bx, CROSS, CROSS);
    let cleared = cell
        .add_enabled_ui(hotkey.is_some(), |ui| cross(ui, &look))
        .inner
        .on_hover_text(words::clear_for(name))
        .clicked();
    form.y -= by + (small - CROSS) / 2.0;
    bx += CROSS + SPACING;
    if toggle {
        view.win.settings.end_capture();
        view.win.settings.capture = (!waiting).then_some(key);
    }
    if cleared {
        let setting = WorkspaceSetting::Hotkey { key, value: None };
        let command = Command::SetWorkspaceSetting { setting };
        view.out
            .push(Do::SettingsThen(command, None, answered(key)));
    }

    // The name, on the key's baseline, wrapped in the room left.
    let room = (x + column - bx).max(20.0);
    let galley = ui.painter().layout(
        title.to_owned(),
        controls::font(Size::Regular),
        look.label,
        room + 1.0,
    );
    let text_top = (field_h - Size::Regular.line()) / 2.0;
    let height = text_top + galley.size().y;
    let mut cell = form.cell(ui, bx, room, height);
    let at = cell.max_rect().min + vec2(0.0, text_top);
    let (_, label) = cell.allocate_exact_size(vec2(room, height), Sense::hover());
    label.widget_info(|| WidgetInfo::labeled(Role::Label, true, title));
    cell.painter().galley(at, galley, look.label);
    let refusal = view.win.settings.key_refusal.as_ref();
    let Some((_, why)) = refusal.filter(|(of, _)| *of == key) else {
        return height.max(field_h);
    };
    let galley = ui.painter().layout(
        why.clone(),
        controls::font(Size::Small),
        look.red,
        room + 4.0,
    );
    let size = vec2(room, galley.size().y);
    form.y += height + REASON_GAP;
    let mut cell = form.cell(ui, bx, size.x, size.y);
    form.y -= height + REASON_GAP;
    let (rect, said) = cell.allocate_exact_size(size, Sense::hover());
    said.widget_info(|| WidgetInfo::labeled(Role::Label, true, why));
    cell.painter().galley(rect.min, galley, look.red);
    (height + REASON_GAP + size.y).max(field_h)
}

/// The clear button, a small cross as the Mac's.
fn cross(ui: &mut Ui, look: &Look) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(CROSS, CROSS), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, words::CLEAR));
    let colour = if enabled {
        look.label
    } else {
        look.label.gamma_multiply(0.3)
    };
    icons::draw(ui.painter(), rect, Icon::Close, colour);
    response
}

/// What is done with the engine's answer to an edit of an action's key: a refusal is said under
/// the action's name, and an edit taken ends the last one said, whichever action's it was.
pub fn answered(key: TransportKey) -> Then {
    Box::new(move |app, doc, answer| {
        if let Some(window) = app.window_mut(doc) {
            window.settings.key_refusal = answer.err().map(|why| (key, strings::failure(&why)));
        }
    })
}

/// The edit a key pressed while waiting makes, or why it cannot be.
pub fn record(
    store: &Store,
    key: TransportKey,
    pressed: Option<Hotkey>,
) -> Result<Command, String> {
    let pressed = pressed.ok_or(words::KEY_UNUSABLE)?;
    if openlab_core::is_reserved_key(&pressed) {
        return Err(words::KEY_RESERVED.to_owned());
    }
    let workspace = store.workspace();
    let mut slots = workspace.settings.hotkeys.slots().into_iter();
    if let Some((name, _)) =
        slots.find(|(name, bound)| bound.as_ref() == Some(&pressed) && key_of(name) != Some(key))
    {
        return Err(words::key_of_action(name));
    }
    let mut cues = workspace.cues();
    if let Some(cue) = cues.find(|cue| cue.triggers.active_hotkey() == Some(&pressed)) {
        return Err(words::key_of_cue(&crate::ui::warnings::cue_title(
            store, cue,
        )));
    }
    let mut lists = workspace.cue_lists.iter();
    if let Some(list) = lists.find(|l| l.settings.triggers.active_hotkey() == Some(&pressed)) {
        return Err(words::key_of_list(&list.name, list.is_cart()));
    }
    let setting = WorkspaceSetting::Hotkey {
        key,
        value: Some(pressed),
    };
    Ok(Command::SetWorkspaceSetting { setting })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_with_no_room_yet_asks_for_no_negative_size() {
        for width in [0.0, 1.0, COLUMN_GAP, 100.0, 900.0] {
            let [workspace, editing] = columns(width);
            assert!(
                workspace >= 0.0 && editing >= 0.0,
                "{width}: {workspace} {editing}"
            );
        }
        assert_eq!(columns(0.0), [0.0, 0.0]);
    }
}
