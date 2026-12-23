// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Audit of the Windows app against the Mac app: list windows, the launcher, closing and Paste
//! Properties. Each test fails while the difference named in its comment is there.

mod common;

use common::Screen;
use eframe::egui::{Key, Modifiers, Rect, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::strings;
use openlab_app::ui::actions::Action;
use openlab_core::protocol::Request;

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};
const SHIFT: Modifiers = Modifiers::SHIFT;

fn title(s: &Screen, at: usize) -> String {
    let id = s.window().rows.all()[at].cue;
    openlab_app::cues::title(s.store(), s.store().cue(id).unwrap())
}

fn all_at(s: &Screen, title: &str) -> Vec<Rect> {
    s.h.query_all_by_label_contains(title)
        .filter(|n| n.accesskit_node().role() == eframe::egui::accesskit::Role::ListItem)
        .map(|n| n.rect())
        .collect()
}

fn standing_by(s: &Screen) -> Option<usize> {
    let head = s.store().playhead(s.window().list)?;
    s.window().rows.all().iter().position(|r| r.cue == head)
}

fn open_list_window(s: &mut Screen) {
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
}

/// Finding: a list window opens with nothing selected, so its first Down goes to the list's first
/// cue and stands it by. The Mac's opens on the cue standing by.
#[test]
fn down_in_a_new_list_window_goes_on_from_the_cue_standing_by() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0, 5.0, 5.0]);
    let third = s.row(&title(&s, 2)).center();
    s.click_at(third, NONE);
    s.settle();
    assert_eq!(standing_by(&s), Some(2));
    open_list_window(&mut s);
    // The keys go to it as its foot, which chooses nothing, is pressed.
    let last = all_at(&s, &title(&s, 3))[1];
    let foot =
        s.h.query_all_by_label_contains(&s.store().workspace().cue_lists[0].name)
            .map(|n| n.rect())
            .filter(|r| r.top() > last.bottom())
            .last();
    let foot = foot.expect("the list window's foot");
    s.click_at(pos2(foot.right() + 120.0, foot.center().y), NONE);
    s.settle();
    assert!(s.window().keys_in.is_some(), "the list window has the keys");
    assert_eq!(standing_by(&s), Some(2));
    s.key(NONE, Key::ArrowDown);
    s.settle();
    assert_eq!(
        standing_by(&s),
        Some(3),
        "the cue after the one standing by"
    );
}

/// Finding: Open in New Window on a list that has a window makes a second one. The Mac's brings
/// the first to the front.
#[test]
fn a_list_open_in_a_window_is_not_opened_in_a_second() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    open_list_window(&mut s);
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
}

/// Finding: the launcher takes Return from a question over it, so Return at "could not be opened"
/// opens the chosen recent again and the question never goes.
#[test]
fn return_answers_the_question_over_the_launcher() {
    let mut s = Screen::new();
    s.click(strings::LAUNCH_NEW);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    let file = s.dir.path().join("alpha.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    std::fs::write(&file, b"this is no show").unwrap();
    s.open_recent("alpha");
    s.until("it is refused", |s| s.h.state().question().is_some());
    assert!(s.shows(strings::NOT_OPENED));
    s.key(NONE, Key::Enter);
    s.settle();
    s.settle();
    assert!(s.h.state().question().is_none(), "Return is its OK");
}

/// Finding: Show Mode leaves the Paste Properties sheet up, and its Space is no GO. The Mac's
/// cancels the sheet as Show Mode begins.
#[test]
fn show_mode_puts_the_paste_sheet_away_and_space_is_go() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    let first = s.row(&title(&s, 0)).center();
    s.click_at(first, NONE);
    s.copy();
    s.key(CTRL | SHIFT, Key::V);
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY), "the sheet is up");
    let key = s.window().key;
    let on = Request::SetShowMode { on: true };
    s.h.state_mut().client.request(key, on);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    s.key(NONE, Key::Space);
    s.settle();
    assert!(s.store().is_playing(), "Space is GO in Show Mode");
    assert!(!s.shows(strings::PASTE_APPLY), "the sheet is gone");
}

