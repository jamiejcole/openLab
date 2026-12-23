// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu of a cue's row or tile, as the macOS app's: its title, an Edit submenu that sets the
//! chosen cues, then what can be done with them and with the clicked cue's file. An item with
//! nothing to do is greyed.

use eframe::egui::{Button, Ui};
use openlab_core::protocol::{TransportAction, WireProblem};
use openlab_core::{ContinueMode, Cue, CueColor, CueId, CueProperty};

use super::actions::Action;
use super::inspector::basics::{open_file, reveal_file, whole_path};
use super::window::{Do, View};
use super::{controls, transport};
use crate::{cues, strings};

/// The menu for `clicked`, one of the chosen cues.
pub(super) fn show(ui: &mut Ui, view: &mut View<'_>, clicked: CueId) {
    let store = &view.doc.store;
    let Some(cue) = store.cue(clicked) else {
        return ui.close();
    };
    let list = view.win.list;
    let cart = store.list(list).is_some_and(|l| l.is_cart());
    let editable = !view.doc.show_mode();
    let ids = view.win.selected(view.doc);
    let chosen = !ids.is_empty();
    let previews = !transport::messages(store, list, &ids, Action::PreviewSelected).is_empty();
    // Panic also silences effects that ring on after their cue.
    let playing =
        store.active().next().is_some() || !store.previewing.is_empty() || store.any_tail();
    let problems = store.problems(clicked);
    let missing = problems
        .iter()
        .any(|p| matches!(p, WireProblem::MediaMissing { .. }));
    // Only a file the engine can play is handed to another app: a show file can name anything,
    // a program included.
    let refused = problems
        .iter()
        .any(|p| matches!(p, WireProblem::MediaUnsupported { .. }));
    let file = (cue.kind.media())
        .map(|media| media.as_str())
        .filter(|media| !missing && !media.is_empty())
        .map(|media| whole_path(store, media));
    let is_playhead = store.playhead(list) == Some(clicked);
    let title = cues::title(store, cue);

    controls::menu_rows(ui);
    ui.add_enabled(false, Button::new(title));
    controls::submenu(ui, strings::ROW_EDIT, |ui| {
        ui.add_enabled_ui(editable, |ui| edit(ui, view, &ids, cart));
    });
    controls::menu_separator(ui);
    let item = |ui: &mut Ui, title: &str, on: bool| {
        let clicked = ui.add_enabled(on, Button::new(title)).clicked();
        if clicked {
            ui.close();
        }
        clicked
    };
    for (title, action, on) in [
        (strings::ROW_PREVIEW, Action::PreviewSelected, previews),
        (strings::ROW_LOAD, Action::LoadSelected, chosen),
        // The chosen cues' own panic: they fade, the rest plays on.
        (strings::ROW_PANIC, Action::PanicSelected, playing),
    ] {
        if item(ui, title, on) {
            view.act(action);
        }
    }
    controls::menu_separator(ui);
    // A cart has no playhead.
    if !cart && item(ui, strings::ROW_MOVE_PLAYHEAD, !is_playhead) {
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
        reveal_file(file.clone());
    }
    if item(ui, strings::ROW_OPEN_FILE, file.is_some() && !refused)
        && let Some(file) = file
    {
        open_file(file);
    }
    if item(ui, strings::ROW_FIND_FILE, missing && editable) {
        view.act(Action::FindMissing);
    }
    controls::menu_separator(ui);
    for (action, on) in [
        (Action::Cut, chosen && editable),
        (Action::Copy, chosen && editable),
        (Action::Paste, view.copied && editable),
        (Action::PasteProperties, view.copied && chosen && editable),
        (Action::Delete, chosen && editable),
    ] {
        if item(ui, strings::action(action), on) {
            view.act(action);
        }
    }
}

/// What the chosen cues have of something: all, none, or (`None`) some of them.
fn mark(chosen: &[&Cue], has: impl Fn(&Cue) -> bool) -> Option<bool> {
    let n = chosen.iter().filter(|c| has(c)).count();
    match n {
        0 => Some(false),
        n if n == chosen.len() => Some(true),
        _ => None,
    }
}

/// What is set on every chosen cue at once.
fn edit(ui: &mut Ui, view: &mut View<'_>, ids: &[CueId], cart: bool) {
    let store = &view.doc.store;
    let chosen: Vec<&Cue> = ids.iter().filter_map(|id| store.cue(*id)).collect();
    let mut set = None;
    controls::menu_rows(ui);
    let item = |ui: &mut Ui, title: &str, now: Option<bool>| {
        ui.add(Button::new((controls::mark_atom(now), title)))
            .clicked()
    };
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
    if item(ui, strings::FLAGGED, flagged) {
        let value = flagged != Some(true);
        set = Some(CueProperty::Flagged { value });
    }
    let armed = mark(&chosen, |c| c.armed);
    if item(ui, strings::ARMED, armed) {
        let value = armed != Some(true);
        set = Some(CueProperty::Armed { value });
    }
    controls::menu_separator(ui);
    let room = || controls::mark_atom(Some(false));
    controls::submenu(ui, (room(), strings::INSPECTOR_COLOUR), |ui| {
        controls::menu_rows(ui);
        // On while a second colour is set: choosing it takes the colour away, and one picked
        // below puts it on.
        let second = mark(&chosen, |c| c.second_color != CueColor::None);
        ui.add_enabled_ui(second != Some(false), |ui| {
            if item(ui, strings::ROW_USE_SECOND_COLOUR, second) {
                let value = CueColor::None;
                set = Some(CueProperty::SecondColor { value });
            }
        });
        controls::submenu(ui, (room(), strings::ROW_SECOND_COLOUR), |ui| {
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
        let button = Button::new((controls::mark_atom(now), strings::colour(value)));
        if ui.add(button).clicked() {
            picked = Some(value);
        }
    }
    picked
}
