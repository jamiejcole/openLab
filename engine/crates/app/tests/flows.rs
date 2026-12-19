// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! What the operator does and then sees: the app's window, drawn without a screen, over the real
//! engine.

mod common;

use std::path::PathBuf;

use common::{Look, Screen, cue_id, wav};
use eframe::egui::{Event, Key, Modifiers, Role, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::cues::Field;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::strings;
use openlab_core::protocol::WireCueState;
use openlab_core::{Command, ContinueMode, CueKind};

const NONE: Modifiers = Modifiers::NONE;
/// Ctrl, as the system reports it; Command where the tests run on a Mac.
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};
const SHIFT: Modifiers = Modifiers::SHIFT;

fn sounds(s: &Screen, names: &[&str], seconds: f64) -> Vec<PathBuf> {
    let files: Vec<PathBuf> = names
        .iter()
        .map(|n| s.dir.path().join(format!("{n}.wav")))
        .collect();
    for file in &files {
        wav(file, seconds);
    }
    files
}

#[test]
fn starting_offers_new_open_and_recents_and_new_gives_an_empty_untitled_workspace() {
    let mut s = Screen::new();
    for offered in [
        strings::LAUNCH_NEW,
        strings::LAUNCHER_OPEN,
        strings::LAUNCHER_RECENT,
    ] {
        assert!(s.shows(offered), "{offered}");
    }
    assert!(s.shows(strings::LAUNCHER_NO_RECENT));
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    assert!(s.shows(strings::LIST_EMPTY));
    assert!(s.shows(strings::NOTHING_STANDING_BY));
    assert_eq!(s.store().document.path, None);
    assert!(s.h.state().question().is_none());

    // Saved, closed by its menu: the launcher is back, with the workspace to open again.
    let file = s.dir.path().join("Zauberflöte 魔笛.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    assert!(file.exists());
    // A click selects the recent workspace, a double click opens it.
    let row = s.at("Zauberflöte 魔笛").center();
    s.click_at(row, NONE);
    assert!(s.h.state().windows().is_empty());
    s.double_click_at(row);
    s.until("it is open again", |s| !s.h.state().windows().is_empty());
}

#[test]
fn dropped_and_added_audio_is_listed_in_order_with_its_length_and_a_broken_file_says_why() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["b", "a", "ünï"], 2.0);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 3);
    assert_eq!(
        s.row_names(),
        ["1 \u{b7} b.wav", "2 \u{b7} a.wav", "3 \u{b7} ünï.wav"]
    );
    let first = s.window().rows.all()[0].cue;
    let cue = s.store().cue(first).unwrap();
    assert_eq!(Field::Duration.text(s.store(), cue), "00:02.000");

    let bad = s.dir.path().join("bad.wav");
    std::fs::write(&bad, b"this is no sound").unwrap();
    s.drop_files(&[bad]);
    s.until("it is broken", |s| s.shows("bad.wav, broken"));
    let broken = s.window().rows.all()[3].cue;
    assert_eq!(s.store().state(broken).state, WireCueState::Broken);
    s.key(CTRL, Key::B);
    let reason = strings::problem(&s.store().problems(broken)[0], "audio", &|_| String::new());
    assert!(s.shows(&reason), "{reason}");

    // From the menu: an Audio cue after the selected one, broken until it has a file.
    s.menu(strings::menu::CUES, "Audio");
    assert_eq!(s.row_names().len(), 5);
    assert_eq!(s.selected(), ["5 \u{b7} Audio"]);
}

#[test]
fn space_plays_the_cue_standing_by_and_esc_fades_out_then_stops() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b", "c"], 30.0);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 3);
    let cues: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let first = s.row("1 \u{b7} a.wav").center();
    s.click_at(first, NONE);
    s.settle();
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} a.wav"));

    // The key held down is one GO.
    s.key_down(NONE, Key::Space, false);
    s.key_down(NONE, Key::Space, true);
    s.h.key_up(Key::Space);
    s.advance(1.0);
    assert_eq!(s.store().state(cues[0]).state, WireCueState::Running);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} b.wav"));
    assert!(s.store().progress[&cues[0]].elapsed > 0.5);
    assert!(s.shows("1 \u{b7} a.wav, playing"));
    s.click("GO");
    s.settle();
    assert_eq!(s.store().state(cues[1]).state, WireCueState::Running);

    // Double-GO protection: a GO too soon after the last does nothing.
    let key = s.window().key;
    s.h.state_mut().client.edit_settings(
        key,
        Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::MinGoInterval { value: 2.0 },
        },
        None,
    );
    s.settle();
    s.advance(0.5);
    s.key(NONE, Key::Space);
    assert_eq!(s.store().state(cues[2]).state, WireCueState::Idle);
    assert_eq!(s.standby().as_deref(), Some("3 \u{b7} c.wav"));

    s.key(NONE, Key::Escape);
    s.advance(0.1);
    assert_eq!(s.store().state(cues[0]).state, WireCueState::Stopping);
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    assert_eq!(s.store().state(cues[0]).state, WireCueState::Idle);
    assert!(!s.store().is_playing());
}

/// GO and panic do not depend on what has the focus; a letter typed in a field is the field's.
#[test]
fn go_and_panic_work_wherever_the_focus_is_but_a_space_typed_is_text() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.key(NONE, Key::Space);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.advance(3.0);
    s.click(strings::action(openlab_app::ui::actions::Action::EditMode));
    s.settle();

    let first = s.row("1 \u{b7} cue 1").center();
    s.click_at(first, NONE);
    s.settle();
    s.key(NONE, Key::Q);
    s.key_down(NONE, Key::Space, false);
    s.type_text(" two words");
    s.settle();
    assert_eq!(s.window().editing.as_ref().unwrap().text, " two words");
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Idle);
}

#[test]
fn a_choice_changed_back_before_the_engine_answers_stands_by() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    // Both in one frame: no answer comes between.
    for key in [Key::ArrowDown, Key::ArrowUp] {
        for pressed in [true, false] {
            s.h.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: NONE,
            });
        }
    }
    s.frame();
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"]);
    s.key(NONE, Key::Space);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    assert_eq!(s.store().state(cue_id(2)).state, WireCueState::Idle);
}

#[test]
fn cues_are_selected_moved_deleted_copied_and_undone() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0, 4.0]);
    let name = |n: usize| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&name(1)).center(), NONE);
    s.settle();
    s.key(NONE, Key::ArrowDown);
    assert_eq!(s.selected(), [name(2)]);
    s.key(NONE, Key::ArrowUp);
    assert_eq!(s.selected(), [name(1)]);
    s.click_at(s.row(&name(3)).center(), SHIFT);
    assert_eq!(s.selected(), [name(1), name(2), name(3)]);
    s.click_at(s.row(&name(2)).center(), CTRL);
    assert_eq!(s.selected(), [name(1), name(3)]);

    // Copied and pasted after the last selected cue.
    s.copy();
    s.click_at(s.row(&name(4)).center(), NONE);
    s.settle();
    s.paste();
    let names = |s: &Screen| -> Vec<String> {
        let rows = s.window().rows.all().iter();
        rows.map(|r| s.store().cue(r.cue).unwrap().name.clone())
            .collect()
    };
    s.until("pasted", |s| names(s).len() == 6);
    assert_eq!(names(&s)[4..], ["cue 1", "cue 3"]);
    s.key(CTRL, Key::Z);
    assert_eq!(names(&s).len(), 4);
    s.key(CTRL | SHIFT, Key::Z);
    assert_eq!(names(&s).len(), 6);
    s.menu(strings::menu::EDIT, "Undo");
    assert_eq!(names(&s).len(), 4);

    s.click_at(s.row(&name(2)).center(), NONE);
    s.key(NONE, Key::Delete);
    assert_eq!(names(&s), ["cue 1", "cue 3", "cue 4"]);
    s.key(CTRL, Key::Z);
    assert_eq!(names(&s), ["cue 1", "cue 2", "cue 3", "cue 4"]);
    s.menu(strings::menu::EDIT, "Delete");
    assert_eq!(names(&s).len(), 3);
    s.key(CTRL, Key::Z);

    // Cut from the top and pasted at the end.
    s.click_at(s.row(&name(1)).center(), NONE);
    s.h.event(Event::Cut);
    s.frame();
    s.frame();
    s.settle();
    assert_eq!(names(&s), ["cue 2", "cue 3", "cue 4"]);
    s.click_at(s.row(&name(4)).center(), NONE);
    s.settle();
    s.paste();
    s.until("pasted", |s| names(s).len() == 4);
    assert_eq!(names(&s), ["cue 2", "cue 3", "cue 4", "cue 1"]);
}

#[test]
fn cues_are_dragged_up_and_down_and_into_and_out_of_groups() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    let name = |n: usize| format!("{n} \u{b7} cue {n}");
    let order = |s: &Screen| -> Vec<(String, u16)> {
        let rows = s.window().rows.all().iter();
        rows.map(|r| {
            let cue = s.store().cue(r.cue).unwrap();
            (cue.number.clone().unwrap_or_default(), r.depth)
        })
        .collect()
    };
    let is = |want: &[(&str, u16)]| -> Vec<(String, u16)> {
        want.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect()
    };
    // The first one below the last.
    let to = s.row(&name(3)).center_bottom() - eframe::egui::vec2(0.0, 2.0);
    s.drag(s.row(&name(1)).center(), to);
    assert_eq!(order(&s), is(&[("2", 0), ("3", 0), ("1", 0)]));
    s.key(CTRL, Key::Z);
    assert_eq!(order(&s), is(&[("1", 0), ("2", 0), ("3", 0)]));

    // A group made of nothing, then a cue dropped on it goes in; dragged out it is the list's.
    s.click_at(s.row(&name(3)).center(), NONE);
    s.settle();
    s.menu(strings::menu::CUES, "Group");
    assert_eq!(order(&s).len(), 4);
    s.key(NONE, Key::Escape);
    let group = s.selected()[0].clone();
    let into = s.row(&group).center();
    s.drag(s.row(&name(1)).center(), into);
    assert!(order(&s).contains(&("1".to_owned(), 1)), "{:?}", order(&s));
    let above = s.row(&name(2)).center_top() + eframe::egui::vec2(0.0, 2.0);
    s.drag(s.row(&name(1)).center(), above);
    assert_eq!(order(&s)[0], ("1".to_owned(), 0), "{:?}", order(&s));
}

