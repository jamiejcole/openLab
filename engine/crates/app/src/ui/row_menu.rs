// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu of a cue's row or tile, as the macOS app's: its title, an Edit submenu that sets the
//! chosen cues, then what can be done with them and with the clicked cue's file. An item with
//! nothing to do is greyed.

use eframe::egui::Ui;
use openlab_core::protocol::TransportAction;
use openlab_core::{ContinueMode, Cue, CueColor, CueId, CueProperty};

use super::actions::Action;
use super::controls::{self, Tick, menu_item};
use super::inspector::basics::{cue_file, is_missing};
use super::transport;
use super::window::{Do, View};
use crate::{cues, strings};

/// The menu for `clicked`, one of the chosen cues.
pub(super) fn show(ui: &mut Ui, view: &mut View<'_>, clicked: CueId) {
    let store = &view.doc.store;
    let Some(cue) = store.cue(clicked) else {
        return ui.close();
    };
    let list = view.win.list;
    let cart = store.list(list).is_some_and(|l| l.is_cart());
    let editable = !view.doc.edit_locked();
    let noted = !view.doc.notes_locked();
    let runs = view.doc.control_refusal().is_none();
    let remote = view.doc.is_remote();
    let ids = view.win.selected(view.doc);
    let chosen = !ids.is_empty();
    let previews = !transport::messages(store, list, &ids, Action::PreviewSelected).is_empty();
    // Panic also silences effects that ring on after their cue.
    let playing =
        store.active().next().is_some() || !store.previewing.is_empty() || store.any_tail();
    let missing = is_missing(store, clicked);
    let file = cue_file(view.doc, clicked).filter(|_| !missing);
    let copied = view.copied.is_some();
    let is_playhead = store.playhead(list) == Some(clicked);
    let title = cues::title(store, cue);

    controls::menu_rows(ui);
    ui.add_enabled(false, menu_item(title));
    controls::submenu(ui, strings::ROW_EDIT, |ui| {
        ui.add_enabled_ui(noted, |ui| edit(ui, view, &ids, cart, editable));
    });
    controls::menu_separator(ui);
    let item = |ui: &mut Ui, title: &str, on: bool| {
        let clicked = ui.add_enabled(on, menu_item(title)).clicked();
        if clicked {
            ui.close();
        }
        clicked
    };
    for (title, action, on) in [
        (
            strings::ROW_PREVIEW,
            Action::PreviewSelected,
            previews && runs,
        ),
        (strings::ROW_LOAD, Action::LoadSelected, chosen && runs),
        // The chosen cues' own panic: they fade, the rest plays on.
        (strings::ROW_PANIC, Action::PanicSelected, playing && runs),
    ] {
        if item(ui, title, on) {
            view.act(action);
        }
    }
    controls::menu_separator(ui);
    // A cart has no playhead.
    if !cart && item(ui, strings::ROW_MOVE_PLAYHEAD, !is_playhead && runs) {
        let cue = Some(clicked);
        view.out
            .push(Do::Transport(vec![TransportAction::SetPlayhead {
                list,
                cue,
            }]));
        view.win.go_to = Some(list);
    }
    if item(ui, strings::ROW_REVEAL_FILE, file.is_some())
        && let Some(file) = &file
    {
        view.out.push(Do::RevealFile(file.path.clone()));
    }
    let opens = file.as_ref().is_some_and(|f| f.opens);
    if item(ui, strings::ROW_OPEN_FILE, opens)
        && let Some(file) = file
    {
        view.out.push(Do::OpenFile(file.path));
    }
    if item(ui, strings::ROW_FIND_FILE, missing && editable && !remote) {
        view.act(Action::FindMissing);
    }
    controls::menu_separator(ui);
    for (action, on) in [
        (Action::Cut, chosen && editable),
        (Action::Copy, chosen && editable),
        (Action::Paste, copied && editable),
        (Action::PasteProperties, copied && chosen && editable),
        (Action::Delete, chosen && editable),
    ] {
        if item(ui, strings::action(action), on) {
            view.act(action);
        }
    }
}

