// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace's key map: the key of each workspace action and cue-editing action, set by
//! pressing it. Esc is panic and cannot be taken. The engine refuses a key another action or a
//! cue already has; the refusal is said in the footer and the old key stays.

use eframe::egui::{Button, Grid, Ui};
use openlab_core::{Command, Hotkey, TransportKey, WorkspaceSetting};

use super::{heading, note};
use crate::strings::{self, settings as words};
use crate::ui::window::{Do, View};

/// The slots of the key map, as the show file names them, with what each does.
pub fn key_of(name: &str) -> Option<TransportKey> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let hotkeys = view.doc.store.workspace().settings.hotkeys.clone();
    let slots = hotkeys.slots();
    let (workspace, editing) = slots.split_at(7);
    for (title, part) in [
        (words::KEYS_WORKSPACE, workspace),
        (words::KEYS_EDITING, editing),
    ] {
        heading(ui, title);
        Grid::new(title)
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for (name, hotkey) in part {
                    let Some(key) = key_of(name) else { continue };
                    row(ui, view, key, name, hotkey.as_ref());
                    ui.end_row();
                }
            });
    }
    heading(ui, words::KEYS_FIXED);
    Grid::new("fixed keys").num_columns(2).show(ui, |ui| {
        ui.label(words::PANIC_ALL);
        ui.label("Esc");
        ui.end_row();
        ui.label(words::STOP_ALL);
        ui.label(words::ESC_TWICE);
        ui.end_row();
    });
    note(ui, view, words::KEYS_NOTE);
}

fn row(ui: &mut Ui, view: &mut View<'_>, key: TransportKey, name: &str, hotkey: Option<&Hotkey>) {
    ui.label(words::transport_key(name));
    let waiting = view.win.settings.capture == Some(key);
    let shown = if waiting {
        words::PRESS_A_KEY.to_owned()
    } else {
        hotkey.map_or_else(|| words::NO_KEY.to_owned(), strings::hotkey)
    };
    ui.monospace(shown);
    let capture = Button::selectable(waiting, words::CAPTURE);
    let response = ui.add(capture).on_hover_text(words::capture_for(name));
    if response.clicked() {
        view.win.settings.capture = (!waiting).then_some(key);
    } else if waiting && response.clicked_elsewhere() {
        view.win.settings.capture = None;
    }
    if ui
        .add_enabled(hotkey.is_some(), Button::new(words::CLEAR))
        .on_hover_text(words::clear_for(name))
        .clicked()
    {
        let setting = WorkspaceSetting::Hotkey { key, value: None };
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    }
}

/// The edit a key pressed while waiting makes, or why it cannot be.
pub fn record(key: TransportKey, pressed: Option<Hotkey>) -> Result<Command, &'static str> {
    let pressed = pressed.ok_or(words::KEY_UNUSABLE)?;
    if openlab_core::is_reserved_key(&pressed) {
        return Err(words::KEY_RESERVED);
    }
    let setting = WorkspaceSetting::Hotkey {
        key,
        value: Some(pressed),
    };
    Ok(Command::SetWorkspaceSetting { setting })
}