#[test]
fn every_cell_is_edited_in_the_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let start = openlab_app::ui::actions::Action::Add("start");
    s.click_at(s.row("2 \u{b7} cue 2").center(), NONE);
    s.settle();
    s.menu(strings::menu::CUES, strings::action(start));
    let made = s.window().selection.one().unwrap();
    s.key(CTRL, Key::I);

    let typed = |s: &mut Screen, title: &str, field: Field, text: &str| {
        let at = s.cell(title, field);
        s.double_click_at(at);
        assert!(s.window().editing.is_some(), "{field:?} opened no field");
        s.key_down(CTRL, Key::A, false);
        s.type_text(text);
        s.key(NONE, Key::Enter);
        assert!(s.window().editing.is_none());
        s.settle();
    };
    typed(&mut s, "1 \u{b7} cue 1", Field::Number, "10");
    typed(
        &mut s,
        "10 \u{b7} cue 1",
        Field::Name,
        "Vorspiel, ganz langsam",
    );
    let title = "10 \u{b7} Vorspiel, ganz langsam";
    typed(&mut s, title, Field::PreWait, "1:02.5");
    typed(&mut s, title, Field::Duration, "4");
    let first = s.store().cue(cue_id(1)).unwrap();
    assert_eq!(first.number.as_deref(), Some("10"));
    assert_eq!(first.pre_wait, 62.5);
    assert!(matches!(first.kind, CueKind::Wait { duration } if duration == 4.0));

    let start = openlab_app::cues::title(s.store(), s.store().cue(made).unwrap());
    typed(&mut s, &start, Field::Target, "10");
    let start = openlab_app::cues::title(s.store(), s.store().cue(made).unwrap());
    typed(&mut s, &start, Field::PostWait, "3");
    let cue = s.store().cue(made).unwrap();
    assert_eq!(cue.post_wait, 3.0);
    assert_eq!(Field::Target.text(s.store(), cue), "10");

    // Nonsense is refused in words and changes nothing.
    typed(&mut s, title, Field::PreWait, "soon");
    assert!(s.shows(strings::BAD_TIME));
    assert_eq!(s.store().cue(cue_id(1)).unwrap().pre_wait, 62.5);

    // The continue mode's cell, and its key, step through the modes.
    s.click_at(s.row(title).center(), NONE);
    s.key(NONE, Key::C);
    let mode = s.store().cue(cue_id(1)).unwrap().continue_mode;
    assert_ne!(mode, ContinueMode::DoNotContinue);
    let row = s.row(title);
    s.click_at(pos2(row.right() - 17.0, row.center().y), NONE);
    s.settle();
    assert_ne!(s.store().cue(cue_id(1)).unwrap().continue_mode, mode);
}

#[test]
fn two_thousand_cues_are_listed_and_only_those_in_view_are_drawn() {
    let mut s = Screen::workspace();
    for _ in 0..10 {
        s.add_waits(&[1.0; 200]);
    }
    assert_eq!(s.window().rows.all().len(), 2_000);
    let drawn = |s: &Screen| s.h.query_all_by_label_contains(" \u{b7} cue ").count();
    assert!((5..60).contains(&drawn(&s)), "{}", drawn(&s));
    // To the far end by finding it: the list shows it.
    s.key(CTRL, Key::J);
    s.type_text("1990");
    s.key(NONE, Key::Enter);
    assert_eq!(s.selected(), ["1990 \u{b7} cue 1990"]);
    let list = s.window().below_go;
    assert!(list.contains(s.row("1990 \u{b7} cue 1990").center()));
    assert!((5..60).contains(&drawn(&s)), "{}", drawn(&s));
}

/// The cue sheet as the macOS app's: its one button selects the cue typed, the corner button
/// puts it away with nothing chosen.
#[test]
fn the_cue_sheet_selects_with_its_button_and_closes_from_its_corner() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0, 1.0]);
    s.key(CTRL, Key::J);
    s.type_text("2");
    s.click(strings::PROMPT_SELECT);
    assert_eq!(s.selected(), ["2 \u{b7} cue 2"]);
    assert!(!s.shows(strings::PROMPT_SELECT));
    s.key(CTRL, Key::J);
    s.type_text("3");
    s.click(strings::PROMPT_CLOSE);
    assert!(!s.shows(strings::PROMPT_SELECT));
    assert_eq!(s.selected(), ["2 \u{b7} cue 2"]);
}

/// Move Playhead to Cue is the same sheet with one button: it puts the standby on the cue typed;
/// Select Cue's second button takes the cue standing by; a number no cue has
/// closes the sheet and says so.
#[test]
fn the_cue_sheet_moves_the_playhead_and_takes_the_one_standing_by() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0, 1.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    let both = Modifiers {
        shift: true,
        ..CTRL
    };
    s.key(both, Key::J);
    assert!(s.shows(strings::PROMPT_MOVE));
    assert!(!s.shows(strings::PROMPT_PLAYHEAD));
    s.type_text("3");
    s.click(strings::PROMPT_MOVE);
    s.until("the playhead moved", |s| {
        s.standby().as_deref() == Some("3 \u{b7} cue 3")
    });
    // The selection follows the playhead, as a click moves it.
    s.until("the selection follows", |s| {
        s.selected() == ["3 \u{b7} cue 3"]
    });

    s.key(CTRL, Key::J);
    assert!(s.shows(strings::PROMPT_PLAYHEAD));
    s.click(strings::PROMPT_PLAYHEAD);
    s.settle();
    assert_eq!(s.selected(), ["3 \u{b7} cue 3"]);
    assert!(!s.shows(strings::PROMPT_SELECT));

    s.key(CTRL, Key::J);
    s.type_text("99");
    s.click(strings::PROMPT_SELECT);
    s.settle();
    assert!(!s.shows(strings::PROMPT_SELECT));
    assert!(s.shows(&strings::no_cue_numbered("99")));
    s.key(CTRL, Key::J);
    s.click(strings::PROMPT_SELECT);
    s.settle();
    assert!(s.shows(strings::PROMPT_EMPTY));
}

/// The paste sheet as the macOS app's: a category's own tick ticks all its properties, and Paste
/// puts them on the selected cue.
#[test]
fn a_category_tick_in_the_paste_sheet_pastes_all_its_properties() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.copy();
    s.click_at(s.row("2 \u{b7} cue 2").center(), NONE);
    s.menu(
        strings::menu::EDIT,
        strings::action(openlab_app::ui::actions::Action::PasteProperties),
    );
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY));
    let basics = s.h.get_by_role_and_label(Role::CheckBox, "Basics").rect();
    s.click_at(basics.center(), NONE);
    s.click(strings::PASTE_APPLY);
    s.until("the name is pasted", |s| {
        s.row_names().iter().any(|r| r == "2 \u{b7} cue 1")
    });
    assert!(!s.shows(strings::PASTE_APPLY));
}

/// The paste sheet's own keys and quick sets: Space ticks the highlighted row, the quick set's key
/// flips its boxes, and the set the sheet opens with is chosen in its pop-up and kept.
#[test]
fn the_paste_sheet_takes_its_keys_and_opens_with_the_set_chosen() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.copy();
    let open = |s: &mut Screen, row: &str| {
        s.click_at(s.row(row).center(), NONE);
        s.menu(
            strings::menu::EDIT,
            strings::action(openlab_app::ui::actions::Action::PasteProperties),
        );
        s.paste();
        assert!(s.shows(strings::PASTE_APPLY));
    };
    // Nothing is ticked: Paste waits. Space ticks the first row, a category: all of Basics.
    open(&mut s, "2 \u{b7} cue 2");
    assert!(s.shows(strings::PASTE_HINT) && s.shows(strings::PASTE_QUICK));
    s.key(NONE, Key::Space);
    s.settle();
    s.click(strings::PASTE_APPLY);
    s.until("the name is pasted", |s| {
        s.row_names().iter().any(|r| r == "2 \u{b7} cue 1")
    });
    // The key of "every box" ticks all, the key of "untick all" clears them again.
    open(&mut s, "3 \u{b7} cue 3");
    let basics = |s: &Screen| {
        s.h.get_by_role_and_label(Role::CheckBox, "Basics")
            .accesskit_node()
            .toggled()
    };
    assert_eq!(basics(&s), Some(eframe::egui::accesskit::Toggled::False));
    s.key(NONE, Key::A);
    assert_eq!(basics(&s), Some(eframe::egui::accesskit::Toggled::True));
    s.key(NONE, Key::C);
    assert_eq!(basics(&s), Some(eframe::egui::accesskit::Toggled::False));
    // Choosing what the sheet opens with is kept when the sheet is cancelled.
    s.click("untick all");
    s.click("last applied set");
    s.settle();
    s.click(strings::CANCEL);
    s.settle();
    assert!(!s.shows(strings::PASTE_APPLY));
    // The next sheet opens with the last set pasted ticked: Paste is ready with no tick given.
    open(&mut s, "3 \u{b7} cue 3");
    s.click(strings::PASTE_APPLY);
    s.until("the name is pasted again", |s| {
        s.row_names().iter().any(|r| r == "3 \u{b7} cue 1")
    });
}

#[test]
fn the_inspector_edits_basics_triggers_and_an_audio_cues_file_and_times() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b"], 10.0);
    s.drop_files(&files[..1]);
    s.until("the length", |s| s.store().durations.len() == 1);
    let id = s.window().rows.all()[0].cue;
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    let typed = |s: &mut Screen, field: &str, text: &str| {
        let at = s.h.get_by_role_and_label(Role::TextInput, field).rect();
        s.click_at(at.center(), NONE);
        s.key_down(CTRL, Key::A, false);
        s.type_text(text);
        s.key(NONE, Key::Enter);
        s.settle();
    };
    typed(&mut s, strings::PRE_WAIT, "2.5");
    assert_eq!(s.store().cue(id).unwrap().pre_wait, 2.5);
    s.click(strings::FLAGGED);
    s.settle();
    assert!(s.store().cue(id).unwrap().flagged);

    // A hotkey is set by pressing it, then plays its cue from anywhere.
    s.click("Triggers");
    s.click(strings::HOTKEY_SET);
    assert!(s.shows(strings::HOTKEY_PRESS));
    s.key(NONE, Key::F5);
    s.settle();
    let set = s.store().cue(id).unwrap().triggers.hotkey.clone().unwrap();
    assert_eq!(set.key, "f5");
    s.key(NONE, Key::F5);
    s.advance(0.1);
    assert_eq!(s.store().state(id).state, WireCueState::PreWaiting);
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);

    s.click("Basics");
    s.picks.borrow_mut().push_back(files[1].clone());
    s.click(strings::CHOOSE);
    s.settle();
    let media = |s: &Screen| {
        let cue = s.store().cue(id).unwrap();
        cue.kind.media().unwrap().as_str().to_owned()
    };
    s.until("the other file", |s| media(s).ends_with("b.wav"));

    s.click("Timing & Loops");
    typed(&mut s, strings::START_TIME, "1.5");
    typed(&mut s, strings::END_TIME, "4");
    let cue = s.store().cue(id).unwrap();
    assert!(matches!(
        cue.kind,
        CueKind::Audio { start_time, end_time: Some(end), .. } if start_time == 1.5 && end == 4.0
    ));
}