/// Finding: Ctrl+Shift+V with no text on the clipboard is remembered, so the next Ctrl+V opens the
/// Paste Properties sheet and pastes no cue.
#[test]
fn a_paste_properties_with_an_empty_clipboard_is_not_kept_for_the_next_paste() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    let first = s.row(&title(&s, 0)).center();
    s.click_at(first, NONE);
    // The system sends no paste for an empty clipboard.
    s.key(CTRL | SHIFT, Key::V);
    s.settle();
    s.copy();
    s.paste();
    assert!(!s.shows(strings::PASTE_APPLY), "no sheet was asked for");
    assert_eq!(s.row_names().len(), 2, "the cue is pasted");
}

/// Finding: with an engine that has stopped answering, Quit and Don't Save ends in "could not be
/// closed" and the app stays, however often it is asked. The Mac quits all the same.
#[test]
#[cfg(unix)]
fn the_app_quits_with_an_engine_that_does_not_answer() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    assert!(s.store().document.dirty);
    let paused = s.pause_engine();
    for _ in 0..2 {
        s.key_unanswered(CTRL, Key::Q);
        s.until("asked about the changes", |s| {
            s.h.state().has_ended() || s.shows(strings::UNSAVED_TEXT)
        });
        if s.h.state().has_ended() {
            break;
        }
        s.click(strings::DONT_SAVE);
        s.until("the app ends or gives up", |s| {
            s.h.state().has_ended() || s.shows(strings::NOT_CLOSED)
        });
        if s.h.state().has_ended() {
            break;
        }
        s.click(strings::OK);
    }
    let ended = s.h.state().has_ended();
    drop(paused);
    assert!(
        ended,
        "the app stayed: its close failed and the quit was dropped"
    );
}

/// Finding: files let go over a list window go into the workspace window's list (a list window of
/// its own reads none at all). The Mac's list window takes them into its own list.
#[test]
fn files_dropped_on_a_list_window_go_into_its_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    let row = title(&s, 0);
    let first = s.window().list;
    open_list_window(&mut s);
    // The workspace window goes on to another list; the list window keeps the first.
    let key = s.window().key;
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    let add = openlab_core::Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    };
    s.h.state_mut().client.edit(key, add, None);
    s.settle();
    s.h.state_mut().window_mut(key).unwrap().show_list(other);
    s.settle();
    let over = all_at(&s, &row);
    let over = over.last().expect("the row in the list window").center();
    let file = s.dir.path().join("a.wav");
    common::wav(&file, 1.0);
    s.drop_files_at(over, &[file]);
    let count = |s: &Screen, id| s.store().list(id).unwrap().cues.len();
    assert_eq!((count(&s, first), count(&s, other)), (2, 0));
}

/// The kind of the row's cue as the show file writes it.
fn kind(s: &Screen, at: usize) -> serde_json::Value {
    let id = s.window().rows.all()[at].cue;
    serde_json::to_value(&s.store().cue(id).unwrap().kind).unwrap()
}

/// Sets one field of the levels of the row's cue.
fn set_level(s: &mut Screen, at: usize, field: &str, to: serde_json::Value) {
    let id = s.window().rows.all()[at].cue;
    let mut levels = kind(s, at)["levels"].clone();
    levels[field] = to;
    let mut value = serde_json::Map::new();
    value.insert("levels".into(), levels);
    let property = openlab_core::CueProperty::KindFields { value };
    s.edit(openlab_app::cues::set(id, property));
}

/// Copies a row's cue and pastes its levels alone onto another's, by the sheet's own key for them.
fn paste_levels(s: &mut Screen, from: usize, to: usize) {
    let at = s.row(&title(s, from)).center();
    s.click_at(at, NONE);
    s.copy();
    let at = s.row(&title(s, to)).center();
    s.click_at(at, NONE);
    s.settle();
    s.key(CTRL | SHIFT, Key::V);
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY), "the sheet is up");
    s.key(NONE, Key::C);
    s.key(NONE, Key::Num4);
    s.click(strings::PASTE_APPLY);
    s.settle();
}