/// What the chosen cues have of something: all, none, or some of them.
fn mark(chosen: &[&Cue], has: impl Fn(&Cue) -> bool) -> Tick {
    let n = chosen.iter().filter(|c| has(c)).count();
    match n {
        0 => Tick::Off,
        n if n == chosen.len() => Tick::On,
        _ => Tick::Mixed,
    }
}

/// What is set on every chosen cue at once.
/// With `editable` off only the flag is on: those who may only watch another computer's show may
/// set it.
fn edit(ui: &mut Ui, view: &mut View<'_>, ids: &[CueId], cart: bool, editable: bool) {
    let store = &view.doc.store;
    let chosen: Vec<&Cue> = ids.iter().filter_map(|id| store.cue(*id)).collect();
    let mut set = None;
    controls::menu_rows(ui);
    let item_on = |ui: &mut Ui, title: &str, now: Tick, on: bool| {
        ui.add_enabled(on, menu_item(title).mark(now)).clicked()
    };
    let item = |ui: &mut Ui, title: &str, now: Tick| item_on(ui, title, now, editable);
    // A cart's cues never continue, so a tile's menu has no continue modes.
    if !cart {
        for value in [
            ContinueMode::DoNotContinue,
            ContinueMode::AutoContinue,
            ContinueMode::AutoFollow,
        ] {
            let now = mark(&chosen, |c| c.continue_mode == value);
            if item(ui, strings::continue_mode(value), now) {
                set = Some(CueProperty::ContinueMode { value });
            }
        }
        controls::menu_separator(ui);
    }
    let flagged = mark(&chosen, |c| c.flagged);
    if item_on(ui, strings::FLAGGED, flagged, true) {
        let value = flagged != Tick::On;
        set = Some(CueProperty::Flagged { value });
    }
    let armed = mark(&chosen, |c| c.armed);
    if item(ui, strings::ARMED, armed) {
        let value = armed != Tick::On;
        set = Some(CueProperty::Armed { value });
    }
    controls::menu_separator(ui);
    controls::submenu(ui, strings::INSPECTOR_COLOUR, |ui| {
        if !editable {
            ui.disable();
        }
        // On while a second colour is set: choosing it takes the colour away, and one picked
        // below puts it on.
        let second = mark(&chosen, |c| c.second_color != CueColor::None);
        ui.add_enabled_ui(second != Tick::Off, |ui| {
            if item(ui, strings::ROW_USE_SECOND_COLOUR, second) {
                let value = CueColor::None;
                set = Some(CueProperty::SecondColor { value });
            }
        });
        controls::submenu(ui, strings::ROW_SECOND_COLOUR, |ui| {
            if let Some(value) = colours(ui, &chosen, |c| c.second_color) {
                set = Some(CueProperty::SecondColor { value });
            }
        });
        controls::menu_separator(ui);
        if let Some(value) = colours(ui, &chosen, |c| c.color) {
            set = Some(CueProperty::Color { value });
        }
    });
    if let Some(command) = set.and_then(|property| cues::set_all(ids, property)) {
        view.edit(command);
        ui.close();
    }
}

/// No colour, the basic colours and the others, a line between; the one chosen.
fn colours(ui: &mut Ui, chosen: &[&Cue], of: fn(&Cue) -> CueColor) -> Option<CueColor> {
    controls::menu_rows(ui);
    let mut picked = None;
    for value in CueColor::ALL {
        if matches!(value, CueColor::Red | CueColor::DarkRed) {
            controls::menu_separator(ui);
        }
        let now = mark(chosen, |c| of(c) == value);
        let item = menu_item(strings::colour(value)).mark(now);
        if ui.add(item).clicked() {
            picked = Some(value);
        }
    }
    picked
}