// One window only: the test harness gives no viewport a focus of its own, so the case of two
// workspace windows (one without focus) is proved by the unit tests of `keys::Held`.
#[test]
fn a_held_hotkey_plays_its_cue_until_the_key_is_let_go() {
    let mut s = Screen::workspace();
    s.add_waits(&[10.0]);
    let id = s.window().rows.all()[0].cue;
    let first = s.row_names()[0].clone();
    s.click_at(s.row(&first).center(), NONE);
    s.settle();
    s.click("Triggers");
    // A release is a hotkey's: with no key yet, the box is off, as the Mac's.
    let release = |s: &Screen| {
        let tick =
            s.h.get_by_role_and_label(Role::CheckBox, strings::SECOND_ON_RELEASE);
        !tick.accesskit_node().is_disabled()
    };
    assert!(!release(&s));
    s.click(strings::HOTKEY_SET);
    s.key(NONE, Key::F5);
    s.settle();
    assert!(release(&s));
    let pick =
        s.h.get_by_role_and_label(Role::ComboBox, strings::SECOND)
            .rect();
    s.click_at(pick.center(), NONE);
    let stop = strings::second_trigger(openlab_core::SecondTrigger::Stop);
    // The pop-up's item, not the toolbar's button of the same name: the one by the pop-up.
    let item =
        s.h.get_all_by_role_and_label(Role::Button, stop)
            .map(|n| n.rect())
            .min_by(|a, b| {
                let d = |r: &eframe::egui::Rect| r.center().distance(pick.center());
                d(a).total_cmp(&d(b))
            })
            .unwrap();
    s.click_at(item.center(), NONE);
    s.click(strings::SECOND_ON_RELEASE);
    s.settle();
    let cue = s.store().cue(id).unwrap();
    assert_eq!(cue.second_trigger, openlab_core::SecondTrigger::Stop);
    assert!(cue.second_trigger_on_release);

    // Held: the cue plays, frame after frame, for as long as the key is down.
    s.key_down(NONE, Key::F5, false);
    s.settle();
    for _ in 0..4 {
        s.advance(0.5);
        assert_eq!(s.store().state(id).state, WireCueState::Running);
    }
    // Let go: that is the second trigger, and the cue stops.
    s.h.key_up(Key::F5);
    s.frame();
    s.settle();
    s.advance(0.1);
    assert_eq!(s.store().state(id).state, WireCueState::Idle);
}

#[test]
fn a_workspace_is_saved_as_opened_handed_over_and_asked_about_before_it_closes() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    // Closed with changes: asked, and Cancel keeps it.
    s.key(CTRL, Key::W);
    assert!(s.shows(strings::UNSAVED_TEXT));
    s.click(strings::CANCEL);
    assert_eq!(s.h.state().windows().len(), 1);
    // Saved from the question, with no file yet: where is asked, then it closes.
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::W);
    s.click(strings::SAVE);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    assert!(file.exists());

    // Opened by a second instance the system started for the file.
    s.hand_over(vec![file.clone()]);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    assert_eq!(s.row_names(), ["1 \u{b7} cue 1"]);
    let other = s.dir.path().join("other.openlab");
    s.picks.borrow_mut().push_back(other.clone());
    s.key(CTRL | SHIFT, Key::S);
    s.until("the copy", |s| {
        let path = s.store().document.path.clone();
        path.is_some_and(|p| p.ends_with("other.openlab"))
    });
    assert!(other.exists());

    // Changed and closed without saving: the file is as it was.
    s.add_waits(&[2.0]);
    s.key(CTRL, Key::W);
    s.click(strings::DONT_SAVE);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(other);
    s.key(CTRL, Key::O);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    assert_eq!(s.row_names(), ["1 \u{b7} cue 1"]);
}

#[test]
fn show_mode_locks_editing_and_opens_no_dialog() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 2.0);
    s.add_waits(&[30.0, 30.0]);
    s.key(CTRL | SHIFT, Key::CloseBracket);
    assert!(s.h.state().client.docs()[0].show_mode());
    let before = s.row_names();
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.key(NONE, Key::Delete);
    s.key(CTRL, Key::Num1);
    s.key(CTRL, Key::Z);
    s.key(CTRL, Key::R);
    s.drop_files(&files);
    s.key(NONE, Key::Q);
    let cell = s.cell("1 \u{b7} cue 1", Field::Name);
    s.double_click_at(cell);
    s.settle();
    assert_eq!(s.row_names(), before);
    assert!(s.window().editing.is_none());
    assert!(s.h.state().question().is_none());

    // A file handed over that is no workspace is told in the window, not asked about.
    let bad = s.dir.path().join("bad.openlab");
    std::fs::write(&bad, "not a show").unwrap();
    s.hand_over(vec![bad]);
    for _ in 0..5 {
        s.settle();
        s.advance(0.0);
    }
    assert!(s.h.state().question().is_none());
    s.key(NONE, Key::Space);
    assert!(s.store().is_playing());
}

#[test]
fn a_killed_engine_is_an_alarm_that_takes_no_keys_and_the_show_is_taken_up_again() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    s.key(NONE, Key::Space);
    assert!(s.store().is_playing());

    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    let (headline, _) =
        strings::alarm(&openlab_app::supervisor::Alarm::EngineStopped { crashed: true });
    let mut seen = false;
    s.until("a new engine with the show", |s| {
        seen |= s.shows(headline);
        let app = s.h.state();
        let key = app.windows()[0].key;
        seen && app.client.is_connected() && app.client.is_bound(key)
    });
    assert!(s.h.state().question().is_none(), "the alarm is no dialog");
    s.until("it says what came back", |s| s.shows(strings::RESTARTED));
    // With the alarm still there GO plays.
    assert!(!s.store().is_playing());
    let first = s.row("1 \u{b7} cue 1").center();
    s.click_at(first, NONE);
    s.settle();
    s.key(NONE, Key::Space);
    assert!(s.store().is_playing());
    s.click(strings::DISMISS);
    assert!(!s.shows(strings::RESTARTED));
}

/// The computer has no audio output device: the engine starts all the same, so no alarm; a new
/// workspace opens, a dropped sound is listed broken and says why, Space on it plays nothing,
/// and a Wait cue plays.
#[test]
fn with_no_output_device_a_workspace_opens_and_its_audio_cues_say_why_they_cannot_play() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-unplugged".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    let files = sounds(&s, &["a"], 2.0);
    s.drop_files(&files);
    s.until("it is broken", |s| s.shows("1 \u{b7} a.wav, broken"));
    let cue = s.window().rows.all()[0].cue;
    s.key(CTRL, Key::B);
    let problems = s.store().problems(cue).to_vec();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let reason = {
        let label = openlab_app::ui::warnings::labeler(s.store());
        strings::problem(&problems[0], "audio", &label)
    };
    assert!(reason.contains("Patch 1"), "{reason}");
    assert!(s.shows(&reason), "{reason}");
    assert!(!s.shows(strings::FOOTER_ALARM));
    s.add_waits(&[30.0]);
    let first = s.row("1 \u{b7} a.wav").center();
    s.click_at(first, NONE);
    s.settle();
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} a.wav"));
    // GO plays nothing and moves on to the next cue.
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(s.store().state(cue).state, WireCueState::Broken);
    assert!(!s.store().is_playing());
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert!(s.store().is_playing());
    assert!(s.shows("2 \u{b7} cue 2, playing"));
    assert!(!s.shows(strings::FOOTER_ALARM));
}

#[test]
fn a_killed_app_leaves_the_show_playing_and_the_next_one_takes_it_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.ends_with_app = false;
    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert!(s.store().is_playing());
    let pid = read_info(&launch.info_path()).unwrap().pid;
    let dir = s.killed();

    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    s.until("the show", |s| !s.h.state().windows().is_empty());
    assert_eq!(read_info(&launch.info_path()).unwrap().pid, pid);
    s.advance(1.0);
    assert!(s.store().is_playing());
    assert!(s.store().progress[&cue_id(1)].elapsed > 1.5);
    assert!(s.shows("cue 1, playing"));
}

/// App and engine both gone, as after a power cut: the saved file is asked about, and its
/// autosave has what was not saved.
#[test]
fn what_was_not_saved_is_recovered_from_the_autosave() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.ends_with_app = false;
    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.add_waits(&[1.0]);
    // Past the autosave's interval.
    for _ in 0..4 {
        s.advance(10.0);
    }
    let pid = read_info(&launch.info_path()).unwrap().pid;
    let dir = s.killed();
    SystemProcesses::new(launch.clone()).end(pid);

    let mut s = Screen::starting(launch, Look::default(), dir);
    s.until("the offer", |s| s.shows(strings::RECOVER_TEXT));
    s.click(strings::OK);
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::O);
    s.until("the question", |s| s.shows(strings::RECOVERY_TITLE));
    s.click(strings::RECOVERY_RESTORE);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    assert_eq!(s.row_names(), ["1 \u{b7} cue 1"]);
}

#[test]
fn closing_the_app_asks_while_cues_play_and_about_unsaved_changes() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.key(CTRL, Key::Q);
    assert!(s.shows(strings::QUIT_PLAYING));
    s.click(strings::CANCEL);
    assert!(s.store().is_playing());
    assert!(!s.h.state().has_ended());
    s.key(CTRL, Key::Q);
    s.click(strings::STOP_AND_CLOSE);
    s.until("asked about the changes", |s| {
        s.shows(strings::UNSAVED_TEXT)
    });
    s.click(strings::DONT_SAVE);
    s.until("the app has ended", |s| s.h.state().has_ended());
}

/// A saved workspace with a name still being typed in the list when the app is quit, on an engine
/// slow to answer: the typing ends, and the quit waits for the engine to take the change, which is
/// then asked about as any unsaved change is, not lost to a quit that went on first.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn quitting_while_typing_in_a_saved_workspace_asks_about_the_typed_change() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| {
        file.exists() && !s.store().document.dirty
    });
    s.double_click_at(s.cell("1 \u{b7} cue 1", Field::Name));
    assert!(s.window().editing.is_some());
    s.key_down(CTRL, Key::A, false);
    s.type_text("Finale");
    let paused = s.pause_engine();
    s.key_unanswered(CTRL, Key::Q);
    s.frame();
    assert!(!s.h.state().has_ended(), "the app quit without asking");
    drop(paused);
    s.until("asked about the change", |s| {
        s.shows(strings::UNSAVED_TEXT) || s.h.state().has_ended()
    });
    assert!(!s.h.state().has_ended(), "the app quit without asking");
    s.click(strings::SAVE);
    s.until("the app has ended", |s| s.h.state().has_ended());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Finale"), "the typed name is saved");
}

/// The quit question puts Cancel first and so has no default, as NSAlert's on the macOS app: a
/// stray Return during a show leaves the question up and the cues playing; Esc puts it away
/// without quitting.
#[test]
fn return_at_the_quit_question_keeps_cues_playing_and_esc_puts_it_away() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.key(CTRL, Key::Q);
    assert!(s.shows(strings::QUIT_PLAYING));
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(s.shows(strings::QUIT_PLAYING));
    assert!(s.store().is_playing());
    assert!(!s.h.state().has_ended());
    s.key(NONE, Key::Escape);
    assert!(!s.shows(strings::QUIT_PLAYING));
    assert!(!s.h.state().has_ended());
}