/// Finding: pasting Levels takes the receiving cue's trims too, so a cue trimmed down plays at
/// its full level. The Mac keeps the cue's own trims (Q1494).
#[test]
fn pasted_levels_leave_the_cues_own_trims() {
    let mut s = Screen::workspace();
    let files: Vec<_> = ["a", "b"]
        .iter()
        .map(|n| s.dir.path().join(format!("{n}.wav")))
        .collect();
    files.iter().for_each(|f| common::wav(f, 1.0));
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 2);
    set_level(&mut s, 0, "master_db", (-3.0).into());
    set_level(&mut s, 1, "trim_db", (-20.0).into());
    assert_eq!(kind(&s, 1)["levels"]["trim_db"], -20.0);
    paste_levels(&mut s, 0, 1);
    assert_eq!(kind(&s, 1)["levels"]["master_db"], -3.0, "pasted");
    assert_eq!(kind(&s, 1)["levels"]["trim_db"], -20.0, "its own trim");
}

/// Finding: an Audio cue's levels are not offered for a Fade. The Mac pastes them as the levels it
/// fades to.
#[test]
fn an_audio_cues_levels_are_offered_for_a_fade() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("a.wav");
    common::wav(&file, 1.0);
    s.drop_files(&[file]);
    s.until("the length", |s| s.store().durations.len() == 1);
    set_level(&mut s, 0, "master_db", (-3.0).into());
    s.menu(strings::menu::CUES, "Fade");
    s.settle();
    assert_eq!(s.row_names().len(), 2);
    paste_levels(&mut s, 0, 1);
    assert_eq!(kind(&s, 1)["levels"]["master_db"], -3.0);
}

/// Finding: notes that cannot be stored (their cue was removed from another client, or the engine
/// is away) are dropped without a word. The Mac says so and keeps them in unsaved-notes.txt (Q79).
#[test]
fn typed_notes_whose_cue_is_gone_are_kept_and_said() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0]);
    let first = s.row(&title(&s, 0)).center();
    s.click_at(first, NONE);
    let id = s.window().rows.all()[0].cue;
    s.key(NONE, Key::O);
    s.settle();
    s.type_text("Wait for the soprano");
    let typed = |s: &Screen| {
        let fields =
            s.h.query_all_by_role(eframe::egui::Role::MultilineTextInput);
        let fields = fields.chain(s.h.query_all_by_role(eframe::egui::Role::TextInput));
        fields
            .filter_map(|n| n.accesskit_node().value())
            .any(|v| v == "Wait for the soprano")
    };
    assert!(typed(&s), "the notes are being typed");
    s.edit(openlab_core::Command::RemoveCue { id });
    s.settle();
    assert!(s.store().cue(id).is_none());
    let mut folders = vec![s.dir.path().to_owned()];
    let mut kept = false;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "txt") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                kept |= text.contains("Wait for the soprano");
            }
        }
    }
    assert!(kept, "the typed notes are in a file");
}

/// Finding: Return on an item of an open pop-up of the QLab import sheet also presses Create
/// Workspace, so the workspace is made with the outputs half chosen. The Mac's menu has the key.
#[test]
fn return_in_a_pop_up_of_the_qlab_sheet_only_chooses_its_item() {
    use openlab_app::strings::settings as words;
    let mut s = Screen::new();
    let file = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the sheet", |s| s.shows(words::QLAB_OUTPUTS_HEADING));
    let pop_up =
        s.h.query_all_by_role(eframe::egui::Role::ComboBox)
            .next()
            .unwrap()
            .rect()
            .center();
    s.click_at(pop_up, NONE);
    s.settle();
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::Enter);
    s.settle();
    s.settle();
    let value =
        s.h.query_all_by_role(eframe::egui::Role::ComboBox)
            .next()
            .and_then(|n| n.accesskit_node().value());
    assert!(
        s.shows(words::QLAB_OUTPUTS_HEADING),
        "the sheet stays: {value:?}"
    );
    assert_ne!(value.as_deref(), Some(words::QLAB_NOT_MAPPED), "chosen");
}