#[test]
fn active_cues_warnings_the_log_and_the_lists_are_shown() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    // The sidebar starts hidden, as on the Mac: the footer's button shows it.
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(&strings::active_count_tab(1));
    assert!(s.shows(strings::PANIC_CUE));
    s.click(&format!("{}: 1 \u{b7} cue 1", strings::PAUSE));
    s.settle();
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Paused);
    s.click(&format!("{}: 1 \u{b7} cue 1", strings::PANIC_CUE));
    s.advance(10.0);
    assert!(!s.store().is_playing());
    s.until("none is left", |s| s.shows(strings::NO_ACTIVE_CUES));

    s.click(&strings::lists_tab(1));
    s.click(strings::NEW_LIST);
    s.settle();
    s.until("a second list", |s| {
        s.store().workspace().cue_lists.len() == 2
    });
    assert!(s.window().list != s.store().workspace().cue_lists[0].id);
    s.menu(strings::menu::WINDOW, strings::menu::STATUS);
    s.until("the status window", |s| s.window().warnings_open);
    s.click(strings::STATUS_LOGS);
    s.settle();
    assert!(!s.shows(strings::LOG_EMPTY));
}

/// Runs a self-check beside the app until it ends, device time moving on as a device's would.
/// The harness takes the window's picture the check asks for, as the system does.
fn self_check(s: &mut Screen, folder: &std::path::Path) -> Result<String, String> {
    use openlab_app::ui::self_check::{Outcome, SelfCheck};
    let outcome: Outcome = std::sync::Arc::default();
    let mut check = SelfCheck::new(folder.to_owned(), outcome);
    s.until("the self-check ends", |s| {
        let ctx = s.h.ctx.clone();
        check.step(s.h.state_mut(), &ctx);
        s.frame();
        if s.h.state().client.is_connected() && !s.h.state().has_ended() {
            s.advance(0.1);
        }
        check.outcome().is_some()
    });
    check.outcome().unwrap()
}

#[test]
fn the_installed_app_checks_itself_makes_a_workspace_plays_a_sound_pictures_its_window_and_quits() {
    use openlab_app::ui::self_check::{PICTURE, REPORT, SCREEN, SOUND, WORKSPACE};
    let mut s = Screen::new();
    let folder = s.dir.path().join("check ünï");
    std::fs::create_dir(&folder).unwrap();
    // The screen's picture is taken: the window need not wait for it.
    std::fs::write(folder.join(SCREEN), b"").unwrap();
    // What the self-check's own dialogs answer (`self_check::picker`).
    s.picks.borrow_mut().push_back(folder.join(WORKSPACE));

    let seen = self_check(&mut s, &folder).unwrap();
    assert!(seen.starts_with("played"), "{seen}");
    s.until("the app has ended", |s| s.h.state().has_ended());
    assert!(folder.join(SOUND).is_file());
    assert!(folder.join(WORKSPACE).is_file(), "it was saved");
    let report = std::fs::read_to_string(folder.join(REPORT)).unwrap();
    assert!(report.starts_with("PASS played"), "{report}");
    let picture = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(folder.join(PICTURE)).unwrap(),
    ))
    .read_info()
    .unwrap();
    assert_eq!((picture.info().width, picture.info().height), (1280, 800));
}

/// An engine still playing a show after its app was killed is not the self-check's to use: it
/// fails at once and leaves the show, its cues and the engine as they were.
#[test]
fn a_self_check_on_an_engine_playing_a_show_fails_and_leaves_the_show_alone() {
    use openlab_app::ui::self_check::{REPORT, SOUND, WORKSPACE};
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.ends_with_app = false;
    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0, 30.0]);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert!(s.store().is_playing());
    let pid = read_info(&launch.info_path()).unwrap().pid;
    let dir = s.killed();

    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    let folder = s.dir.path().join("check");
    std::fs::create_dir(&folder).unwrap();
    s.picks.borrow_mut().push_back(folder.join(WORKSPACE));
    let why = self_check(&mut s, &folder).unwrap_err();
    assert!(why.contains("already has a workspace open"), "{why}");
    assert!(s.h.state().has_ended());
    let report = std::fs::read_to_string(folder.join(REPORT)).unwrap();
    assert!(report.starts_with("FAIL"), "{report}");
    assert!(!folder.join(SOUND).exists() && !folder.join(WORKSPACE).exists());
    let dir = s.killed();

    assert!(SystemProcesses::new(launch.clone()).is_engine(pid));
    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    assert_eq!(read_info(&launch.info_path()).unwrap().pid, pid);
    s.until("the show", |s| !s.h.state().windows().is_empty());
    assert_eq!(s.h.state().windows().len(), 1);
    assert_eq!(s.store().workspace().cue_lists[0].cues.len(), 2);
    s.advance(1.0);
    assert!(s.store().is_playing());
    assert!(s.store().progress[&cue_id(1)].elapsed > 1.5);
}

#[test]
fn a_question_fails_the_self_check_and_ends_the_app() {
    use openlab_app::ui::self_check::REPORT;
    let mut s = Screen::new();
    let folder = s.dir.path().join("check");
    std::fs::create_dir(&folder).unwrap();
    // A workspace that is not there: its failure is a question, which no self-check expects.
    s.hand_over(vec![s.dir.path().join("gone.openlab")]);
    let why = self_check(&mut s, &folder).unwrap_err();
    assert!(why.contains("question"), "{why}");
    assert!(s.h.state().has_ended());
    let report = std::fs::read_to_string(folder.join(REPORT)).unwrap();
    assert!(report.starts_with("FAIL a question was asked"), "{report}");
}

/// The text of a field.
fn field_text(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::TextInput, name);
    node.accesskit_node().value().unwrap_or_default()
}

fn type_in(s: &mut Screen, name: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text(text);
    s.key(NONE, Key::Enter);
    s.settle();
}

#[test]
fn a_fade_cue_takes_a_playing_cues_rate_up_and_the_list_counts_in_seconds_as_they_pass() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 60.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    let tone = s.window().rows.all()[0].cue;
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    s.click("GO");
    s.advance(2.0);
    // Steady at rate 1.
    assert!(s.store().progress[&tone].position.unwrap() > 1.9);
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    s.click("Fade");
    s.settle();
    s.click("Audio FX");
    s.click(strings::FADE_RATE);
    s.settle();
    type_in(&mut s, "Rate to fade to", "2");
    s.click("Curve");
    type_in(&mut s, strings::DURATION, "1");
    // GO is pressed on the Fade as the engine holds it: aimed at the tone, the box ticked, the
    // rate and the time typed.
    let fade = s.window().selection.one().unwrap();
    match &s.store().cue(fade).unwrap().kind {
        openlab_core::CueKind::Fade {
            target,
            rate,
            duration,
            ..
        } => assert_eq!(
            (*target, rate.on, rate.to, *duration),
            (Some(tone), true, 2.0, 1.0)
        ),
        _ => panic!("not a fade"),
    }
    assert_eq!(s.standby().as_deref(), Some(s.row_names()[1].as_str()));
    s.click("GO");
    s.advance(1.5);
    s.advance(1.0);
    s.advance(1.0);
    let rate = s.store().play_rate(tone);
    assert!((rate - 2.0).abs() < 0.1, "{rate}");
    // At rate 2 the file moves two seconds a second.
    let before = s.store().progress[&tone].position.unwrap();
    s.advance(2.0);
    let moved = s.store().progress[&tone].position.unwrap() - before;
    assert!((moved - 4.0).abs() < 0.2, "{moved}");
}

#[test]
fn an_endless_slice_at_rate_two_counts_its_pass_in_seconds_as_they_pass() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 4.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    let tone = s.window().rows.all()[0].cue;
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    s.click("Timing & Loops");
    type_in(&mut s, "Playback rate", "2");
    // A slice mark one second in, its first pass endless.
    let wave = s.h.get_by_role_and_label(Role::Image, "Waveform").rect();
    let x = |t: f32| wave.left() + t / 4.0 * wave.width();
    s.click_at(pos2(x(1.0), wave.center().y + 20.0), NONE);
    s.click("New Slice");
    // The mark is drawn once the engine has taken the edit.
    s.until("the slice", |s| s.shows(strings::SLICES_NOTE));
    // The first slice's count, along the foot of the picture under the slice.
    s.double_click_at(pos2(x(0.5), wave.bottom() - 8.0));
    type_in(&mut s, "Slice count", "inf");
    // A press on a count does not move the cue: it is put in the first slice to play there.
    s.click_at(pos2(x(0.5), wave.center().y + 20.0), NONE);
    s.click("GO");
    for _ in 0..4 {
        s.advance(0.5);
    }
    assert!((s.store().play_rate(tone) - 2.0).abs() < 0.1);
    let cue = s.store().cue(tone).unwrap();
    let progress = &s.store().progress[&tone];
    let (into, length) = openlab_app::ui::cue_list::loop_pass(s.store(), cue, progress)
        .expect("an endless slice has a pass");
    // The slice is one file second: half a second at twice the rate.
    assert!((length - 0.5).abs() < 0.01, "{length}");
    assert!((0.0..=0.5).contains(&into), "{into}");
}

#[test]
fn a_rate_and_keep_pitch_come_back_when_the_workspace_is_saved_and_opened_again() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 2.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    s.click("Timing & Loops");
    type_in(&mut s, "Playback rate", "1.5");
    s.click("Keep pitch");
    s.settle();
    let file = s.dir.path().join("rated.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.open_recent("rated");
    s.until("it is open again", |s| !s.h.state().windows().is_empty());
    s.until("the cue", |s| !s.window().rows.all().is_empty());
    let id = s.window().rows.all()[0].cue;
    match &s.store().cue(id).unwrap().kind {
        CueKind::Audio {
            rate,
            preserve_pitch,
            ..
        } => assert_eq!((*rate, *preserve_pitch), (1.5, true)),
        other => panic!("{other:?}"),
    }
    s.click_at(s.row("1 \u{b7} a.wav").center(), NONE);
    s.settle();
    s.click("Timing & Loops");
    assert_eq!(field_text(&s, "Playback rate"), "1.5");
}

/// The window's parts share its room as the Mac's do: the sidebar starts hidden; shown, it is
/// 280 points wide and stops above the inspector, which spans the window and is 320 points high;
/// as the window grows both keep their size and the list takes the rest.
#[test]
fn the_window_opens_at_the_macs_size_and_its_parts_keep_their_size_as_it_grows() {
    use openlab_app::ui::window::{DEFAULT_SIZE, INSPECTOR_HEIGHT, SIDEBAR_WIDTH};
    let look = Look {
        size: DEFAULT_SIZE.into(),
        ..Look::default()
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[5.0]);
    assert!(!s.shows(strings::NEW_LIST), "the sidebar starts hidden");
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let measure = |s: &Screen| {
        let list = s.at(strings::NEW_LIST);
        let tab = s.at("Basics");
        (list, tab)
    };
    let (new_list, basics) = measure(&s);
    let width = s.h.ctx.content_rect().width();
    let height = s.h.ctx.content_rect().height();
    // The sidebar's New List button stands in its bottom-left corner, above the inspector.
    assert!(
        (width - new_list.left() - SIDEBAR_WIDTH).abs() < 16.0,
        "{new_list:?}"
    );
    assert!(
        new_list.bottom() < basics.top(),
        "the sidebar stops above the inspector"
    );
    // The inspector's tabs are its top row.
    let inspector_top = basics.top();
    let footer = height - s.at(&strings::cue_count(1, 1)).top();
    let inspector = height - footer - inspector_top;
    assert!(
        (inspector - INSPECTOR_HEIGHT).abs() < 12.0,
        "inspector {inspector}"
    );

    s.h.set_size(eframe::egui::vec2(1920.0, 1108.0));
    s.frame();
    s.frame();
    let (grown_list, grown_basics) = measure(&s);
    let grown_width = s.h.ctx.content_rect().width();
    let grown_height = s.h.ctx.content_rect().height();
    assert!(
        ((grown_width - grown_list.left()) - (width - new_list.left())).abs() < 1.0,
        "the sidebar keeps its width"
    );
    assert!(
        ((grown_height - grown_basics.top()) - (height - basics.top())).abs() < 1.0,
        "the inspector keeps its height"
    );
}

/// The inspector's height: from its tab row, which is its top row, to the footer.
fn inspector_height(s: &Screen) -> f32 {
    let footer_top = s.at(&strings::cue_count(1, 1)).top();
    footer_top - s.at("Basics").top()
}

fn workspace_at(size: eframe::egui::Vec2) -> Screen {
    let look = Look {
        size: size.into(),
        ..Look::default()
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    s
}

fn resize(s: &mut Screen, size: eframe::egui::Vec2) {
    s.h.set_size(size);
    s.frame();
    s.frame();
}

/// As the Mac's soft height: a window made too short for the inspector squeezes it, and grown
/// again it is 320 points high once more, not the squeezed height.
#[test]
fn a_squeezed_inspector_takes_its_height_back_when_the_window_grows() {
    use openlab_app::ui::window::{DEFAULT_SIZE, INSPECTOR_HEIGHT, MIN_SIZE};
    let mut s = workspace_at(DEFAULT_SIZE);
    s.add_waits(&[5.0]);
    let first = inspector_height(&s);
    assert!((first - INSPECTOR_HEIGHT).abs() < 12.0, "inspector {first}");

    resize(&mut s, MIN_SIZE);
    let squeezed = inspector_height(&s);
    assert!(
        squeezed < first - 20.0,
        "the least window squeezes it: {squeezed}"
    );

    resize(&mut s, DEFAULT_SIZE);
    let grown = inspector_height(&s);
    assert!((grown - first).abs() < 1.0, "back to {first}, is {grown}");
}

/// A dragged divider sets the height the inspector asks for: squeezed and grown again, the window
/// gives it that height back.
#[test]
fn a_dragged_inspector_height_is_kept_through_a_squeeze() {
    use openlab_app::ui::window::{DEFAULT_SIZE, MIN_SIZE};
    let mut s = workspace_at(DEFAULT_SIZE);
    s.add_waits(&[5.0]);
    let first = inspector_height(&s);
    // The divider is the panel's top edge, its height over the 36-point footer.
    let edge = s.h.ctx.content_rect().height() - 36.0 - openlab_app::ui::window::INSPECTOR_HEIGHT;
    let x = s.h.ctx.content_rect().center().x;
    s.drag(
        eframe::egui::pos2(x, edge),
        eframe::egui::pos2(x, edge - 60.0),
    );
    s.frame();
    let dragged = inspector_height(&s);
    assert!(
        (dragged - first - 60.0).abs() < 6.0,
        "dragged to {dragged} from {first}"
    );

    resize(&mut s, MIN_SIZE);
    resize(&mut s, DEFAULT_SIZE);
    let grown = inspector_height(&s);
    assert!((grown - dragged).abs() < 1.0, "kept {dragged}, is {grown}");
}

/// A list made shorter keeps its selected row in view, as the Mac's does: the window shrunk to
/// its least, the row chosen low in the list is still drawn whole above the inspector.
#[test]
fn a_window_made_shorter_keeps_the_selected_row_in_view() {
    use openlab_app::ui::window::{DEFAULT_SIZE, MIN_SIZE};
    let mut s = workspace_at(DEFAULT_SIZE);
    s.add_waits(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    let names = s.row_names();
    let chosen = names[5].clone();
    let at = s.row(&chosen).center();
    s.click_at(at, eframe::egui::Modifiers::NONE);
    assert_eq!(s.selected(), vec![chosen.clone()]);
    let first_row = s.row(&names[0]);

    resize(&mut s, MIN_SIZE);
    let row = s.row(&chosen);
    let inspector_top = s.at("Basics").top();
    assert!(
        row.top() >= first_row.top() - 0.5,
        "under the header: {row:?}"
    );
    assert!(
        row.bottom() <= inspector_top,
        "above the inspector: {row:?} {inspector_top}"
    );

    // Made taller again the list stays where it is: only a shrink moves it.
    let before = s.window().scrolled;
    resize(&mut s, DEFAULT_SIZE);
    assert!((s.window().scrolled - before).abs() < 0.5 || s.window().scrolled < before);
}

/// The cue toolbar runs from the GO button's left edge to the GO area's right edge, so beside an
/// open sidebar it ends where the GO area does, and its buttons grow to share the row, as QLab's
/// and the Mac's do: at the least, a middle and a wide window, the sidebar closed and open.
#[test]
fn the_cue_toolbar_fills_its_row_from_go_to_the_notes_field() {
    use openlab_app::ui::actions::Action;
    use openlab_app::ui::window::{DEFAULT_SIZE, MENU_BAR};
    let mut s = workspace_at(DEFAULT_SIZE);
    assert!(s.shows(strings::NOTHING_STANDING_BY));
    let (first, last) = (strings::kind("group"), strings::kind("memo"));
    for sidebar in [false, true] {
        if sidebar {
            s.click(strings::action(Action::ToggleSidebar));
            assert!(s.shows(strings::NEW_LIST), "the sidebar is open");
        }
        for width in [800.0, 1040.0, 1880.0] {
            resize(&mut s, eframe::egui::vec2(width, 800.0 + MENU_BAR));
            let what = format!("{width}, sidebar {sidebar}");
            let go = s.at(strings::action(Action::Go));
            // The standing-by box is as wide as the notes box under it.
            let field = s.at(strings::NOTHING_STANDING_BY);
            let (group, memo) = (all_at(&s, first)[0], all_at(&s, last)[0]);
            assert!((group.left() - go.left()).abs() < 0.5, "{what}: {group:?}");
            assert!(
                (memo.right() - field.right()).abs() < 0.5,
                "{what}: {memo:?} {field:?}"
            );
            if sidebar {
                let side = s.at(strings::NEW_LIST);
                assert!(memo.right() < side.left(), "{what}: beside the sidebar");
            }
            if width > 1800.0 {
                assert!(memo.width() > 60.0, "{what}: the buttons grow {memo:?}");
                assert!(group.width() > 60.0, "{what}: the buttons grow {group:?}");
            }
        }
    }
}

fn key_of(s: &Screen) -> openlab_app::client::DocKey {
    s.window().key
}

/// Every place a name is drawn, top to bottom.
fn all_at(s: &Screen, name: &str) -> Vec<eframe::egui::Rect> {
    let mut found: Vec<_> = s.h.query_all_by_label(name).map(|n| n.rect()).collect();
    found.sort_by(|a, b| a.top().total_cmp(&b.top()));
    found
}

/// The footer's GO-area button hides the GO area and the cue toolbar with it, Ctrl+K shows the
/// toolbox at the list's left, and both are kept with the show: opened again, it looks as left.
#[test]
fn the_go_area_and_the_toolbox_hide_and_show_and_are_kept_with_the_show() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    let audio = strings::kind("audio");
    assert!(s.shows(strings::NOTHING_STANDING_BY));
    assert_eq!(all_at(&s, audio).len(), 1, "the cue toolbar, no toolbox");

    // Kept with a saved show: what is shown is remembered for its file.
    let file = s.dir.path().join("kept.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    let saved = s.store().document.path.clone().unwrap();
    let folder = saved.rsplit_once(['/', '\\']).unwrap().0.to_owned();
    s.click(strings::action(Action::ToggleMasthead));
    assert!(
        !s.shows(strings::NOTHING_STANDING_BY),
        "the GO area is hidden"
    );
    assert!(all_at(&s, audio).is_empty(), "the cue toolbar goes with it");

    s.key(CTRL, Key::K);
    let toolbox = all_at(&s, audio);
    assert_eq!(toolbox.len(), 1, "the toolbox");
    assert!(
        toolbox[0].left() < 20.0,
        "at the window's left: {:?}",
        toolbox[0]
    );

    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    // Listed by its name, over the folder it is in.
    assert!(s.shows(&folder), "{folder}");
    assert!(!s.shows(strings::LAUNCHER_NO_RECENT));
    s.open_recent("kept");
    s.until("it is open again", |s| !s.h.state().windows().is_empty());
    s.settle();
    assert!(!s.shows(strings::NOTHING_STANDING_BY), "still no GO area");
    assert_eq!(all_at(&s, audio).len(), 1, "still the toolbox");

    // Shown again, the GO area brings the cue toolbar back.
    s.click(strings::action(Action::ToggleMasthead));
    assert!(s.shows(strings::NOTHING_STANDING_BY));
    assert_eq!(
        all_at(&s, audio).len(),
        2,
        "the cue toolbar and the toolbox"
    );
    s.key(CTRL, Key::K);
    assert_eq!(all_at(&s, audio).len(), 1, "Ctrl+K hides the toolbox");
}

/// A double click on one of the toolbox's types adds a cue of it after the selection.
#[test]
fn a_double_click_in_the_toolbox_adds_that_cue() {
    let mut s = Screen::workspace();
    s.key(CTRL, Key::K);
    let audio = strings::kind("audio");
    let at = *all_at(&s, audio).last().unwrap();
    s.double_click_at(at.center());
    s.until("an audio cue", |s| s.row_names().len() == 1);
    assert_eq!(s.selected().len(), 1);
    // Show Mode adds nothing.
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.double_click_at(at.center());
    s.settle();
    assert_eq!(s.row_names().len(), 1);
}

/// The sidebar's transport buttons pause, resume and panic every cue; its Cue Lists tab opens a
/// list to show its cues, and a click on one selects it in the list.
#[test]
fn the_sidebars_transport_buttons_and_its_list_of_cues_act_on_the_workspace() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let resume = strings::action(Action::ResumeAll);
    let pause = strings::action(Action::PauseAll);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    s.click(pause);
    s.until("paused", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Paused
    });
    s.click(resume);
    s.until("running", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    // With nothing held, Resume All does nothing.
    s.click(resume);
    s.settle();
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    s.click(strings::PANIC_ALL);
    s.advance(10.0);
    assert!(!s.store().is_playing());

    let list = s.store().workspace().cue_lists[0].name.clone();
    // The first cue: the second stands by, so the GO area shows its name too.
    let first = s.window().rows.all()[0].cue;
    let title = openlab_app::cues::title(s.store(), s.store().cue(first).unwrap());
    assert_eq!(
        all_at(&s, &title).len(),
        1,
        "the list is closed in the sidebar"
    );
    let before = all_at(&s, &title).len();
    s.click(&strings::sidebar_open_list(&list));
    let rows = all_at(&s, &title);
    assert_eq!(rows.len(), before + 1, "its cues are shown under it");
    // The sidebar is the window's right part.
    let in_sidebar = rows
        .into_iter()
        .find(|r| r.left() > 900.0 && r.height() > 15.0)
        .unwrap();
    s.click_at(in_sidebar.center(), NONE);
    s.settle();
    assert_eq!(s.selected(), std::slice::from_ref(&title));
    let before = all_at(&s, &title).len();
    s.click(&strings::sidebar_open_list(&list));
    assert_eq!(all_at(&s, &title).len(), before - 1, "closed again");
}

/// Open in New Window shows the list in a window of its own, with its own selection: a click
/// there moves the list's playhead, a shift-click widens only that window's selection, and with
/// the playhead locked to the selection each window's selection follows the playhead as it moves
/// (a choice in the other window, a GO). Closing the list closes it.
#[test]
fn a_list_opened_in_a_new_window_keeps_its_own_selection_and_follows_the_playhead() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0, 5.0]);
    let ids: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let title = |s: &Screen, id| openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    let names: Vec<String> = ids.iter().map(|id| title(&s, *id)).collect();
    s.click_at(s.row(&names[0]).center(), NONE);
    s.settle();
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
    let list = s.store().workspace().cue_lists[0].name.clone();
    let name =
        s.h.state()
            .client
            .doc(key_of(&s))
            .unwrap()
            .name()
            .to_owned();
    assert!(s.shows(&strings::list_window_title(&name, &list, false)));
    assert!(
        s.window().list_windows[0].selection().is_empty(),
        "it opens with nothing chosen"
    );
    let in_window = |s: &Screen, i: usize| {
        let rows = all_at(s, &names[i]);
        assert_eq!(rows.len(), 2, "the list is in both windows");
        rows[1].center()
    };
    s.click_at(in_window(&s, 1), NONE);
    s.settle();
    s.click_at(in_window(&s, 2), SHIFT);
    s.until("the playhead", |s| {
        s.store().playhead(s.window().list) == Some(ids[2])
    });
    s.settle();
    let theirs = s.window().list_windows[0].selection();
    assert!(theirs.contains(ids[1]) && theirs.contains(ids[2]));
    assert_eq!(
        s.selected(),
        [names[2].clone()],
        "the workspace window follows"
    );

    // A choice in the workspace window, at the row's left, which the list window does not cover.
    let main_one = all_at(&s, &names[0])[0];
    s.click_at(pos2(main_one.left() + 100.0, main_one.center().y), NONE);
    s.until("the playhead", |s| {
        s.store().playhead(s.window().list) == Some(ids[0])
    });
    s.settle();
    let theirs = s.window().list_windows[0].selection();
    assert!(
        theirs.contains(ids[0]) && !theirs.contains(ids[1]),
        "the list window follows"
    );
    // A GO moves the playhead on, and both windows' selections with it.
    s.key(NONE, Key::Space);
    s.until("the playhead", |s| {
        s.store().playhead(s.window().list) == Some(ids[1])
    });
    s.settle();
    assert!(s.window().list_windows[0].selection().contains(ids[1]));
    assert_eq!(s.selected(), [names[1].clone()]);
    // In Show Mode its title says so.
    s.click(strings::action(Action::ShowMode));
    let shown = strings::list_window_title(&name, &list, true);
    s.until("the title says Show Mode", |s| s.shows(&shown));
    assert!(s.shows(strings::LIST_WINDOW_SHOW_MODE));
    s.click(strings::action(Action::EditMode));
    s.until("Edit Mode", |s| !s.store().document.show_mode);

    // Deleting the list it shows closes it.
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    let key = s.window().key;
    let id = s.store().workspace().cue_lists[0].id;
    let client = &mut s.h.state_mut().client;
    client.edit(
        key,
        Command::AddCueList {
            index: 1,
            id: other,
            name: "Other".into(),
        },
        None,
    );
    s.settle();
    let client = &mut s.h.state_mut().client;
    client.edit(key, Command::RemoveCueList { id }, None);
    s.until("the list is gone", |s| {
        s.store().workspace().cue_lists.len() == 1
    });
    s.until("its window closes", |s| s.window().list_windows.is_empty());
}

/// Copying media into the show folder on demand ends with a line in the footer saying how many
/// were copied.
#[test]
fn a_copy_into_the_show_folder_is_reported_in_the_footer() {
    let mut s = Screen::workspace();
    let outside = s.dir.path().join("elsewhere");
    std::fs::create_dir(&outside).unwrap();
    let file = outside.join("storm.wav");
    wav(&file, 1.0);
    s.drop_files(std::slice::from_ref(&file));
    s.until("the length", |s| s.store().durations.len() == 1);
    let show = s.dir.path().join("show");
    std::fs::create_dir(&show).unwrap();
    s.picks.borrow_mut().push_back(show.join("show.openlab"));
    s.key(CTRL | SHIFT, Key::S);
    s.until("the save", |s| s.store().document.path.is_some());
    s.menu_path(&[
        strings::menu::FILE,
        strings::menu::SHOW_FILES,
        strings::menu::COPY_MEDIA,
    ]);
    s.until("the notice", |s| s.shows(&strings::copy_notice(1, 0, 0)));
}

/// The top-to-bottom places of a menu's items once it is open, each with whether it is on; the
/// menu is closed again.
fn menu_items(s: &mut Screen, menu: &str, items: &[&str]) -> Vec<(f32, bool)> {
    let bar = s.at(menu);
    s.click(menu);
    let found = items
        .iter()
        .map(|item| {
            let node =
                s.h.query_all_by_label_contains(item)
                    .find(|n| {
                        let r = n.rect();
                        r.top() >= bar.bottom() && r.left() >= bar.left() - 2.0
                    })
                    .unwrap_or_else(|| panic!("{menu} has no {item}"));
            (node.rect().top(), !node.accesskit_node().is_disabled())
        })
        .collect();
    s.click(menu);
    found
}

#[test]
fn the_menu_bar_has_the_macs_menus_and_their_items_in_its_order() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let tops = [
        m::FILE,
        m::EDIT,
        m::CUES,
        m::TOOLS,
        m::VIEW,
        m::WINDOW,
        m::HELP,
    ];
    let lefts: Vec<f32> = tops.iter().map(|t| s.at(t).left()).collect();
    assert!(lefts.windows(2).all(|w| w[0] < w[1]), "{lefts:?}");
    assert!(!s.shows("Transport"), "the Mac's bar has no Transport menu");
    let kinds: Vec<String> = openlab_app::ui::actions::toolbox(&[])
        .into_iter()
        .map(m::new_cue)
        .collect();
    let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
    let menus: [(&str, Vec<&str>); 7] = [
        (
            m::FILE,
            vec![
                m::NEW,
                m::NEW_FROM_QLAB,
                m::OPEN,
                m::OPEN_RECENT,
                m::RECOVER,
                m::CLOSE,
                m::CLOSE_ALL,
                m::SAVE,
                m::SAVE_AS,
                m::SHOW_FILES,
                m::WORKSPACE_SETTINGS,
                m::PREFERENCES,
                m::EXIT,
            ],
        ),
        (
            m::EDIT,
            vec![
                "Undo",
                "Redo",
                m::CUT,
                m::COPY,
                m::PASTE,
                m::PASTE_PROPERTIES,
                m::DELETE,
                m::SELECT_ALL,
                m::FIND,
            ],
        ),
        (m::CUES, kinds),
        (
            m::TOOLS,
            vec![
                m::LOAD_TO_TIME,
                m::RENUMBER,
                m::DELETE_NUMBERS,
                m::JUMP_TO_TARGETS,
                m::FIND_MISSING,
            ],
        ),
        (
            m::VIEW,
            vec![
                m::ENTER_FULL_SCREEN,
                m::INSPECTOR,
                m::CUE_TOOLBAR,
                m::GO_AREA,
                m::TOOLBOX,
                m::SIDEBAR,
                m::SIDEBAR_TAB,
                m::WARNINGS,
                m::SELECT_CUE,
                m::SELECT_NEXT,
                m::SELECT_PREVIOUS,
                m::NEXT_TAB,
                m::PREVIOUS_TAB,
                m::PLAYHEAD_NEXT,
                m::PLAYHEAD_PREVIOUS,
                m::MOVE_DOWN,
                m::MOVE_UP,
                m::EDIT_MODE,
                m::SHOW_MODE,
            ],
        ),
        (
            m::WINDOW,
            vec![
                m::MINIMIZE,
                m::ZOOM,
                m::LAUNCHER,
                m::STATUS,
                m::OVERRIDES,
                m::BRING_ALL,
            ],
        ),
        (m::HELP, vec![m::ABOUT]),
    ];
    for (menu, items) in &menus {
        let found = menu_items(&mut s, menu, items);
        let places: Vec<f32> = found.iter().map(|f| f.0).collect();
        assert!(places.windows(2).all(|w| w[0] < w[1]), "{menu}: {places:?}");
    }
}

#[test]
fn menu_items_are_off_where_the_mac_turns_them_off() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let on = |s: &mut Screen, menu: &str, item: &str| menu_items(s, menu, &[item])[0].1;
    // Nothing chosen: what acts on the chosen cues waits; pasting does not.
    assert!(!on(&mut s, m::EDIT, m::CUT));
    assert!(!on(&mut s, m::EDIT, m::DELETE));
    assert!(!on(&mut s, m::TOOLS, m::RENUMBER));
    assert!(!on(&mut s, m::VIEW, m::MOVE_UP));
    assert!(!on(&mut s, m::EDIT, "Undo"));
    assert!(on(&mut s, m::EDIT, m::PASTE));
    s.add_waits(&[30.0, 30.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    assert!(on(&mut s, m::EDIT, m::CUT));
    assert!(on(&mut s, m::TOOLS, m::RENUMBER));
    assert!(on(&mut s, m::VIEW, m::MOVE_UP));
    assert!(on(&mut s, m::EDIT, "Undo"));
    // In Edit Mode: Edit Mode is where it is, Show Mode is offered.
    assert!(!on(&mut s, m::VIEW, m::EDIT_MODE));
    assert!(on(&mut s, m::VIEW, m::SHOW_MODE));
    assert!(on(&mut s, m::CUES, &m::new_cue("audio")));
    assert!(on(&mut s, m::VIEW, m::INSPECTOR));
    s.key(CTRL | SHIFT, Key::CloseBracket);
    assert!(s.h.state().client.docs()[0].show_mode());
    // In Show Mode the editing items, and the toolbar's, the inspector's and the toolbox's, wait.
    assert!(on(&mut s, m::VIEW, m::EDIT_MODE));
    assert!(!on(&mut s, m::VIEW, m::SHOW_MODE));
    assert!(!on(&mut s, m::CUES, &m::new_cue("audio")));
    assert!(!on(&mut s, m::VIEW, m::INSPECTOR));
    assert!(!on(&mut s, m::VIEW, m::TOOLBOX));
    assert!(!on(&mut s, m::TOOLS, m::LOAD_TO_TIME));
    assert!(!on(&mut s, m::TOOLS, m::FIND_MISSING));
    assert!(!on(&mut s, m::EDIT, m::PASTE));
    // The GO area, the sidebar, the status and the settings stay.
    assert!(on(&mut s, m::VIEW, m::GO_AREA));
    assert!(on(&mut s, m::WINDOW, m::STATUS));
    assert!(on(&mut s, m::FILE, m::WORKSPACE_SETTINGS));
}

#[test]
fn the_window_and_view_menus_act_on_the_window_and_the_settings_menu_opens_a_page() {
    use eframe::egui::ViewportCommand;
    use openlab_app::ui::settings::{Category, Page};
    use openlab_app::ui::window::SidebarTab;
    use strings::menu as m;
    let mut s = Screen::workspace();
    let asked = |s: &Screen, wanted: &ViewportCommand| s.commands.iter().any(|c| c == wanted);
    s.menu(m::WINDOW, m::MINIMIZE);
    assert!(asked(&s, &ViewportCommand::Minimized(true)));
    s.menu(m::WINDOW, m::ZOOM);
    assert!(asked(&s, &ViewportCommand::Maximized(true)));
    s.menu(m::VIEW, m::ENTER_FULL_SCREEN);
    assert!(asked(&s, &ViewportCommand::Fullscreen(true)));
    s.key(CTRL | SHIFT, Key::F);
    assert_eq!(
        s.commands
            .iter()
            .filter(|c| matches!(c, ViewportCommand::Fullscreen(true)))
            .count(),
        2,
        "the key is the item's"
    );

    // Workspace Settings lists each category's pages: the page chosen is the window's page.
    assert!(!s.window().settings_open);
    s.menu_path(&[
        m::FILE,
        m::WORKSPACE_SETTINGS,
        Category::Controls.name(),
        Page::Keys.name(),
    ]);
    assert!(s.window().settings_open);
    assert_eq!(s.window().settings_page, Page::Keys);

    // The sidebar's other tab, shown if it was hidden, with the key beside the item.
    assert!(!s.window().layout.sidebar);
    s.key(CTRL | SHIFT, Key::L);
    assert!(s.window().layout.sidebar);
    assert_eq!(s.window().sidebar_tab, SidebarTab::Active);
    s.menu(m::VIEW, m::SIDEBAR_TAB);
    assert_eq!(s.window().sidebar_tab, SidebarTab::Lists);
}

#[test]
fn the_launcher_is_a_window_of_its_own_size_that_opens_beside_the_workspaces_and_goes_when_one_opens()
 {
    use eframe::egui::ViewportCommand;
    use openlab_app::ui::window::{DEFAULT_SIZE, LAUNCHER_LEAST, LAUNCHER_SIZE, MIN_SIZE};
    use strings::menu as m;
    let mut s = Screen::new();
    // The window starts as the launcher's, so nothing asks for another size.
    assert!(
        s.commands
            .iter()
            .all(|c| !matches!(c, ViewportCommand::InnerSize(_)))
    );
    s.click(strings::LAUNCH_NEW);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    // A workspace makes it a workspace's window, at the workspace's size and least.
    assert!(
        s.commands
            .contains(&ViewportCommand::InnerSize(DEFAULT_SIZE))
    );
    assert!(
        s.commands
            .contains(&ViewportCommand::MinInnerSize(MIN_SIZE))
    );

    // Closed, it is the launcher's again.
    let file = s.dir.path().join("beside.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    assert!(
        s.commands
            .contains(&ViewportCommand::InnerSize(LAUNCHER_SIZE))
    );
    assert!(
        s.commands
            .contains(&ViewportCommand::MinInnerSize(LAUNCHER_LEAST))
    );

    // The launcher asked for beside a workspace comes up without taking it away, and goes when
    // another workspace opens from it.
    s.open_recent("beside");
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    assert!(!s.shows(strings::LAUNCHER_RECENT));
    s.menu(m::WINDOW, m::LAUNCHER);
    s.until("the launcher", |s| s.shows(strings::LAUNCHER_RECENT));
    assert_eq!(s.h.state().windows().len(), 1);
    s.click(strings::LAUNCH_NEW);
    s.until("a second workspace", |s| s.h.state().windows().len() == 2);
    assert!(!s.shows(strings::LAUNCHER_RECENT));
}

/// The recent workspaces: the first is selected, a click selects another, the arrows move the
/// selection, Return and a double click open it, and the row's menu forgets that one.
#[test]
fn the_launchers_recent_selection_opens_with_return_and_a_double_click_and_one_is_forgotten() {
    let mut s = Screen::new();
    let mut files = Vec::new();
    for name in ["alpha", "beta", "gamma"] {
        s.click(strings::LAUNCH_NEW);
        s.until("the workspace", |s| !s.h.state().windows().is_empty());
        let file = s.dir.path().join(format!("{name}.openlab"));
        s.picks.borrow_mut().push_back(file.clone());
        s.key(CTRL, Key::S);
        s.until("it is saved", |s| s.store().document.path.is_some());
        s.key(CTRL, Key::W);
        s.until("the launcher", |s| s.h.state().windows().is_empty());
        files.push(file);
    }
    let selected = |s: &Screen| -> Vec<String> {
        ["alpha", "beta", "gamma"]
            .into_iter()
            .filter(|n| {
                s.h.query_all_by_label(n).any(|node| {
                    node.accesskit_node().toggled() == Some(eframe::egui::accesskit::Toggled::True)
                })
            })
            .map(str::to_owned)
            .collect()
    };
    // The newest comes first and is the selected one.
    assert!(s.at("gamma").top() < s.at("beta").top());
    assert!(s.at("beta").top() < s.at("alpha").top());
    assert_eq!(selected(&s), ["gamma"]);
    // A click selects and opens nothing; the arrows move it.
    s.click("alpha");
    assert_eq!(selected(&s), ["alpha"]);
    assert!(s.h.state().windows().is_empty());
    s.key(NONE, Key::ArrowUp);
    assert_eq!(selected(&s), ["beta"]);
    // The row's menu forgets that recent workspace and no other.
    let at = s.at("beta").center();
    s.right_click_at(at);
    s.click(strings::LAUNCHER_FORGET);
    s.settle();
    assert!(!s.shows("beta"));
    assert!(s.shows("alpha") && s.shows("gamma"));
    // Return opens the selected one.
    s.click("alpha");
    s.key(NONE, Key::Enter);
    s.until("it opens", |s| !s.h.state().windows().is_empty());
    assert_eq!(
        s.store().document.path.as_deref().map(std::path::Path::new),
        Some(files[0].as_path())
    );
}

/// A recent workspace on a disk that has stopped answering: the launcher keeps drawing while the
/// look at its file hangs, says the file is not reachable once the look runs out of time, and
/// shows it as before when the disk answers after all.
#[test]
fn a_recent_on_a_disk_that_does_not_answer_is_shown_not_reachable_without_holding_the_launcher() {
    let mut s = Screen::new();
    let files = saved_recents(&mut s, &["alpha", "beta"]);
    let folder = files[1].parent().unwrap().to_str().unwrap().to_owned();
    let said = strings::launcher_unreachable(&folder);
    let (release, start) = stalled(&mut s, files[1].clone());
    let at = |s: &mut Screen, seconds: f64| {
        s.h.input_mut().time = Some(start + seconds);
        s.frame();
        s.settle();
    };
    at(&mut s, openlab_app::recent_check::WAIT - 0.1);
    assert!(!s.shows(&said), "said before the look ran out");
    assert!(s.shows("beta") && s.shows("alpha"));
    at(&mut s, openlab_app::recent_check::WAIT + 0.1);
    assert!(s.shows(&said));
    assert!(s.shows("beta"), "the row stays listed");
    // Opened, it is said under the list and the launcher stays (AppController.swift:278-284).
    let notice = strings::launcher_unreachable_notice("beta");
    s.open_recent("beta");
    s.settle();
    assert!(s.shows(&notice));
    assert!(s.h.state().windows().is_empty());
    // The launcher is still drawn and still opens what is there.
    assert!(s.shows("alpha"));
    // The disk answers: the row is as it was, and the notice about the list as it was goes.
    release.send(()).unwrap();
    s.until("the late answer", |s| !s.shows(&said));
    assert!(s.shows("beta"));
    assert!(!s.shows(&notice));
    s.click("alpha");
    s.key(NONE, Key::Enter);
    s.until("it opens", |s| !s.h.state().windows().is_empty());
}

/// Saves a new workspace under each name in the test's folder and closes it, so the launcher
/// lists them; their files.
fn saved_recents(s: &mut Screen, names: &[&str]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for name in names {
        s.click(strings::LAUNCH_NEW);
        s.until("the workspace", |s| !s.h.state().windows().is_empty());
        let file = s.dir.path().join(format!("{name}.openlab"));
        s.picks.borrow_mut().push_back(file.clone());
        s.key(CTRL, Key::S);
        s.until("it is saved", |s| s.store().document.path.is_some());
        s.key(CTRL, Key::W);
        s.until("the launcher", |s| s.h.state().windows().is_empty());
        files.push(file);
    }
    files
}

/// The disk under `file` hangs every look at it until the sender returned is sent to (or
/// dropped); the others are looked at as they are. Returns that sender and the app's clock when
/// the looks were asked for. The others have answered by then: one answering only after the
/// test moves the clock past the wait would be marked not reachable, and its late answer would
/// change the list and take a notice away under the test's next click (a thread's start and a
/// file's look are slow on Windows).
fn stalled(s: &mut Screen, file: PathBuf) -> (std::sync::mpsc::Sender<()>, f64) {
    let others: Vec<String> = openlab_app::prefs::Prefs::load(s.dir.path())
        .recent()
        .iter()
        .filter(|p| std::path::Path::new(p) != file)
        .cloned()
        .collect();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    s.h.state_mut()
        .set_recent_exists(std::sync::Arc::new(move |path: &std::path::Path| {
            if path == file {
                let _ = released.lock().unwrap().recv();
            }
            path.exists()
        }));
    s.frame();
    let asked = s.h.ctx.input(|i| i.time);
    s.until("the other files' looks answer", |s| {
        let app = s.h.state();
        let found = |p: &String| app.recent_reach(p) == openlab_app::recent_check::Reach::Found;
        others.iter().all(found)
    });
    (release, asked)
}

/// The notice about a recent whose disk does not answer offers to forget it: Clear Recent Show
/// takes it off the list, and the notice with it.
#[test]
fn a_recent_whose_disk_does_not_answer_is_cleared_from_its_notice() {
    let mut s = Screen::new();
    let files = saved_recents(&mut s, &["alpha", "beta"]);
    let (_release, start) = stalled(&mut s, files[1].clone());
    s.h.input_mut().time = Some(start + openlab_app::recent_check::WAIT + 0.1);
    s.frame();
    s.settle();
    s.open_recent("beta");
    s.settle();
    let notice = strings::launcher_unreachable_notice("beta");
    assert!(s.shows(&notice));
    s.click(strings::LAUNCHER_FORGET);
    s.settle();
    assert!(!s.shows(&notice));
    assert!(!s.shows("beta"));
    assert!(s.shows("alpha"));
    assert_eq!(
        openlab_app::prefs::Prefs::load(s.dir.path()).recent().len(),
        1
    );
}

/// A recent whose file is gone is not listed; it is kept, and listed again once the file is back
/// (AppController+Lifecycle.swift:425-444).
#[test]
fn a_recent_whose_file_is_gone_is_not_listed_until_it_is_back() {
    let mut s = Screen::new();
    let files = saved_recents(&mut s, &["alpha", "beta"]);
    let kept = std::fs::read(&files[1]).unwrap();
    std::fs::remove_file(&files[1]).unwrap();
    let again = |s: &mut Screen| {
        s.open_recent("alpha");
        s.until("it opens", |s| !s.h.state().windows().is_empty());
        s.key(CTRL, Key::W);
        s.until("the launcher", |s| s.h.state().windows().is_empty());
        s.settle();
    };
    again(&mut s);
    s.until("the gone one is not listed", |s| !s.shows("beta"));
    assert!(s.shows("alpha"));
    assert_eq!(
        openlab_app::prefs::Prefs::load(s.dir.path()).recent().len(),
        2
    );
    std::fs::write(&files[1], kept).unwrap();
    again(&mut s);
    s.until("it is listed again", |s| s.shows("beta"));
}

/// What the list window's row menu and keys do is about its own selection, as the workspace
/// window's are about its own: here the list window has every cue chosen while the workspace
/// window follows only the playhead.
#[test]
fn a_list_windows_row_menu_and_keys_act_on_its_own_selection() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0, 5.0, 5.0]);
    let ids: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let names: Vec<String> = ids
        .iter()
        .map(|id| openlab_app::cues::title(s.store(), s.store().cue(*id).unwrap()))
        .collect();
    s.click_at(s.row(&names[0]).center(), NONE);
    s.settle();
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    let in_window = |s: &Screen, i: usize| all_at(s, &names[i])[1].center();
    s.click_at(in_window(&s, 1), NONE);
    s.settle();
    s.click_at(in_window(&s, 2), SHIFT);
    s.until("the playhead", |s| {
        s.store().playhead(s.window().list) == Some(ids[2])
    });
    s.settle();
    assert_eq!(s.selected(), [names[2].clone()]);

    // Select All, by its key, in the list window: its cues are all chosen, the workspace's not.
    s.key(CTRL, Key::A);
    let theirs = s.window().list_windows[0].selection();
    assert!(ids.iter().all(|id| theirs.contains(*id)));
    assert_eq!(s.selected(), [names[2].clone()], "the workspace window's");

    // Delete, from the row's menu there, takes every chosen cue.
    s.right_click_at(in_window(&s, 3));
    s.click(strings::action(Action::Delete));
    s.until("the cues are gone", |s| s.row_names().is_empty());

    // Clicked in the workspace window, the keys are its own again: Select All there.
    s.add_waits(&[5.0, 5.0]);
    let first = all_at(&s, &names[0])[0];
    s.click_at(pos2(first.left() + 100.0, first.center().y), NONE);
    s.settle();
    s.key(CTRL, Key::A);
    assert_eq!(s.selected().len(), 2);
    assert!(s.window().list_windows[0].selection().len() < 2);
}

/// Three waits with the playhead not locked to the selection, `ours` chosen in the workspace
/// window and `theirs` in a list window, which has the keys. Their ids, top to bottom.
fn chosen_in_both(s: &mut Screen, ours: usize, theirs: usize) -> Vec<openlab_core::CueId> {
    use openlab_app::ui::actions::Action;
    s.add_waits(&[5.0, 5.0, 5.0]);
    let key = s.window().key;
    s.h.state_mut().client.edit_settings(
        key,
        Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::LockPlayhead { value: false },
        },
        None,
    );
    s.settle();
    let ids: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let name =
        |s: &Screen, i: usize| openlab_app::cues::title(s.store(), s.store().cue(ids[i]).unwrap());
    let mine = name(s, ours);
    s.click_at(s.row(&mine).center(), NONE);
    s.settle();
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    let other = name(s, theirs);
    s.click_at(all_at(s, &other)[1].center(), NONE);
    s.settle();
    assert_eq!(s.selected(), [mine], "the workspace window keeps its own");
    let lw = s.window().list_windows[0].selection();
    assert!(lw.contains(ids[theirs]) && lw.len() == 1);
    ids
}

/// Load to Time asked in a list window loads that window's cue, not the workspace window's.
#[test]
fn load_to_time_from_a_list_window_loads_its_own_cue() {
    let mut s = Screen::workspace();
    let ids = chosen_in_both(&mut s, 0, 2);
    s.key(CTRL, Key::T);
    assert!(s.shows(strings::LOAD_TITLE));
    s.type_text("2");
    s.key(NONE, Key::Enter);
    s.until("the list window's cue is loaded", |s| {
        s.store().state(ids[2]).state == WireCueState::Loaded
    });
    assert_eq!(s.store().state(ids[0]).state, WireCueState::Idle);
}

/// Renumber asked in a list window renumbers that window's cues.
#[test]
fn renumber_from_a_list_window_renumbers_its_own_cues() {
    let mut s = Screen::workspace();
    chosen_in_both(&mut s, 0, 2);
    s.key(CTRL, Key::R);
    assert!(s.shows(strings::RENUMBER_TITLE));
    s.key(CTRL, Key::A);
    s.type_text("20");
    s.key(NONE, Key::Enter);
    s.until("the list window's cue is renumbered", |s| {
        s.row_names().iter().any(|r| r == "20 \u{b7} cue 3")
    });
    assert!(s.row_names().iter().any(|r| r == "1 \u{b7} cue 1"));
}

/// Paste Properties asked in a list window pastes onto that window's cues.
#[test]
fn paste_properties_from_a_list_window_pastes_onto_its_own_cues() {
    let mut s = Screen::workspace();
    let ids = chosen_in_both(&mut s, 0, 2);
    // The workspace window copies its cue, then chooses another.
    // At the rows' left, which the list window does not cover.
    let left = |s: &Screen, name: &str| {
        let row = all_at(s, name)[0];
        pos2(row.left() + 100.0, row.center().y)
    };
    s.click_at(left(&s, "1 \u{b7} cue 1"), NONE);
    s.copy();
    s.click_at(left(&s, "2 \u{b7} cue 2"), NONE);
    s.settle();
    assert_eq!(s.selected(), ["2 \u{b7} cue 2"]);
    // Back in the list window, which still has cue 3 chosen.
    s.click_at(all_at(&s, "3 \u{b7} cue 3")[1].center(), NONE);
    s.settle();
    assert!(s.window().list_windows[0].selection().contains(ids[2]));
    s.key(CTRL | SHIFT, Key::V);
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY));
    let basics = s.h.get_by_role_and_label(Role::CheckBox, "Basics").rect();
    s.click_at(basics.center(), NONE);
    s.click(strings::PASTE_APPLY);
    s.until("the list window's cue takes the name", |s| {
        s.row_names().iter().any(|r| r == "3 \u{b7} cue 1")
    });
    assert!(s.row_names().iter().any(|r| r == "2 \u{b7} cue 2"));
}

/// A Video cue with a movie runs on the real stage host: it is added by dropping the movie,
/// GO starts it and the list shows it playing with the time the engine reports (the time
/// itself is painted, not text a test can read), the picture reaches the display (the stage
/// host's frame count is read back), and Esc stops it and takes the picture off. Runs where
/// the stage host is built beside the test engine (the video job); elsewhere, and where the
/// movie's decoder is a virtual machine's hardware, it records a skip.
#[test]
fn a_video_cue_with_a_movie_plays_on_the_stage_host_and_stops() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let dir = tempfile::tempdir().unwrap();
    let movie = dir.path().join("clip.mov");
    if let Err(why) = common::make_movie(&host, &movie, 100, 25) {
        return common::skip(&format!("no test movie here: {why}"));
    }
    match common::decodes_reliably(&host, &movie) {
        Ok(true) => {}
        Ok(false) if !common::stage_required() => {
            return common::skip("the movie decodes in a virtual machine's hardware");
        }
        Ok(false) => {}
        Err(why) => panic!("the decoder test: {why}"),
    }
    let mut launch = common::launch(dir.path());
    launch
        .arguments
        .extend(["--virtual-displays".into(), "V1:1920x1080".into()]);
    let mut s = Screen::starting(launch, Look::default(), dir);
    // A new workspace's output goes on the displays the stage host has listed by then, on none
    // before it has: on a loaded machine it starts after the engine answers.
    s.until("the stage host lists V1", |s| {
        let body = s
            .request(openlab_core::protocol::Request::ListDisplays)
            .unwrap();
        matches!(
            body.data,
            Some(openlab_core::protocol::ResultData::Displays { displays, .. })
                if displays.iter().any(|d| d.id == "V1")
        )
    });
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());

    s.drop_files(&[movie]);
    s.until("the movie's length", |s| s.store().durations.len() == 1);
    let id = s.window().rows.all()[0].cue;
    assert!(matches!(
        s.store().cue(id).unwrap().kind,
        CueKind::Video { .. }
    ));
    assert_eq!(s.row_names(), ["1 \u{b7} clip.mov"]);
    assert_eq!(s.store().state(id).state, WireCueState::Idle);

    s.click("GO");
    s.advance(1.0);
    assert_eq!(s.store().state(id).state, WireCueState::Running);
    assert!(s.store().is_playing());
    assert!(s.shows("1 \u{b7} clip.mov, playing"));
    let left = s.store().progress[&id]
        .remaining
        .expect("a movie has an end");
    assert!(
        s.store().progress[&id].elapsed > 0.5 && left < 3.5,
        "{left}"
    );

    // The picture is on the display: a frame of the movie, about 25 into its second.
    let frame = display_frame(&mut s).expect("the movie is on V1");
    assert!((15..=35).contains(&frame), "{frame}");

    s.key(NONE, Key::Escape);
    s.advance(0.1);
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    assert_eq!(s.store().state(id).state, WireCueState::Idle);
    assert!(!s.store().is_playing());
    assert!(!s.shows("1 \u{b7} clip.mov, playing"));
    assert_eq!(display_frame(&mut s), None, "the picture left V1");
}

/// The frame number the stage host reads off what display V1 shows, if it shows a movie.
fn display_frame(s: &mut Screen) -> Option<u16> {
    let body = s
        .request(openlab_core::protocol::Request::DisplayProbe {
            display: "V1".into(),
            points: vec![[0.5, 0.5]],
        })
        .unwrap();
    match body.data {
        Some(openlab_core::protocol::ResultData::StageProbe { frame, .. }) => frame,
        other => panic!("{other:?}"),
    }
}
