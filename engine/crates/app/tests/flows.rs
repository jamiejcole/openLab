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

use common::{Look, Screen, all_at, cue_id, wav};
use eframe::egui;
use eframe::egui::{Event, Key, Modifiers, Rect, Role, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::cues::Field;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::strings;
use openlab_core::protocol::WireCueState;
use openlab_core::{Command, ContinueMode, CueColor, CueKind, CueProperty, TextRun};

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
    s.until("the cue standing by", |s| {
        s.standby().as_deref() == Some("1 \u{b7} a.wav")
    });

    // The key held down is one GO.
    s.key_down(NONE, Key::Space, false);
    s.key_down(NONE, Key::Space, true);
    s.h.key_up(Key::Space);
    s.advance(1.0);
    assert_eq!(s.store().state(cues[0]).state, WireCueState::Running);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} b.wav"));
    s.until("a second in", |s| {
        (s.store().progress.get(&cues[0])).is_some_and(|p| p.elapsed > 0.5)
    });
    assert!(s.shows("1 \u{b7} a.wav, playing"));
    s.click("GO");
    s.settle();
    s.until("it plays", |s| {
        s.store().state(cues[1]).state == WireCueState::Running
    });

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
    s.until("it plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    s.key(NONE, Key::Escape);
    s.advance(3.0);
    s.click(strings::action(openlab_app::ui::actions::Action::EditMode));
    s.until("Edit Mode", |s| !s.store().document.show_mode);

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
    s.until("it plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    assert_eq!(s.store().state(cue_id(2)).state, WireCueState::Idle);
}

/// Undoing the add of the cue just added selects none, not the cue after it, so the next one
/// added goes to the end of the list; a redone add selects the cue it brings back.
#[test]
fn an_undone_add_leaves_nothing_selected_and_a_redone_one_selects_its_cue() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    s.click(strings::kind("memo"));
    s.until("the memo is selected", |s| {
        s.selected().len() == 1 && !s.selected()[0].contains("cue")
    });
    let added = s.selected();
    let place = |s: &Screen| s.row_names().iter().position(|n| *n == s.selected()[0]);
    assert_eq!(place(&s), Some(1), "after the selected cue");
    s.key(CTRL, Key::Z);
    s.until("the add is undone", |s| s.row_names().len() == 3);
    s.settle();
    assert_eq!(s.selected(), Vec::<String>::new());
    s.key(CTRL | SHIFT, Key::Z);
    s.until("the add is redone", |s| s.row_names().len() == 4);
    s.settle();
    assert_eq!(s.selected(), added);
    s.key(CTRL, Key::Z);
    s.until("undone again", |s| s.row_names().len() == 3);
    s.settle();
    s.click(strings::kind("memo"));
    s.until("added again", |s| s.selected().len() == 1);
    s.settle();
    assert_eq!(place(&s), Some(3), "at the end of the list");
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

/// A nested cue's name is typed where it stands, past its groups' frames, and no row moves.
#[test]
fn a_nested_cues_name_is_typed_where_it_stands() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let (inside, below) = ("1 \u{b7} cue 1", "2 \u{b7} cue 2");
    s.click_at(s.row(inside).center(), NONE);
    s.menu(strings::menu::CUES, "Group");
    s.key(NONE, Key::Escape);
    let place = |s: &Screen| -> f32 {
        let row = s.row(inside);
        // The field is drawn over the row's own words.
        let mut drawn = s.drawn().into_iter().rev();
        let name = drawn.find(|(word, at)| word == "cue 1" && row.contains(at.center()));
        name.expect("the name").1.left()
    };
    s.click_at(s.row(inside).center(), NONE);
    s.settle();
    let (before, under) = (place(&s), s.row(below));
    s.key(NONE, Key::Q);
    assert!(s.window().editing.is_some());
    let typed = place(&s);
    assert!((typed - before).abs() < 1.5, "{typed} for {before}");
    assert_eq!(s.row(below), under);
}

/// The menu of a cue's row: what can be done with it is live and the rest greyed, and its Edit
/// submenu sets the chosen cues, a mark by what they have.
#[test]
fn a_rows_menu_offers_what_can_be_done() {
    let mut s = Screen::workspace();
    let file = sounds(&s, &["tone.wav"], 5.0);
    s.drop_files(&file);
    s.until("its length", |s| !s.store().durations.is_empty());
    s.add_waits(&[1.0]);
    let names = s.row_names();
    let (tone, wait) = (names[0].clone(), names[1].clone());
    let live = |s: &Screen, item: &str| !s.menu_item(item).accesskit_node().is_disabled();
    s.click_at(s.row(&tone).center(), NONE);
    s.settle();
    s.right_click_at(s.row(&tone).center());
    for (item, on) in [
        (strings::ROW_PREVIEW, true),
        (strings::ROW_LOAD, true),
        (strings::ROW_PANIC, false),
        (strings::ROW_MOVE_PLAYHEAD, false),
        (strings::ROW_REVEAL_FILE, true),
        (strings::ROW_OPEN_FILE, true),
        (strings::ROW_FIND_FILE, false),
        ("Paste", false),
        ("Delete", true),
    ] {
        assert_eq!(live(&s, item), on, "{item}");
    }
    // Both cues are given a second colour, then lose it by the switch.
    s.key(NONE, Key::Escape);
    s.key(CTRL, Key::A);
    let seconds = |s: &Screen| -> Vec<CueColor> {
        let ids = s.window().rows.all().iter().map(|r| r.cue);
        ids.map(|id| s.store().cue(id).unwrap().second_color)
            .collect()
    };
    let into = |s: &mut Screen, path: &[&str]| {
        s.right_click_at(s.row(&wait).center());
        s.choose_in_menu(path);
    };
    into(
        &mut s,
        &[
            strings::ROW_EDIT,
            strings::INSPECTOR_COLOUR,
            strings::ROW_SECOND_COLOUR,
            "Navy",
        ],
    );
    assert_eq!(seconds(&s), [CueColor::Navy, CueColor::Navy]);
    into(
        &mut s,
        &[
            strings::ROW_EDIT,
            strings::INSPECTOR_COLOUR,
            strings::ROW_USE_SECOND_COLOUR,
        ],
    );
    assert_eq!(seconds(&s), [CueColor::None, CueColor::None]);
}

/// What the chosen cues have is marked in their row's menu: a tick for all, a dash for some,
/// nothing for none, each said to a screen reader too.
#[test]
fn a_rows_menu_marks_what_all_and_some_of_the_chosen_cues_have() {
    use egui::accesskit::Toggled;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    let into = |s: &mut Screen, path: &[&str]| {
        s.right_click_at(s.row("1 \u{b7} cue 1").center());
        s.choose_in_menu(path);
    };
    into(&mut s, &[strings::ROW_EDIT, strings::FLAGGED]);
    s.key(CTRL, Key::A);
    into(&mut s, &[strings::ROW_EDIT]);
    let armed = s.menu_row(strings::ARMED);
    for (item, points, said) in [
        (strings::ARMED, 3, Some(Toggled::True)),
        (strings::FLAGGED, 2, Some(Toggled::Mixed)),
        ("Auto-follow", 0, Some(Toggled::False)),
        (strings::INSPECTOR_COLOUR, 0, None),
    ] {
        let row = s.menu_row(item);
        assert_eq!(row.mark(), points, "{item}: {row:?}");
        assert!((row.name() - armed.name()).abs() < 1.5, "{item}: {row:?}");
        assert_eq!(row.said, said, "{item}");
    }
    assert_eq!(s.menu_row(strings::ROW_LOAD).fill.a(), 0);
}

/// Left and Right on groups, as AppKit's outline takes them, which the macOS app's list is (measured
/// on one).
#[test]
fn left_and_right_close_and_open_the_selected_group() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    let name = |n: usize| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&name(2)).center(), NONE);
    s.click_at(s.row(&name(3)).center(), SHIFT);
    s.settle();
    s.menu(strings::menu::CUES, "Group");
    s.key(NONE, Key::Escape);
    let group = s.selected();
    assert_eq!((group.len(), s.row_names().len()), (1, 4));

    s.key(NONE, Key::ArrowLeft);
    assert_eq!(s.row_names().len(), 2, "closed: {:?}", s.row_names());
    assert_eq!(s.selected(), group);
    s.key(NONE, Key::ArrowRight);
    assert_eq!(s.row_names().len(), 4, "opened: {:?}", s.row_names());
    // From a cue in it, Left goes to the group and the playhead with it.
    s.click_at(s.row(&name(3)).center(), NONE);
    s.settle();
    s.key(NONE, Key::ArrowLeft);
    assert_eq!(s.selected(), group);
    assert_eq!(s.row_names().len(), 4);
    let list = s.window().list;
    assert_eq!(s.store().playhead(list), s.window().selection.one());
    // A cue hidden with its group is no longer chosen: Delete would take it unseen.
    s.click_at(s.row(&name(2)).center(), CTRL);
    assert_eq!(s.selected().len(), 2);
    s.key(NONE, Key::ArrowLeft);
    assert_eq!(s.row_names().len(), 2);
    assert_eq!(s.selected(), group);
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

    // The key steps through the modes.
    s.click_at(s.row(title).center(), NONE);
    s.key(NONE, Key::C);
    let mode = s.store().cue(cue_id(1)).unwrap().continue_mode;
    assert_eq!(mode, ContinueMode::AutoContinue);
}

/// A Start aimed at a cue list shows the list's number in its Target cell and field with its name
/// beside the field, and the name alone once the list has no number; never that the target is gone.
/// Return in the field without a change leaves the list the target.
#[test]
fn a_target_that_is_a_cue_list_shows_its_number_or_else_its_name() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let made = s.store().workspace().cue_lists[0].cues[0].id;
    let effects = CueListId(uuid::Uuid::from_u128(0xE));
    let number = |number: Option<&str>| Command::SetCueListNumber {
        id: effects,
        number: number.map(str::to_owned),
    };
    let start = CueProperty::Kind {
        value: CueKind::Start {
            target: Some(effects.as_target()),
        },
    };
    for command in [
        Command::AddCueList {
            index: 1,
            id: effects,
            name: "Effects".into(),
        },
        number(Some("9")),
        Command::SetCueProperty {
            id: made,
            property: start,
        },
    ] {
        s.edit(command);
        s.settle();
    }
    let title = |s: &Screen| openlab_app::cues::title(s.store(), s.store().cue(made).unwrap());
    s.click_at(s.row(&title(&s)).center(), NONE);
    s.settle();
    let text = |s: &Screen| Field::Target.text(s.store(), s.store().cue(made).unwrap());
    assert_eq!(text(&s), "9");
    assert!(s.shows("Effects") && !s.shows(strings::TARGET_GONE));
    let at = s.cell(&title(&s), Field::Target);
    s.double_click_at(at);
    s.key(NONE, Key::Enter);
    s.settle();
    let target = s.store().cue(made).unwrap().kind.target();
    assert_eq!(target, Some(effects.as_target()));
    assert_eq!(s.cell_words(&title(&s), Field::Target), "9");
    s.edit(number(None));
    s.settle();
    assert_eq!(text(&s), "");
    assert!(s.shows("Effects") && !s.shows(strings::TARGET_GONE));
    // Cut to the column's width.
    let cell = s.cell_words(&title(&s), Field::Target);
    let shown = cell.trim_end_matches('\u{2026}');
    assert!(!shown.is_empty() && "Effects".starts_with(shown), "{cell}");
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
    // An emptied start is no time: refused, the old one kept.
    let field =
        s.h.get_by_role_and_label(Role::TextInput, strings::START_TIME)
            .rect();
    s.click_at(field.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.key(NONE, Key::Backspace);
    s.key(NONE, Key::Enter);
    assert!(s.shows(strings::BAD_TIME));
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
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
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
    s.until("the cue plays", |s| s.store().is_playing());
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
    s.until("it plays", |s| s.store().is_playing());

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
        seen && s.has_engine_after(Some(info.pid)) && app.client.is_bound(key)
    });
    assert!(s.h.state().question().is_none(), "the alarm is no dialog");
    s.until("it says what came back", |s| s.shows(strings::RESTARTED));
    // With the alarm still there GO plays.
    assert!(!s.store().is_playing());
    let first = s.row("1 \u{b7} cue 1").center();
    s.click_at(first, NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.until("it plays", |s| s.store().is_playing());
    s.click(strings::DISMISS);
    assert!(!s.shows(strings::RESTARTED));
}

/// The engine dies mid-show and the operator goes on pressing GO until something happens: the first GO
/// the new engine takes fires the cue that stood by, not the top of the show. Each list stands where it
/// did, one played to its end past its last cue, and a console's GO acts on the same list.
#[test]
fn after_a_killed_engine_go_fires_the_cue_that_stood_by() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let first = s.window().list;
    let done = openlab_core::CueListId(uuid::Uuid::from_u128(78));
    let add = |list, n, index| Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index,
        },
        cue: common::cue(n, CueKind::Wait { duration: 30.0 }),
        auto_number: false,
    };
    s.edit(Command::Transaction {
        commands: vec![
            Command::AddCueList {
                index: 2,
                id: done,
                name: "Done".into(),
            },
            add(done, 201, 0),
            add(other, 103, 2),
        ],
    });
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    pick_list(&mut s, "Done");
    s.key(NONE, Key::Space);
    let name = first_list_name(&s);
    pick_list(&mut s, &name);
    s.key(NONE, Key::Space);
    pick_list(&mut s, "Other");
    s.key(NONE, Key::Space);
    let heads = |s: &Screen| [first, other, done].map(|l| s.store().playhead(l));
    let stood = [Some(cue_id(2)), Some(cue_id(102)), None];
    s.until("where the lists stand", |s| heads(s) == stood);
    let key = s.window().key;
    s.h.state_mut().client.tell(
        key,
        openlab_core::protocol::Request::SetShowMode { on: true },
    );
    s.until("Show Mode", |s| {
        s.h.state().client.doc(key).unwrap().show_mode()
    });

    kill_engine(&mut s);
    s.until("its cues are stopped", |s| !s.store().is_playing());
    // One press: a second, before the news of the first is in, would be a GO on the next cue.
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.key(NONE, Key::Space);
    s.until("a GO is taken", |s| s.store().is_playing());
    s.settle();
    assert!(playing(&s, cue_id(102)), "the cue that stood by");
    assert!(!playing(&s, cue_id(101)) && !playing(&s, cue_id(1)));
    s.until("where the lists stand", |s| {
        heads(s) == [stood[0], Some(cue_id(103)), stood[2]]
    });
    let on = |s: &Screen| (s.store().go_list.now(), s.store().go_list.active());
    assert_eq!(on(&s), (Some(other), Some(other)));

    // GO on a list that stood at its first cue, as the new engine opens it.
    pick_list(&mut s, "Other");
    let row = s.row("b 1").center();
    s.click_at(row, NONE);
    s.until("it stands by", |s| heads(s)[1] == Some(cue_id(101)));
    assert_eq!(on(&s), (Some(other), Some(other)));
    kill_engine(&mut s);
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.settle();
    s.until("where the lists stand", |s| {
        heads(s) == [stood[0], Some(cue_id(101)), stood[2]]
    });
    assert_eq!(on(&s), (Some(other), Some(other)));
}

/// The engine dies after it took a click and before the news of it came: the next one stands by on
/// the cue clicked, and GO fires that one.
#[test]
fn a_cue_clicked_as_the_engine_dies_stands_by_in_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-news".into());
    launch.arguments.push(news.to_str().unwrap().into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0, 30.0, 30.0]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    let list = s.window().list;
    let clicked = s.row_names()[2].clone();

    std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
    s.click_at(s.row(&clicked).center(), NONE);
    s.settle();
    assert_eq!(s.store().playhead(list), Some(cue_id(1)), "not heard yet");
    kill_engine(&mut s);
    std::fs::remove_file(&news).unwrap();
    let key = s.window().key;
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    assert_eq!(s.standby(), Some(clicked));
    s.key(NONE, Key::Space);
    s.until("a GO is taken", |s| s.store().is_playing());
    assert!(playing(&s, cue_id(3)) && !playing(&s, cue_id(1)));
}

/// The engine dies with a cue auditioning and one playing, in a show whose lists, a cart among them, were put
/// in another order: the new one plays neither, each list stands where the Audition GO left it, and GO fires
/// the cue standing by, in the show.
#[test]
fn an_audition_ends_with_its_engine_and_the_moved_lists_stand_where_they_stood() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let first = s.window().list;
    let cart = openlab_core::CueListId(uuid::Uuid::from_u128(79));
    s.edit(Command::AddCart {
        index: 2,
        id: cart,
        name: "Spots".into(),
        grid: openlab_core::CartGrid::default(),
    });
    for (id, index) in [(cart, 0), (other, 0)] {
        s.edit(Command::MoveCueList { id, index });
    }
    let order = |s: &Screen| -> Vec<_> {
        let lists = &s.store().workspace().cue_lists;
        lists.iter().map(|l| l.id).collect()
    };
    assert_eq!(order(&s), [other, cart, first]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    let name = s.store().list(first).unwrap().name.clone();
    pick_list(&mut s, &name);
    s.key(NONE, Key::Space);
    pick_list(&mut s, "Other");
    s.key(Modifiers::ALT, Key::Space);
    assert!(playing(&s, cue_id(1)));
    s.until("the audition", |s| {
        s.store().auditioning.contains(&cue_id(101))
    });
    let heads = |s: &Screen| [other, first].map(|l| s.store().playhead(l));
    let stood = [Some(cue_id(102)), Some(cue_id(2))];
    assert_eq!(heads(&s), stood);

    let key = s.window().key;
    kill_engine(&mut s);
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.settle();
    assert!(s.store().auditioning.is_empty() && !s.store().is_playing());
    assert_eq!(order(&s), [other, cart, first]);
    assert_eq!(heads(&s), stood);
    assert_eq!(s.store().go_list.active(), Some(other));
    s.key(NONE, Key::Space);
    s.until("it plays", |s| playing(s, cue_id(102)));
    assert!(s.store().auditioning.is_empty());
    assert!(!playing(&s, cue_id(101)) && !playing(&s, cue_id(1)));
}

/// The list the console's GO is on stood by on a cue made since the last save, and the crash takes that cue
/// with it: the console stays on its list, whatever the others are put back on.
#[test]
fn a_consoles_go_stays_on_its_list_when_the_cue_it_stood_on_was_lost_with_the_engine() {
    let (mut s, other, port) = saved_lists_and_a_console();
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: other,
            parent: None,
            index: 2,
        },
        cue: common::cue(103, CueKind::Wait { duration: 30.0 }),
        auto_number: false,
    });
    s.key(NONE, Key::Space);
    s.until("the cue standing by", |s| {
        s.store().playhead(other) == Some(cue_id(103))
    });
    let key = s.window().key;
    kill_engine(&mut s);
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.settle();
    assert!(s.store().cue(cue_id(103)).is_none(), "its edit was lost");
    assert_eq!(s.store().go_list.active(), Some(other));
    let console = Console::on(port);
    s.until("a GO is taken", |s| s.store().is_playing());
    drop(console);
    assert!(playing(&s, cue_id(101)), "its list's first cue");
    assert!(!playing(&s, cue_id(2)));
}

/// A list's cues were deleted since the last save, so nothing stood by in it, and the crash takes that edit
/// with it: the list has its cues again and stands at the first, and GO fires it.
#[test]
fn a_list_emptied_since_the_save_stands_at_its_first_cue_in_the_next_engine() {
    let (mut s, other, _) = saved_lists_and_a_console();
    let commands = [101, 102].map(|n| Command::RemoveCue { id: cue_id(n) });
    s.edit(Command::Transaction {
        commands: commands.to_vec(),
    });
    assert_eq!(s.store().playhead(other), None);
    let key = s.window().key;
    kill_engine(&mut s);
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.settle();
    assert!(s.store().cue(cue_id(101)).is_some(), "the edit was lost");
    assert_eq!(s.store().playhead(other), Some(cue_id(101)));
    assert_eq!(s.store().go_list.active(), Some(other));
    s.key(NONE, Key::Space);
    s.until("it plays", |s| playing(s, cue_id(101)));
}

/// A remote control moves the playhead to a cue far down, which comes into view, takes it off every cue
/// and puts it back; it moves another list's with the window staying where it is, and then puts GO on
/// that list.
#[test]
fn osc_moves_the_playhead_into_view_and_that_of_a_list_out_of_sight() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    let other = two_lists(&mut s);
    s.add_waits(&[1.0; 60]);
    s.edit(Command::SetOscRights {
        target: openlab_core::OscRightsTarget::NoPasscode,
        rights: openlab_core::OscRights::ALL,
    });
    let first = s.window().list;
    let port = s.osc_port();
    let remote = (std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), port);
    let named = |id: uuid::Uuid| id.to_string().to_uppercase();

    let last = s.window().rows.all().last().unwrap().cue;
    let title = openlab_app::cues::title(s.store(), s.store().cue(last).unwrap());
    assert!(s.row_drawn(&title).is_none(), "out of view");
    common::send_osc(&remote, &format!("/playheadID/{}", named(last.0)));
    s.until("the last cue stands by", |s| {
        s.standby().as_ref() == Some(&title)
    });
    s.settle();
    assert!(s.row_drawn(&title).is_some(), "in view");
    common::send_osc(&remote, "/playhead/none");
    s.until("nothing stands by", |s| s.standby().is_none());
    s.key(NONE, Key::Space);
    s.settle();
    assert!(!s.store().is_playing());
    common::send_osc(&remote, "/playhead/previous");
    s.until("it is back", |s| s.standby().as_ref() == Some(&title));

    let list = format!("/cue_id/{}", named(other.0));
    common::send_osc(&remote, &format!("{list}/playhead/next"));
    s.until("the other list's playhead", |s| {
        s.store().playhead(other) == Some(cue_id(102))
    });
    assert_eq!(s.window().list, first);
    assert_eq!(s.store().go_list.active(), Some(first));
    assert_eq!(s.standby().as_ref(), Some(&title));
    common::send_osc(&remote, &format!("/currentCueListID/{}", named(other.0)));
    s.until("GO is on the other list", |s| {
        s.store().go_list.active() == Some(other)
    });
    assert_eq!(s.store().playhead(other), Some(cue_id(102)));
}

/// A console on this computer's network sends GO the moment the new engine listens, before the app has a
/// word with it about the show: the cue that stood by fires.
#[test]
fn a_consoles_go_as_early_as_the_new_engine_takes_one_fires_the_cue_that_stood_by() {
    let (mut s, other, port) = saved_lists_and_a_console();
    kill_engine(&mut s);
    let console = Console::on(port);
    s.until("its cues are stopped", |s| !s.store().is_playing());
    s.until("its GO is taken", |s| s.store().is_playing());
    drop(console);
    s.settle();
    let plays = [1, 2, 3, 101, 102].map(|n| playing(&s, cue_id(n)));
    let only = [false, false, false, false, true];
    assert_eq!(plays, only, "the cue that stood by");
    assert_eq!(s.store().playhead(other), None, "past its last");
}

/// A second engine dies as soon as the window is on it, before the app has drawn another frame: the third
/// has the lists where they stood all the same.
#[test]
fn after_two_engines_killed_one_after_the_other_the_lists_stand_where_they_stood() {
    let (mut s, other, _) = saved_lists_and_a_console();
    let first = s.store().workspace().cue_lists[0].id;
    kill_engine(&mut s);
    let key = s.window().key;
    let (mut turns, mut began) = (0, false);
    while !began || s.h.state().client.is_reattaching() {
        turns += 1;
        assert!(turns < 1_500, "never taken up again");
        s.wait();
        s.frame();
        began |= s.h.state().client.is_reattaching();
    }
    s.wait_unframed("the window's connection", |_| true);
    let paused = s.pause_engine();
    s.frame();
    assert!(s.h.state().client.is_bound(key));
    kill_engine(&mut s);
    drop(paused);
    s.until("it is taken up again", |s| s.h.state().client.is_bound(key));
    s.settle();
    assert_eq!(s.store().playhead(first), Some(cue_id(2)));
    assert_eq!(s.store().playhead(other), Some(cue_id(102)));
    assert_eq!(s.store().go_list.active(), Some(other));
    s.key(NONE, Key::Space);
    s.until("it plays", |s| playing(s, cue_id(102)));
}

/// A saved show whose first list stands by on its second cue and whose list Other, the one GO is on, on its
/// second too, and the port a console reaches it by.
fn saved_lists_and_a_console() -> (Screen, openlab_core::CueListId, u16) {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    let other = two_lists(&mut s);
    // Not one the system hands out: connecting to such a port over and over can meet itself there.
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let from = (std::process::id() % 9_000) as u16;
    let port = (0..1_000)
        .map(|_| 20_000 + from + NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .unwrap();
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::OscPort { value: port },
    });
    s.edit(Command::SetOscRights {
        target: openlab_core::OscRightsTarget::NoPasscode,
        rights: openlab_core::OscRights::ALL,
    });
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    s.key(NONE, Key::Space);
    pick_list(&mut s, "Other");
    s.key(NONE, Key::Space);
    s.until("the cue standing by", |s| {
        s.store().playhead(other) == Some(cue_id(102))
    });
    assert_eq!(s.store().go_list.active(), Some(other));
    (s, other, port)
}

/// A console that sends GO over and over from the moment something listens on `port`, connecting again
/// when its connection goes, until it is let go.
struct Console(
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    Option<std::thread::JoinHandle<()>>,
);

impl Console {
    fn on(port: u16) -> Self {
        use std::io::{Read as _, Write as _};
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let told = done.clone();
        let sends = std::thread::spawn(move || {
            let on = || !told.load(std::sync::atomic::Ordering::Relaxed);
            // The wait for an answer paces it.
            let pace = std::time::Duration::from_millis(1);
            let mut n = 0;
            while on() {
                let Ok(mut socket) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
                    std::thread::yield_now();
                    continue;
                };
                socket.set_read_timeout(Some(pace)).unwrap();
                // A killed engine's port can still take a connection as the system closes it, and
                // drops it: the console connects again.
                while on() {
                    // A number GO makes nothing of keeps one from being dropped as a repeat of the last.
                    let mut go = b"\xc0/go\0,i\0\0\0\0".to_vec();
                    go.extend([b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8, 0xc0]);
                    if socket.write_all(&go).is_err() {
                        break;
                    }
                    n += 1;
                    let _ = socket.read(&mut [0; 4096]);
                }
            }
        });
        Self(done, Some(sends))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(sends) = self.1.take() {
            let _ = sends.join();
        }
    }
}

/// The engine's process is ended, as a crash ends it, and the app sees it gone.
fn kill_engine(s: &mut Screen) {
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    let key = s.window().key;
    s.until("the engine is gone", |s| !s.h.state().client.is_bound(key));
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

/// A panicked cue's mark is the two rings of dots, turning, until it has stopped; then its
/// Duration is its length again, whatever is still reported of its fading sound.
#[test]
fn a_cue_on_its_way_out_shows_turning_dots() {
    use eframe::egui::Shape;
    let mut s = Screen::workspace();
    let file = sounds(&s, &["tone.wav"], 20.0);
    s.drop_files(&file);
    s.until("its length", |s| !s.store().durations.is_empty());
    s.key(NONE, Key::Space);
    s.advance(1.0);
    let dots = |s: &Screen| -> Vec<_> {
        let row = s.row(&s.row_names()[0]);
        let shapes = s.h.output().shapes.iter();
        shapes
            .filter_map(|c| match &c.shape {
                Shape::Circle(dot) if row.contains(dot.center) => Some(dot.fill),
                _ => None,
            })
            .collect()
    };
    assert_eq!(dots(&s).len(), 0, "a play mark while it runs");
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    let before = dots(&s);
    assert_eq!(before.len(), 12);
    // They turn on the app's clock.
    let now = s.h.ctx.input(|i| i.time);
    s.h.input_mut().time = Some(now + 0.2);
    s.frame();
    assert_ne!(dots(&s), before, "they turn");
    s.advance(10.0);
    assert_eq!(dots(&s).len(), 0, "stopped");
    let title = s.row_names()[0].clone();
    assert_eq!(s.cell_words(&title, Field::Duration), "00:20.00");
}

/// The Active Cues tab lists cues in the order they started, also when one paused since has been
/// running for less time than those after it.
#[test]
fn active_cues_stand_in_the_order_they_started() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0, 30.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let names = [1, 2, 3].map(|n| format!("{n} \u{b7} cue {n}"));
    for (i, pause) in [(2, true), (0, false), (1, false)] {
        s.click_at(s.row(&names[i]).center(), NONE);
        s.settle();
        s.key(NONE, Key::Space);
        s.advance(1.0);
        if pause {
            s.click_at(s.row(&names[i]).center(), NONE);
            s.settle();
            s.key(NONE, Key::P);
        }
        s.advance(1.0);
    }
    s.click(&strings::active_count_tab(3));
    // The list's row is the wider of the two a name is drawn in.
    let y = |s: &Screen, i: usize| s.at(&format!("{}: {}", strings::PANIC_CUE, names[i])).top();
    assert!(
        y(&s, 2) < y(&s, 0) && y(&s, 0) < y(&s, 1),
        "{:?}",
        [0, 1, 2].map(|i| y(&s, i))
    );
}

/// New List with more lists than the sidebar shows: the new list comes into view, marked as the
/// one shown, and the inspector shows it.
#[test]
fn a_new_list_comes_into_view_in_the_sidebar() {
    let mut s = Screen::workspace();
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    for n in 2..=30 {
        s.click(strings::NEW_LIST);
        s.until("the list", |s| s.store().workspace().cue_lists.len() == n);
        s.settle();
    }
    let name = &s.store().workspace().cue_lists[29].name.clone();
    let row = s.at(name);
    let foot = s.at(strings::NEW_LIST).top();
    assert!(row.bottom() <= foot, "{row:?} above the buttons at {foot}");
    assert!(row.top() > s.at(&strings::lists_tab(30, 0)).bottom());
    assert!(!s.shows(strings::INSPECT_NONE));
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
    s.until("it is paused", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Paused
    });
    s.click(&format!("{}: 1 \u{b7} cue 1", strings::PANIC_CUE));
    s.advance(10.0);
    assert!(!s.store().is_playing());
    s.until("none is left", |s| s.shows(strings::NO_ACTIVE_CUES));

    s.click(&strings::lists_tab(1, 0));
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
    // The harness draws without the system: there is no window whose icon could be looked at.
    let mut check = SelfCheck::new(folder.to_owned(), outcome, || None);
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
    s.until("two seconds in", |s| {
        (s.store().progress.get(&tone)).is_some_and(|p| p.position.unwrap() > 1.9)
    });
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
    s.settle();
    s.type_text("inf");
    s.key(NONE, Key::Enter);
    s.settle();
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

/// A click in the timeline loads the cue there, and its Duration cell reads the time from there,
/// as a paused cue's does (Q565).
#[test]
fn a_cue_loaded_in_its_timeline_reads_that_time_in_its_duration_cell() {
    use openlab_app::cues::Field;
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 4.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    let title = "1 \u{b7} a.wav";
    s.click_at(s.row(title).center(), NONE);
    s.settle();
    assert_eq!(s.cell_words(title, Field::Duration), "00:04.00");
    s.click("Timing & Loops");
    let wave = s.h.get_by_role_and_label(Role::Image, "Waveform").rect();
    s.click_at(
        pos2(wave.left() + wave.width() / 4.0, wave.center().y + 20.0),
        NONE,
    );
    s.settle();
    s.advance(0.2);
    let shown = openlab_app::times::parse(&s.cell_words(title, Field::Duration)).unwrap();
    assert!((shown - 1.0).abs() < 0.05, "{shown}");
}

/// A cue looping with no end has its time in the pass left, and a bar, in Active Cues, as its
/// Duration cell does (Q560).
#[test]
fn an_endlessly_looping_cue_has_its_passs_time_left_in_active_cues() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 2.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    let id = s.window().rows.all()[0].cue;
    let mut kind = s.store().cue(id).unwrap().kind.clone();
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut kind
    {
        *last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    s.edit(Command::SetCueProperty {
        id,
        property: openlab_core::CueProperty::Kind { value: kind },
    });
    s.key(NONE, Key::Space);
    s.advance(2.5);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(&strings::active_count_tab(1));
    let words = s.drawn_words();
    let times = words.iter().find_map(|(t, ..)| t.split_once("  -"));
    let (gone, left) = times.unwrap_or_else(|| panic!("no time left: {words:?}"));
    let read = |t: &str| openlab_app::times::parse(t).unwrap();
    // Two and a half seconds in, half a second into the second pass.
    assert!((read(gone) - 2.5).abs() < 0.1, "{gone}");
    assert!((read(left) - 1.5).abs() < 0.1, "{left}");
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
    let footer = height - s.at(&strings::cue_count(1, 1, 0)).top();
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
    let footer_top = s.at(&strings::cue_count(1, 1, 0)).top();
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

/// Every row of the Triggers tab is in view in the least window, as on the Mac.
#[test]
fn the_least_window_shows_every_row_of_the_triggers_tab() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    s.add_waits(&[5.0]);
    let row = s.row_names()[0].clone();
    s.click_at(s.row(&row).center(), NONE);
    tab(&mut s, "Triggers");
    let hotkey = s.at(strings::TRIGGERS_HOTKEY);
    assert!(hotkey.top() >= s.at("Triggers").bottom(), "{hotkey:?}");
    // The tab ends 22 points over the footer, which is 36 high.
    let foot = MIN_SIZE.y - 36.0 - 22.0;
    let release = s.at(strings::SECOND_ON_RELEASE);
    let capture = strings::timecode::CAPTURE_NAME;
    for (name, at) in [("release", release), ("timecode", s.at(capture))] {
        assert!(
            at.bottom() <= foot,
            "{name}: {at:?}, the tab ends at {foot}"
        );
    }
}

/// A Wait cue's post-wait is its length, so while it runs the Post-Wait column counts as its
/// Duration does, whatever its continue mode, up or down as the column's title says, and
/// stopped it reads the length again.
#[test]
fn a_running_wait_cues_post_wait_counts_in_every_continue_mode() {
    let mut s = Screen::workspace();
    s.add_waits(&[8.0]);
    let row = s.row_names()[0].clone();
    let both = |s: &Screen| [Field::Duration, Field::PostWait].map(|f| s.cell_words(&row, f));
    for mode in [
        ContinueMode::DoNotContinue,
        ContinueMode::AutoContinue,
        ContinueMode::AutoFollow,
    ] {
        s.edit(Command::SetCueProperty {
            id: cue_id(1),
            property: openlab_core::CueProperty::ContinueMode { value: mode },
        });
        s.settle();
        s.click_at(s.row(&row).center(), NONE);
        s.key(NONE, Key::Space);
        s.advance(3.0);
        let [duration, post] = both(&s);
        assert_ne!(duration, "00:08.00", "{mode:?}");
        assert_eq!(post, duration, "{mode:?}");
        if mode == ContinueMode::DoNotContinue {
            // Both columns the other way: the time left becomes the time gone, or back.
            for title in [strings::DURATION, strings::POST_WAIT] {
                let heads = s.drawn_words().into_iter();
                let head = heads.filter(|(w, at, _)| w == title && at.y < s.row(&row).top());
                let head = head.map(|(_, at, _)| at).next().expect(title);
                s.click_at(head, NONE);
            }
            let [turned, post] = both(&s);
            assert_ne!(turned, duration);
            assert_eq!(post, turned);
        }
        s.key(NONE, Key::Escape);
        s.advance(5.0);
        assert_eq!(both(&s), ["00:08.00", "00:08.00"], "{mode:?}");
    }
}

/// The time columns keep room for their titles with the marks after them, and for a time over an
/// hour, however little the list has.
#[test]
fn the_least_windows_time_columns_hold_their_titles_marks_and_an_hour() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    s.add_waits(&[5.0]);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let row = s.row_names()[0].clone();
    // The header is over the rows; the inspector under them has the same words.
    let first = s.row(&row).top();
    let drawn: Vec<_> = s
        .drawn()
        .into_iter()
        .filter(|d| d.1.top() < first)
        .collect();
    for name in [strings::PRE_WAIT, strings::DURATION, strings::POST_WAIT] {
        let of_title = |(text, _): &&(String, Rect)| text == name;
        let title = drawn.iter().find(of_title).expect(name).1;
        // The next picture along the header is the title's mark.
        let marks = drawn.iter().filter(|(text, at)| {
            text.is_empty()
                && at.width() < 12.0
                && (at.center().y - title.center().y).abs() < 4.0
                && at.center().x > title.center().x
        });
        let mark = marks
            .map(|(_, at)| at.left())
            .reduce(f32::min)
            .expect("a mark");
        assert!(
            mark >= title.right(),
            "{name}: {title:?}, its mark at {mark}"
        );
    }
    s.click_at(s.row(&row).center(), NONE);
    s.key(NONE, Key::E);
    s.type_text("1:01:39.99");
    s.key(NONE, Key::Enter);
    s.settle();
    let words: Vec<String> = s.drawn().into_iter().map(|(text, _)| text).collect();
    assert!(words.iter().any(|w| w == "1:01:39.99"), "{words:?}");
}

/// A file replaced by one over an hour long gives the time columns room for hours once its length
/// is known, though no more lengths are known than before.
#[test]
fn a_file_replaced_by_one_over_an_hour_widens_the_time_columns() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    // No room to spare: the time columns are at their least.
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let short = sounds(&s, &["tone"], 4.0);
    s.drop_files(&short);
    s.until("its length", |s| !s.store().durations.is_empty());
    // 3700 seconds of silence at 8 kHz, 8 bits: a hole on the disk after the header.
    let long = s.dir.path().join("long.wav");
    let bytes: u32 = 3700 * 8000;
    let mut head = b"RIFF".to_vec();
    head.extend((36 + bytes).to_le_bytes());
    head.extend(b"WAVEfmt ");
    head.extend(16u32.to_le_bytes());
    head.extend(1u16.to_le_bytes());
    head.extend(1u16.to_le_bytes());
    head.extend(8000u32.to_le_bytes());
    head.extend(8000u32.to_le_bytes());
    head.extend(1u16.to_le_bytes());
    head.extend(8u16.to_le_bytes());
    head.extend(b"data");
    head.extend(bytes.to_le_bytes());
    std::fs::write(&long, &head).unwrap();
    let file = std::fs::File::options().write(true).open(&long).unwrap();
    file.set_len(u64::from(bytes) + head.len() as u64).unwrap();
    let row = s.row_names()[0].clone();
    let at = |s: &Screen, words: &str| {
        // The header is over the row, the inspector under it.
        let row = s.row(&s.row_names()[0]);
        let drawn = s.drawn().into_iter();
        let mut found = drawn.filter(|(text, at)| {
            text == words && at.center().x < row.right() && at.center().y < row.bottom()
        });
        found.next().unwrap_or_else(|| panic!("no {words}")).1
    };
    s.picks.borrow_mut().push_back(long);
    s.click_at(s.cell(&row, Field::Target), NONE);
    s.until("the new length", |s| {
        s.drawn().iter().any(|(text, _)| text == "1:01:40.00")
    });
    let (title, time) = (at(&s, strings::DURATION), at(&s, "1:01:40.00"));
    assert!(
        time.left() >= title.left() - 4.0,
        "{time:?} under {title:?}"
    );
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

/// At the least window the list has room for hardly two rows: the row of the cue just selected, or
/// selected and then cut off by the shrink, is whole in it, as the Mac's is.
#[test]
fn the_selected_row_is_whole_in_the_least_window() {
    use openlab_app::ui::window::{MENU_BAR, MIN_SIZE};
    let mut s = workspace_at(eframe::egui::vec2(1200.0, 1100.0 + MENU_BAR));
    s.add_waits(&[1.0; 27]);
    let names = s.row_names();
    let whole = |s: &Screen, name: &str| {
        let row = s.row(name);
        let (header, inspector) = (s.window().below_go.top(), s.at("Basics").top());
        assert!(
            row.top() >= header + 64.0 - 0.5 && row.bottom() <= inspector,
            "{name}: {row:?} from {header} to {inspector}"
        );
    };
    let at = s.row(&names[20]).center();
    s.click_at(at, eframe::egui::Modifiers::NONE);
    s.settle();
    for _ in 0..3 {
        s.key(NONE, Key::ArrowDown);
        s.settle();
    }
    resize(&mut s, MIN_SIZE);
    s.settle();
    whole(&s, &names[23]);
    // Up, a row at a time: each one the arrow key reaches is whole.
    for name in names[20..23].iter().rev() {
        s.key(NONE, Key::ArrowUp);
        s.settle();
        assert_eq!(s.selected(), vec![name.clone()]);
        whole(&s, name);
    }
    for name in &names[21..25] {
        s.key(NONE, Key::ArrowDown);
        s.settle();
        whole(&s, name);
    }
}

/// Show Mode hides the inspector: the first cue, which may be the one playing, is back in view.
#[test]
fn a_list_grown_to_hold_all_its_rows_is_not_left_scrolled() {
    use openlab_app::ui::actions::Action;
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    s.add_waits(&[1.0; 11]);
    let names = s.row_names();
    s.click_at(s.row(&names[1]).center(), NONE);
    s.settle();
    for _ in 1..10 {
        s.key(NONE, Key::ArrowDown);
    }
    assert!(s.window().scrolled > 100.0);
    s.click(strings::action(Action::ShowMode));
    s.settle();
    s.until("the list at its top", |s| s.window().scrolled == 0.0);
}

/// The upright scroll bars drawn between `top` and the window's foot.
fn upright_bars(s: &Screen, top: f32) -> Vec<eframe::egui::Rect> {
    let bars = s.h.query_all_by_role(Role::ScrollBar).map(|b| b.rect());
    bars.filter(|b| b.height() > b.width() && b.top() >= top)
        .collect()
}

/// A list that holds every row has no scroll bar for the spare rows under them. Scrolled into
/// those, or with more rows than its room, it has one.
#[test]
fn a_list_that_shows_every_row_has_no_scroll_bar() {
    let mut s = workspace_at(openlab_app::ui::window::MIN_SIZE);
    s.add_waits(&[1.0; 4]);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleInspector,
    ));
    s.settle();
    let names = s.row_names();
    let room = s.window().list_room.expect("the list is drawn");
    let row = s.row(&names[0]);
    let fill = (room / row.height()) as usize - names.len();
    s.add_waits(&vec![1.0; fill]);
    assert!(s.window().rows_fit);
    assert_eq!(upright_bars(&s, row.top()), []);
    let wheel = |s: &mut Screen, dy: f32, phase| {
        s.h.event(eframe::egui::Event::PointerMoved(row.center()));
        s.h.event(eframe::egui::Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: eframe::egui::vec2(0.0, dy),
            phase,
            source: eframe::egui::MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        s.frame();
    };
    wheel(&mut s, -row.height(), eframe::egui::TouchPhase::Move);
    wheel(&mut s, 0.0, eframe::egui::TouchPhase::End);
    s.settle();
    assert!(
        s.window().scrolled > 0.0,
        "the spare rows can be scrolled to"
    );
    assert_eq!(upright_bars(&s, row.top()).len(), 1);
    s.add_waits(&[1.0; 2]);
    assert!(!s.window().rows_fit);
    assert_eq!(upright_bars(&s, row.top()).len(), 1);
}

/// A Fade's Audio FX tab is as high as its room: nothing to scroll, so no bar.
#[test]
fn a_fades_audio_fx_tab_has_no_scroll_bar() {
    let mut s = workspace_at(openlab_app::ui::window::MIN_SIZE);
    s.click(strings::kind("fade"));
    s.settle();
    s.click("Audio FX");
    s.settle();
    let tab = s.h.get_by_role_and_label(Role::Tab, "Audio FX").rect();
    assert_eq!(upright_bars(&s, tab.top()), []);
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
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.double_click_at(at.center());
    s.settle();
    assert_eq!(s.row_names().len(), 1);
}

/// A type dragged in the toolbox goes where the line shows, however far down.
#[test]
fn a_type_dragged_down_the_toolbox_stays_where_it_is_let_go() {
    let mut s = Screen::workspace();
    s.key(CTRL, Key::K);
    let row = |s: &Screen, kind: &str| *all_at(s, strings::kind(kind)).last().unwrap();
    // Six rows down: under Fade, over Network.
    let to = row(&s, "fade").center_bottom();
    s.drag(row(&s, "group").center(), to);
    s.settle();
    let (fade, group) = (row(&s, "fade"), row(&s, "group"));
    let network = row(&s, "network");
    assert!(
        fade.top() < group.top() && group.top() < network.top(),
        "{fade:?} {group:?} {network:?}"
    );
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
        s.window().list_windows[0].selection().contains(ids[0]),
        "it opens on the cue standing by"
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
                m::PASTE_MATCH_STYLE,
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
                strings::ROW_REVEAL_FILE,
                m::FIND_MISSING,
                m::EDIT_TEMPLATE,
                m::PASTE_LEVELS,
                m::PASTE_FADE_SHAPE,
                m::TAKE_LEVELS,
                m::TAKE_GEOMETRY,
                m::REVERT_FADE,
                m::LIVE_FADE_PREVIEW,
                m::HIGHLIGHT_RELATED,
                strings::action(openlab_app::ui::actions::Action::AuditionGo),
                strings::action(openlab_app::ui::actions::Action::AuditionPreview),
                m::ALWAYS_AUDITION,
                m::BLACK_OUT_DESKTOPS,
                m::RESTORE_DESKTOPS,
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
                m::NEXT_SEQUENCE,
                m::PREVIOUS_SEQUENCE,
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
                m::TIMECODE_STATUS,
                m::BRING_ALL,
            ],
        ),
        (
            m::HELP,
            vec![strings::HELP_ITEM, m::CRASH_REPORTS, m::LICENCES, m::ABOUT],
        ),
    ];
    for (menu, items) in &menus {
        let found = menu_items(&mut s, menu, items);
        let places: Vec<f32> = found.iter().map(|f| f.0).collect();
        assert!(places.windows(2).all(|w| w[0] < w[1]), "{menu}: {places:?}");
    }
    // Those for one kind of cue are not there with none selected, as on the Mac.
    s.click(m::TOOLS);
    assert!(!s.shows(m::SHUFFLE_GROUP) && !s.shows(m::OPEN_TARGET));
}

/// A ticked item of the menu bar is a check mark in the column before the names, which all start
/// at one place, on a plain row; blue is the row under the pointer or the keys, its shortcut as
/// white as its name.
#[test]
fn a_ticked_item_has_a_check_mark_and_only_the_row_pointed_at_is_blue() {
    use openlab_app::ui::theme::Look as Colours;
    use strings::menu as m;
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let look = Look {
            theme,
            ..Look::default()
        };
        let mut s = Screen::with(look, tempfile::tempdir().unwrap());
        s.click("New Workspace");
        s.until("the new workspace", |s| !s.h.state().windows().is_empty());
        let colours = Colours::of(theme == egui::Theme::Dark);
        s.click(m::VIEW);
        s.settle();
        let ticked = s.menu_row(m::INSPECTOR);
        assert_eq!(ticked.mark(), 3, "{ticked:?}");
        assert_eq!(ticked.fill.a(), 0, "a plain row: {ticked:?}");
        for (item, points) in [
            (m::ENTER_FULL_SCREEN, 0),
            (m::GO_AREA, 3),
            (m::TOOLBOX, 0),
            (m::SHOW_MODE, 0),
        ] {
            let row = s.menu_row(item);
            assert_eq!((row.mark(), row.fill.a()), (points, 0), "{item}");
            assert!((row.name() - ticked.name()).abs() < 1.5, "{item}: {row:?}");
        }
        // Checked or not is said as well, and only of what can be.
        let said = |s: &Screen, item: &str| s.menu_row(item).said;
        use egui::accesskit::Toggled;
        assert_eq!(said(&s, m::INSPECTOR), Some(Toggled::True));
        assert_eq!(said(&s, m::TOOLBOX), Some(Toggled::False));
        assert_eq!(said(&s, m::SHOW_MODE), None);

        s.point(ticked.row.center());
        s.settle();
        let pointed = s.menu_row(m::INSPECTOR);
        assert_eq!(pointed.mark(), 3);
        assert_eq!(pointed.fill, colours.selection);
        assert_eq!(pointed.words.len(), 2, "its name and its keys: {pointed:?}");
        for (words, _, ink) in &pointed.words {
            assert_eq!(*ink, colours.on_selection, "{words}");
        }
        assert_eq!(s.menu_row(m::GO_AREA).fill.a(), 0);

        // By the keys, the pointer away.
        s.point(egui::pos2(900.0, 600.0));
        for _ in 0..3 {
            s.key(NONE, Key::ArrowDown);
        }
        s.settle();
        let blue = |s: &Screen, item: &str| s.menu_row(item).fill == colours.selection;
        assert!(blue(&s, m::CUE_TOOLBAR));
        assert!(!blue(&s, m::INSPECTOR) && !blue(&s, m::GO_AREA));
    }
}

/// Every item of the longest menus is in the least window, under the menu bar.
#[test]
fn the_view_and_tools_menus_fit_the_least_window() {
    use openlab_app::ui::window::MIN_SIZE;
    use strings::menu as m;
    let mut s = workspace_at(MIN_SIZE);
    for (menu, first, last) in [
        (m::VIEW, m::ENTER_FULL_SCREEN, m::SHOW_MODE),
        (m::TOOLS, m::LOAD_TO_TIME, m::RESTORE_DESKTOPS),
    ] {
        let bar = s.at(menu).bottom();
        s.click(menu);
        let item = |name| {
            let node = s.h.query_by_label_contains(name);
            node.unwrap_or_else(|| panic!("{menu} has no {name}"))
                .rect()
        };
        assert!(item(first).top() >= bar, "{menu}: {:?}", item(first));
        // The menu's own edge is 5 below its last row.
        assert!(item(last).bottom() + 5.0 <= MIN_SIZE.y, "{menu}");
        // Its names and keys are whole, side by side, inside the window.
        for name in [first, last, m::SIDEBAR_TAB, m::JUMP_TO_TARGETS] {
            if s.h.query_by_label_contains(name).is_none() {
                continue;
            }
            let row = s.menu_row(name);
            assert!(row.row.right() + 6.0 <= MIN_SIZE.x, "{menu}: {row:?}");
            assert_eq!(row.words[0].0, name);
            assert!(row.words.iter().all(|w| row.row.contains_rect(w.1)));
            let apart = row.words.windows(2).all(|w| w[0].1.right() < w[1].1.left());
            assert!(apart, "{menu}: {row:?}");
        }
        s.click(menu);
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
    for item in [
        strings::ROW_REVEAL_FILE,
        m::EDIT_TEMPLATE,
        m::PASTE_LEVELS,
        m::PASTE_FADE_SHAPE,
        m::TAKE_LEVELS,
        m::TAKE_GEOMETRY,
    ] {
        assert!(!on(&mut s, m::TOOLS, item), "{item}");
    }
    assert!(!on(&mut s, m::EDIT, m::PASTE_MATCH_STYLE), "no field");
    assert!(on(&mut s, m::TOOLS, m::HIGHLIGHT_RELATED));
    s.add_waits(&[30.0, 30.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    assert!(on(&mut s, m::EDIT, m::CUT));
    assert!(on(&mut s, m::TOOLS, m::RENUMBER));
    assert!(on(&mut s, m::VIEW, m::MOVE_UP));
    assert!(on(&mut s, m::EDIT, "Undo"));
    // Properties are pasted from a copied cue only, and not into a field.
    assert!(!on(&mut s, m::EDIT, m::PASTE_PROPERTIES), "nothing copied");
    s.copy();
    assert!(on(&mut s, m::EDIT, m::PASTE_PROPERTIES));
    let field = s.h.get_by_role_and_label(Role::TextInput, "Name").rect();
    s.click_at(field.center(), NONE);
    assert!(!on(&mut s, m::EDIT, m::PASTE_PROPERTIES), "in a field");
    s.key(NONE, Key::Enter);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    assert!(on(&mut s, m::EDIT, m::PASTE_PROPERTIES));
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
    assert!(!on(&mut s, m::TOOLS, &m::edit_template("wait")));
    assert!(!on(&mut s, m::TOOLS, m::HIGHLIGHT_RELATED));
    assert!(!on(&mut s, m::EDIT, m::PASTE));
    // The playhead still moves.
    assert!(on(&mut s, m::VIEW, m::NEXT_SEQUENCE));
    // The GO area, the sidebar, the status and the settings stay.
    assert!(on(&mut s, m::VIEW, m::GO_AREA));
    assert!(on(&mut s, m::WINDOW, m::STATUS));
    assert!(on(&mut s, m::FILE, m::WORKSPACE_SETTINGS));
}

/// What the app hands to other programs is noted instead: the files shown in the file browser, and
/// those opened.
type Asked = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

fn note_files(s: &mut Screen) -> (Asked, Asked) {
    let (shown, opened) = (Asked::default(), Asked::default());
    let (show, open) = (shown.clone(), opened.clone());
    let app = s.h.state_mut();
    app.set_reveal_file(Box::new(move |file| show.borrow_mut().push(file)));
    app.set_open_file(Box::new(move |file| open.borrow_mut().push(file)));
    (shown, opened)
}

/// File > Show Files > Show Workspace in Explorer: off until the show is saved, then its file is
/// shown; a file that has gone, and a disk that does not answer, are said.
#[test]
fn the_workspaces_file_is_shown_in_the_file_browser() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let (shown, _) = note_files(&mut s);
    let path = [m::FILE, m::SHOW_FILES, m::SHOW_WORKSPACE];
    s.menu_path(&path);
    s.key(NONE, Key::Escape);
    let file = s.dir.path().join("tour.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    assert!(shown.borrow().is_empty(), "nothing saved to show");
    s.menu_path(&path);
    s.until("the file is shown", |_| !shown.borrow().is_empty());
    assert_eq!(shown.take(), [file.to_str().unwrap()]);

    let (release, start) = stalled(&mut s, file.clone());
    s.menu_path(&path);
    let said = strings::show_file_unreachable("tour.openlab");
    assert!(!s.shows(&said));
    s.h.input_mut().time = Some(start + openlab_app::recent_check::WAIT + 1.0);
    s.frame();
    s.until("the disk is said not to answer", |s| s.shows(&said));
    s.key(NONE, Key::Enter);
    drop(release);

    s.h.state_mut()
        .set_recent_exists(std::sync::Arc::new(|_: &std::path::Path| false));
    s.menu_path(&path);
    s.until("the file is said to be gone", |s| {
        s.shows(&strings::show_file_missing("tour.openlab"))
    });
    assert!(shown.borrow().is_empty());
}

/// Edit > Paste and Match Style: into the field that was typed in as the menu was opened, by the
/// menu and by its key; the next paste is the list's again.
#[test]
fn paste_and_match_style_pastes_into_the_field_the_menu_was_opened_from() {
    use eframe::egui::ViewportCommand;
    use strings::menu as m;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    s.copy();
    let cues = s.clipboard.clone();
    let field = |s: &Screen| s.h.get_by_role_and_label(Role::TextInput, "Name").rect();
    let asked = |s: &Screen| {
        let paste = |c: &&ViewportCommand| matches!(c, ViewportCommand::RequestPaste);
        s.commands.iter().filter(paste).count()
    };
    s.click_at(field(&s).center(), NONE);
    s.key(CTRL, Key::A);
    s.type_text("Rain");
    // The press on the menu sends the name; the item is off until the engine has it.
    s.click(m::EDIT);
    s.until("the item is on", |s| {
        let item = s.h.get_by_label_contains(m::PASTE_MATCH_STYLE);
        !item.accesskit_node().is_disabled()
    });
    s.click_at(s.menu_row(m::PASTE_MATCH_STYLE).row.center(), NONE);
    s.settle();
    assert_eq!(asked(&s), 1);
    s.clipboard = " falls".to_owned();
    s.paste();
    assert_eq!(field_text(&s, "Name"), "Rain falls");
    s.key(CTRL | SHIFT | Modifiers::ALT, Key::V);
    assert_eq!(asked(&s), 2, "its key");
    s.paste();
    s.key(NONE, Key::Enter);
    s.until("the name", |s| {
        s.row_names() == ["1 \u{b7} Rain falls falls"]
    });

    s.click_at(s.row("1 \u{b7} Rain falls falls").center(), NONE);
    s.clipboard = cues;
    s.paste();
    s.until("the cue is pasted", |s| s.row_names().len() == 2);
}

/// View > Move Playhead to Next and Previous Sequence: past the cues joined to the one it is at.
#[test]
fn the_view_menu_moves_the_playhead_by_sequences() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0, 1.0]);
    s.edit(Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::ContinueMode {
            value: ContinueMode::AutoContinue,
        },
    });
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.until("standby", |s| {
        s.standby().as_deref() == Some("1 \u{b7} cue 1")
    });
    s.menu(m::VIEW, m::NEXT_SEQUENCE);
    s.until("the next", |s| {
        s.standby().as_deref() == Some("3 \u{b7} cue 3")
    });
    s.menu(m::VIEW, m::PREVIOUS_SEQUENCE);
    s.until("the first", |s| {
        s.standby().as_deref() == Some("1 \u{b7} cue 1")
    });
    s.key(NONE, Key::Equals);
    s.until("its key", |s| {
        s.standby().as_deref() == Some("3 \u{b7} cue 3")
    });
}

/// Tools > Shuffle Order of Cues in Group: there for a Playlist group only, always another order,
/// taken back by one undo; a group of one cue has none.
#[test]
fn a_playlists_cues_are_shuffled_into_another_order_in_one_undo() {
    use openlab_core::{CueContainer, GroupMode};
    use strings::menu as m;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    s.key(CTRL, Key::A);
    s.settle();
    s.menu(m::CUES, "Group");
    let group = s.window().selection.one().unwrap();
    s.click(m::TOOLS);
    assert!(!s.shows(m::SHUFFLE_GROUP), "not a playlist");
    s.click(m::TOOLS);
    let value = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    s.edit(Command::SetCueProperty {
        id: group,
        property: CueProperty::GroupMode { value },
    });
    let order = |s: &Screen| {
        let kids = s.store().index().kids(CueContainer::Group(group));
        kids.to_vec()
    };
    assert_eq!(order(&s), [cue_id(1), cue_id(2)]);
    // Two cues have one other order: each shuffle swaps them.
    s.menu(m::TOOLS, m::SHUFFLE_GROUP);
    s.until("the other order", |s| order(s) == [cue_id(2), cue_id(1)]);
    s.menu(m::TOOLS, m::SHUFFLE_GROUP);
    s.until("the first order", |s| order(s) == [cue_id(1), cue_id(2)]);
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| order(s) == [cue_id(2), cue_id(1)]);
    s.edit(Command::RemoveCue { id: cue_id(2) });
    assert!(!menu_items(&mut s, m::TOOLS, &[m::SHUFFLE_GROUP])[0].1);
}

/// Tools > Open Target File in External Editor and Show Cue's File in Explorer. A file the engine
/// does not take as media, a program say, is shown and never opened.
#[test]
fn the_selected_cues_file_is_opened_and_shown_and_one_that_is_no_media_is_only_shown() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let (shown, opened) = note_files(&mut s);
    let files = sounds(&s, &["tone"], 1.0);
    s.drop_files(&files);
    s.until("its length", |s| !s.store().durations.is_empty());
    let row = s.row_names()[0].clone();
    s.click_at(s.row(&row).center(), NONE);
    s.settle();
    s.menu(m::TOOLS, m::OPEN_TARGET);
    assert!(opened.take()[0].ends_with("tone.wav"));
    s.menu(m::TOOLS, strings::ROW_REVEAL_FILE);
    assert!(shown.take()[0].ends_with("tone.wav"));

    // Show Mode opens nothing; the file is still shown.
    s.key(CTRL | SHIFT, Key::CloseBracket);
    let items = [m::OPEN_TARGET, strings::ROW_REVEAL_FILE];
    let on = |s: &mut Screen| {
        menu_items(s, m::TOOLS, &items)
            .iter()
            .map(|i| i.1)
            .collect::<Vec<_>>()
    };
    assert_eq!(on(&mut s), [false, true]);
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.store().document.show_mode);

    let id = s.window().selection.one().unwrap();
    let program = s.dir.path().join("setup.exe");
    std::fs::write(&program, "MZ").unwrap();
    let media = openlab_core::MediaRef::new(program.to_str().unwrap());
    s.edit(Command::SetCueProperty {
        id,
        property: CueProperty::Media { value: Some(media) },
    });
    s.until("it is refused", |s| !s.store().problems(id).is_empty());
    s.menu(m::TOOLS, m::OPEN_TARGET);
    assert!(opened.borrow().is_empty(), "{opened:?}");
    s.key(NONE, Key::Escape);
    assert_eq!(on(&mut s), [false, true]);
}

/// Tools > Edit Template for Wait Cues: the settings open at the Cue Templates page, at the first
/// selected cue's type.
#[test]
fn the_template_of_the_selected_cues_type_is_opened() {
    use openlab_app::ui::settings::Page;
    use strings::menu as m;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    s.menu(m::TOOLS, &m::edit_template("wait"));
    assert!(s.window().settings_open);
    assert_eq!(s.window().settings_page, Page::Templates);
    assert_eq!(s.window().settings.template(), Some("wait"));
}

/// Tools > Paste Levels and Outputs, and Paste Fade Shape: off until a cue that has them is copied,
/// then straight onto those selected cues that take them, one undo each.
#[test]
fn the_copied_cues_levels_and_fade_shape_are_pasted_without_the_sheet() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b"], 5.0);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 2);
    s.add_waits(&[1.0]);
    let ids = list_cues(&s);
    let loud = openlab_app::cues::change(s.store().cue(ids[0]).unwrap(), |kind| {
        kind.levels_mut().unwrap().master_db = -9.0;
        if let CueKind::Audio { fade_in, .. } = kind {
            fade_in.duration = 2.0;
        }
    });
    s.edit(loud.unwrap());
    let items = [m::PASTE_LEVELS, m::PASTE_FADE_SHAPE];
    let on = |s: &mut Screen| {
        menu_items(s, m::TOOLS, &items)
            .iter()
            .map(|i| i.1)
            .collect::<Vec<_>>()
    };
    let got = |s: &Screen| {
        let kind = &s.store().cue(ids[1]).unwrap().kind;
        let CueKind::Audio { fade_in, .. } = kind else {
            panic!("not an Audio cue");
        };
        (kind.levels().unwrap().master_db, fade_in.duration)
    };
    let plain = got(&s);
    select_row(&mut s, ids[0]);
    assert_eq!(on(&mut s), [false, false], "nothing copied");
    s.copy();
    select_row(&mut s, ids[2]);
    assert_eq!(on(&mut s), [false, false], "a Wait takes neither");
    // The Wait among them is left as it is.
    select_row(&mut s, ids[1]);
    let wait = openlab_app::cues::title(s.store(), s.store().cue(ids[2]).unwrap());
    s.click_at(s.row(&wait).center(), SHIFT);
    s.settle();
    assert_eq!(on(&mut s), [true, true]);
    s.menu(m::TOOLS, m::PASTE_LEVELS);
    s.paste();
    s.until("the level", |s| got(s) == (-9.0, plain.1));
    s.menu(m::TOOLS, m::PASTE_FADE_SHAPE);
    s.paste();
    s.until("the fade", |s| got(s) == (-9.0, 2.0));
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| got(s) == (-9.0, plain.1));
    assert_eq!(s.row_names().len(), 3, "no cue is pasted");
}

/// Tools > Highlight Related Cues: the cues the selected one targets, and those that target it, are
/// tinted grey in the list; it stays in Show Mode, and is on when the show is opened again.
#[test]
fn related_cues_are_drawn_grey_while_highlighted() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0, 1.0]);
    s.click_at(s.row("2 \u{b7} cue 2").center(), NONE);
    s.settle();
    s.menu(m::CUES, &m::new_cue("start"));
    let start = s.window().selection.one().unwrap();
    s.edit(Command::SetCueProperty {
        id: start,
        property: CueProperty::Target {
            value: Some(cue_id(2)),
        },
    });
    let grey = openlab_app::ui::theme::Look::of(false)
        .grey
        .gamma_multiply(0.4);
    let dark = openlab_app::ui::theme::Look::of(true)
        .grey
        .gamma_multiply(0.4);
    let tinted = |s: &Screen| -> Vec<openlab_core::CueId> {
        let rows = s.window().rows.all().to_vec();
        let is_grey = |at: Rect| {
            s.h.output().shapes.iter().any(|c| match &c.shape {
                egui::Shape::Rect(r) => {
                    (r.fill == grey || r.fill == dark) && at.contains(r.rect.center())
                }
                _ => false,
            })
        };
        let title = |id| openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
        let ids = rows.iter().map(|r| r.cue);
        ids.filter(|id| is_grey(s.row(&title(*id)))).collect()
    };
    select_row(&mut s, start);
    assert!(tinted(&s).is_empty(), "not switched on");
    s.menu(m::TOOLS, m::HIGHLIGHT_RELATED);
    assert_eq!(tinted(&s), [cue_id(2)], "what it targets");
    select_row(&mut s, cue_id(2));
    assert_eq!(tinted(&s), [start], "what targets it");
    select_row(&mut s, cue_id(3));
    assert!(tinted(&s).is_empty());
    select_row(&mut s, cue_id(2));
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    assert_eq!(tinted(&s), [start], "a show keeps it");
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.store().document.show_mode);

    let file = s.dir.path().join("related.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.open_recent("related");
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    s.until("its cues", |s| s.row_names().len() == 4);
    select_row(&mut s, start);
    assert_eq!(tinted(&s), [cue_id(2)], "kept for the show");
    s.menu(m::TOOLS, m::HIGHLIGHT_RELATED);
    assert!(tinted(&s).is_empty());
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

/// A recent's long folder is cut in its middle, so the folder that tells two shows apart stays
/// readable, and the actions beside the list are drawn whole.
#[test]
fn a_recents_long_folder_keeps_its_end_in_the_launcher() {
    let mut s = Screen::new();
    let folder = "a folder with a long name of its own/another one just as long inside it/act two";
    let folder = s.dir.path().join(folder);
    std::fs::create_dir_all(&folder).unwrap();
    s.click(strings::LAUNCH_NEW);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(folder.join("long.openlab"));
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    resize(&mut s, openlab_app::ui::window::LAUNCHER_SIZE);
    s.settle();
    let drawn: Vec<String> = s.drawn().into_iter().map(|(text, _)| text).collect();
    let cut = |t: &String| t.contains('\u{2026}') && t.ends_with("act two");
    assert!(drawn.iter().any(cut), "{drawn:?}");
    assert!(drawn.iter().any(|t| t == words::LAUNCH_QLAB), "{drawn:?}");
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
    // The notes and the waits of several are the inspector's, which shows the workspace window's cue.
    for key in [Key::O, Key::E] {
        s.key(NONE, key);
        s.type_text("7");
        s.key(NONE, Key::Enter);
    }
    let cue = s.store().cue(ids[2]).unwrap();
    assert_eq!((cue.notes.as_str(), cue.pre_wait), ("", 0.0));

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

/// Load to Time is a bar in the cue toolbar's place: a time typed in it, or its slider let go,
/// loads the standing-by cue; another cue standing by starts it afresh.
#[test]
fn load_to_time_is_a_bar_that_loads_the_standing_by_cue() {
    let mut s = Screen::workspace();
    s.add_waits(&[10.0, 5.0]);
    let names = s.row_names();
    s.click_at(s.row(&names[0]).center(), NONE);
    s.settle();
    let first = s.window().selection.one().unwrap();
    let field = |s: &Screen| {
        let node = (s.h).query_by_role_and_label(Role::TextInput, strings::LOAD_BAR_FIELD);
        node.map(|n| n.accesskit_node().value().unwrap_or_default())
    };
    let cell = |s: &Screen| s.cell_words(&names[0], Field::Duration);
    // Opened, then typed in at the second press; the chosen cue's list stays as it is.
    s.key(CTRL, Key::T);
    assert_eq!(field(&s).as_deref(), Some(""));
    s.key(CTRL, Key::T);
    s.type_text("2.5");
    s.key(NONE, Key::Enter);
    s.until("loaded to 2.5 s", |s| cell(s) == "00:02.50");
    // From the end; then words that are no time, which go back to the last time.
    s.key(CTRL, Key::A);
    s.type_text("-1");
    s.key(NONE, Key::Enter);
    // The engine tells of a time changed on its next tick.
    s.advance(0.2);
    s.until("a second before the end", |s| cell(s) == "00:09.00");
    s.key(CTRL, Key::A);
    s.type_text("soon");
    s.key(NONE, Key::Enter);
    assert_eq!(field(&s).as_deref(), Some("-1"));
    assert!(s.shows(strings::BAD_TIME));
    // The slider, let go in its middle.
    let slider =
        s.h.get_by_role_and_label(Role::Slider, strings::LOAD_BAR_SLIDER);
    let (from, to) = (slider.rect().left_center(), slider.rect().center());
    s.drag(from + eframe::egui::vec2(10.0, 0.0), to);
    s.advance(0.2);
    s.until("half way", |s| cell(s) == "00:05.00");
    assert_eq!(s.store().state(first).state, WireCueState::Loaded);
    // Another cue stands by.
    s.click_at(s.row(&names[1]).center(), NONE);
    s.settle();
    s.until("the field of the cue standing by", |s| {
        field(s).as_deref() == Some("")
    });
    // The keys again, and it is closed from its field.
    s.key(CTRL, Key::T);
    s.key(CTRL, Key::T);
    assert_eq!(field(&s), None);
}

/// The first list, three waits with the first standing by, in the workspace window, and a second
/// list, "b 1" and "b 2", in a list window with its first cue chosen: the list window has the keys.
/// The second list.
fn a_list_in_each_window(s: &mut Screen) -> openlab_core::CueListId {
    use openlab_app::ui::actions::Action;
    s.add_waits(&[30.0, 30.0, 30.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    let first = s.store().workspace().cue_lists[0].name.clone();
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    let mut commands = vec![Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    }];
    for n in 0..2 {
        let mut cue = common::cue(n + 101, CueKind::Wait { duration: 30.0 });
        cue.name = format!("b {}", n + 1);
        commands.push(Command::AddCue {
            at: openlab_core::Position {
                list: other,
                parent: None,
                index: n as usize,
            },
            cue,
            auto_number: false,
        });
    }
    s.edit(Command::Transaction { commands });
    s.click(strings::action(Action::ToggleSidebar));
    s.click("Other");
    s.settle();
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    s.click(&first);
    s.settle();
    s.click_at(s.row("b 1").center(), NONE);
    s.settle();
    assert_eq!(s.row_names().len(), 3, "the workspace window's list");
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"]);
    assert_eq!(theirs(s), ["b 1"]);
    other
}

/// Clicks a row of the workspace window clear of the list window drawn over it.
fn click_main_row(s: &mut Screen, title: &str) {
    let row = s.row(title);
    s.click_at(pos2(row.left() + 100.0, row.center().y), NONE);
    s.settle();
}

/// The titles of the cues chosen in the first list window, in the list's order.
fn theirs(s: &Screen) -> Vec<String> {
    let chosen = s.window().list_windows[0].selection().in_order(s.store());
    let titles = chosen.iter();
    titles
        .map(|id| openlab_app::cues::title(s.store(), s.store().cue(*id).unwrap()))
        .collect()
}

/// The title of the cue standing by in a list.
fn head_of(s: &Screen, list: openlab_core::CueListId) -> Option<String> {
    let cue = s.store().playhead(list)?;
    Some(openlab_app::cues::title(s.store(), s.store().cue(cue)?))
}

/// A delete redone in a list window that shows another list leaves the workspace window's cue
/// chosen and standing by: its next GO starts that cue.
#[test]
fn a_redo_in_a_list_window_leaves_the_workspace_windows_standby() {
    let mut s = Screen::workspace();
    a_list_in_each_window(&mut s);
    s.key(NONE, Key::Delete);
    assert!(!s.shows("b 1"));
    s.key(CTRL, Key::Z);
    assert!(s.shows("b 1"));
    s.key(CTRL | SHIFT, Key::Z);
    s.settle();
    assert!(!s.shows("b 1"));
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"]);
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
    // GO follows the operator back from the list window.
    click_main_row(&mut s, "1 \u{b7} cue 1");
    s.click(strings::action(openlab_app::ui::actions::Action::Go));
    s.until("it plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    assert_eq!(s.store().state(cue_id(3)).state, WireCueState::Idle);
}

/// Cues added, pasted or brought back by a redo in a list window are chosen there and stand by in
/// its list; the workspace window keeps its own.
#[test]
fn cues_made_in_a_list_window_are_chosen_and_stand_by_there() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    let chosen_there = |s: &mut Screen, what: &str| {
        let index = s.store().index();
        let kids = index.kids(openlab_core::CueContainer::List(other)).to_vec();
        assert_eq!(kids.len(), 3, "{what}");
        let chosen = s.window().list_windows[0].selection();
        assert_eq!(chosen.one(), Some(kids[1]), "{what}: after the chosen cue");
        s.until(what, |s| s.store().playhead(other) == Some(kids[1]));
        assert_eq!(s.selected(), ["1 \u{b7} cue 1"], "{what}");
        assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"), "{what}");
    };
    s.copy();
    s.paste();
    s.settle();
    chosen_there(&mut s, "pasted");
    s.key(CTRL, Key::Z);
    s.key(CTRL | SHIFT, Key::Z);
    s.settle();
    chosen_there(&mut s, "redone");
    s.key(CTRL, Key::Z);
    s.click_at(s.row("b 1").center(), NONE);
    s.settle();
    s.key(CTRL, Key::Num2);
    s.settle();
    chosen_there(&mut s, "added");
}

/// With the playhead locked to the selection, undoing an add in a list window leaves nothing chosen
/// there, not the cue after it: the next paste goes to the end of the list, as in the workspace
/// window.
#[test]
fn an_undone_add_in_a_list_window_leaves_nothing_chosen_there() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    s.copy();
    s.paste();
    s.settle();
    let made = s.window().list_windows[0].selection().one().unwrap();
    assert_eq!(s.store().playhead(other), Some(made));
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(theirs(&s), Vec::<String>::new());
    s.paste();
    s.settle();
    let index = s.store().index();
    let kids = index.kids(openlab_core::CueContainer::List(other));
    let chosen = s.window().list_windows[0].selection().one();
    assert_eq!((kids.len(), chosen), (3, kids.last().copied()));
}

/// Paste, then Undo before the playhead's news comes → nothing is chosen, in the workspace window and
/// in a list window: Delete would take the cue after it.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn an_add_undone_before_the_playheads_news_leaves_nothing_chosen() {
    use openlab_core::protocol::{Delete, RuntimeChange, ServerMessage};
    for in_list_window in [false, true] {
        let mut s = Screen::workspace();
        let other = a_list_in_each_window(&mut s);
        if !in_list_window {
            click_main_row(&mut s, "1 \u{b7} cue 1");
        }
        let list = if in_list_window {
            other
        } else {
            s.window().list
        };
        let chosen = |s: &Screen| {
            let window = s.window();
            let selection = if in_list_window {
                window.list_windows[0].selection()
            } else {
                &window.selection
            };
            selection.in_order(s.store())
        };
        s.copy();
        let was = chosen(&s);
        s.h.event(Event::Paste(s.clipboard.clone()));
        s.frame();
        s.wait_unframed("the paste", |_| true);
        // What the engine says from here on is told by hand: the undo and the move to the pasted
        // cue in one frame, the playhead's move on in the next.
        let paused = s.pause_engine();
        s.frame();
        assert_ne!(chosen(&s), was, "the pasted cue");
        let made = chosen(&s)[0];
        assert_ne!(s.store().playhead(list), Some(made), "its news is to come");
        s.key_unanswered(CTRL, Key::Z);
        let index = s.store().index();
        let kids = index.kids(openlab_core::CueContainer::List(list));
        let at = kids.iter().position(|id| *id == made).unwrap();
        let next = kids[at + 1];
        let key = s.window().key;
        let moved = |s: &Screen, rev, cue| ServerMessage::Runtime {
            seq: s.store().runtime_seq() + 1,
            changes: vec![RuntimeChange::Playhead {
                list,
                cue: Some(cue),
                rev,
                active: false,
                by: None,
            }],
        };
        let undone = ServerMessage::ModelChanged {
            revision: s.store().revision() + 1,
            upserts: Vec::new(),
            deletes: vec![Delete::Cue { id: made }],
        };
        let news = moved(&s, 9_000_000_000_000_000, made);
        let app = s.h.state_mut();
        app.window_mut(key).unwrap().playhead_asked.clear();
        let doc = app.client.doc_mut(key).unwrap();
        doc.receive(undone);
        doc.receive(news);
        s.frame();
        assert_eq!(chosen(&s), [], "in a list window: {in_list_window}");
        let news = moved(&s, 9_000_000_000_000_001, next);
        let doc = s.h.state_mut().client.doc_mut(key).unwrap();
        doc.receive(news);
        s.frame();
        s.frame();
        assert_eq!(s.store().playhead(list), Some(next));
        assert_eq!(chosen(&s), [], "in a list window: {in_list_window}");
        drop(paused);
    }
}

/// Another list shown before the engine answers an add, a paste or a redo keeps its own cue chosen
/// and standing by, and what was made is in the list it was asked for in.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_list_shown_before_cues_are_made_in_another_keeps_its_own_standby() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    let first = s.store().workspace().cue_lists[0].name.clone();
    // The list's row in the sidebar: the list window's picker does not show the first list's name.
    let in_sidebar = |s: &Screen, name: &str| {
        let mut rows = s.h.query_all_by_role_and_label(Role::ListItem, name);
        rows.next().unwrap().rect().center()
    };
    for what in ["add", "paste", "redo"] {
        click_main_row(&mut s, "1 \u{b7} cue 1");
        s.copy();
        if what == "redo" {
            s.click(strings::kind("memo"));
            s.settle();
            s.key(CTRL, Key::Z);
            s.settle();
        }
        // An undone add leaves the cue after it standing by.
        let (before, standby) = (s.row_names().len(), s.standby());
        let paused = s.pause_engine();
        match what {
            "add" => s.click(strings::kind("memo")),
            "paste" => {
                s.h.event(Event::Paste(s.clipboard.clone()));
                s.frame();
            }
            _ => s.key_unanswered(CTRL | SHIFT, Key::Z),
        }
        let to = in_sidebar(&s, "Other");
        s.click_at(to, NONE);
        drop(paused);
        s.settle();
        s.settle();
        assert_eq!(s.window().list, other);
        assert_eq!(s.selected(), ["b 1"], "{what}");
        assert_eq!(s.standby().as_deref(), Some("b 1"), "{what}");
        let to = in_sidebar(&s, &first);
        s.click_at(to, NONE);
        s.settle();
        assert_eq!(s.row_names().len(), before + 1, "{what}");
        assert_eq!(s.standby(), standby, "{what}");
        assert_eq!(s.selected(), standby.as_slice(), "{what}");
    }
}

/// In a list window too, a choice changed back before the engine answers stands by, whether it is
/// clicked or made with an arrow.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_choice_changed_back_in_a_list_window_before_the_engine_answers_stands_by() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    for by_key in [false, true] {
        let paused = s.pause_engine();
        s.click_at(s.row("b 2").center(), NONE);
        if by_key {
            s.key_unanswered(NONE, Key::ArrowUp);
        } else {
            s.click_at(s.row("b 1").center(), NONE);
        }
        drop(paused);
        s.settle();
        s.settle();
        assert_eq!(theirs(&s), ["b 1"], "by key: {by_key}");
        assert_eq!(head_of(&s, other).as_deref(), Some("b 1"), "{by_key}");
    }
}

/// Select Cue's choice of the playhead's cue, asked with a list window in front, is the workspace
/// window's, as the Mac's: it keeps its list, and the cue is the one standing by when the button is
/// pressed, not when the sheet came up.
#[test]
fn the_playheads_cue_chosen_from_a_list_window_is_the_workspace_windows() {
    let mut s = Screen::workspace();
    a_list_in_each_window(&mut s);
    s.key(CTRL, Key::J);
    // Moved meanwhile from elsewhere, as by OSC.
    let (key, list) = (s.window().key, s.window().list);
    let to = openlab_core::protocol::TransportAction::SetPlayhead {
        list,
        cue: Some(cue_id(2)),
    };
    s.h.state_mut().client.transport(key, to);
    s.until("it has moved", |s| {
        s.store().playhead(list) == Some(cue_id(2))
    });
    s.click(strings::PROMPT_PLAYHEAD);
    s.settle();
    assert_eq!(s.row_names().len(), 3, "its own list still");
    assert_eq!(s.selected(), ["2 \u{b7} cue 2"]);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
}

/// Renumber asked in a list window renumbers that window's cues.
#[test]
fn renumber_from_a_list_window_renumbers_its_own_cues() {
    let mut s = Screen::workspace();
    chosen_in_both(&mut s, 0, 2);
    s.key(CTRL, Key::R);
    assert!(s.shows(strings::RENUMBER_TITLE));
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
    let mut s = Screen::workspace_with_display();
    let movie = s.dir.path().join("clip.mov");
    if let Err(why) = common::make_movie(&host, &movie, "h264", 100, 25) {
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

// The Mic cue (CT-02, AUD-20; QLab 5 manual pp. 105-108, 186-188): the Windows half of each of its
// flows, on the engine's virtual audio inputs, which carry a steady 0.25 (-12 dBFS) on every input
// while a Mic cue reads them.

use openlab_app::strings::settings as words;
use openlab_core::protocol::Request;
use openlab_core::{CueId, CueListId, InputDevice, InputPatchId, MicrophoneAccess};

const DESK: &str = "Desk";

/// Whether every open workspace lists the input `name`.
fn lists_input(s: &Screen, name: &str) -> bool {
    s.h.state().client.docs().iter().all(|d| {
        let list = d.store.input_devices.as_ref();
        list.is_some_and(|l| l.devices.iter().any(|e| e.name == name))
    })
}

/// A virtual audio input with `channels` inputs is plugged in, and every open workspace has
/// heard of it.
fn plug_input(s: &mut Screen, name: &str, channels: u16) {
    let name = name.to_owned();
    s.request(Request::InputPlug {
        name: name.clone(),
        channels,
    })
    .unwrap();
    s.until("the app lists the input", |s| lists_input(s, &name));
}

fn unplug_input(s: &mut Screen, name: &str) {
    let asked = Request::InputUnplug {
        name: name.to_owned(),
    };
    s.request(asked).unwrap();
    s.until("the app no longer lists the input", |s| {
        s.h.state().client.docs().iter().all(|d| {
            let list = d.store.input_devices.as_ref();
            list.is_none_or(|l| l.devices.iter().all(|e| e.name != name))
        })
    });
}

/// The microphone access the system gives from now on, and the workspace has heard of it.
fn input_access(s: &mut Screen, access: MicrophoneAccess) {
    s.request(Request::InputAccess { access }).unwrap();
    s.until("the app knows the access", |s| {
        s.store()
            .input_devices
            .as_ref()
            .is_some_and(|l| l.access == access)
    });
}

/// A Mic cue added with Ctrl+2 after the selection: selected, its id.
fn add_mic(s: &mut Screen) -> CueId {
    let before = s.row_names().len();
    s.key(CTRL, Key::Num2);
    s.until("a Mic cue", |s| s.row_names().len() == before + 1);
    s.settle();
    s.window().selection.one().unwrap()
}

/// A new workspace with `DESK` plugged in first (the engine gives the workspace an input patch on
/// each input it lists), a Mic cue on its patch and the first output patch, shown on its I/O tab.
fn mic_on(channels: u16) -> (Screen, CueId) {
    let mut s = Screen::new();
    plug_input(&mut s, DESK, channels);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    let id = add_mic(&mut s);
    tab(&mut s, "I/O");
    s.until("a playable cue that the I/O tab knows the input of", |s| {
        s.store().problems(id).is_empty() && mic(s, id).0.is_some() && lists_input(s, DESK)
    });
    (s, id)
}

/// What a Mic cue reads: its input patch, channels and first input.
fn mic(s: &Screen, id: CueId) -> (Option<InputPatchId>, u16, u16) {
    match &s.store().cue(id).unwrap().kind {
        CueKind::Mic {
            input_patch,
            channels,
            first_channel,
            ..
        } => (*input_patch, *channels, *first_channel),
        other => panic!("not a Mic cue: {other:?}"),
    }
}

fn tab(s: &mut Screen, name: &str) {
    let at = s.h.get_by_role_and_label(Role::Tab, name).rect();
    s.click_at(at.center(), NONE);
    s.settle();
}

/// What a pop-up shows.
fn shown_in(s: &Screen, popup: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::ComboBox, popup);
    node.accesskit_node().value().unwrap_or_default()
}

fn enabled(s: &Screen, role: Role, name: &str) -> bool {
    !s.h.get_by_role_and_label(role, name)
        .accesskit_node()
        .is_disabled()
}

/// Opens a pop-up and chooses an item of its menu (in turn, for a submenu's item).
fn choose_in(s: &mut Screen, popup: &str, items: &[&str]) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, popup).rect();
    s.click_at(at.center(), NONE);
    for item in items {
        // The menu is drawn last: the cue-type row may have a button of the same name.
        let at =
            s.h.query_all_by_role_and_label(Role::Button, item)
                .last()
                .or_else(|| s.h.query_by_role_and_label(Role::MenuItem, item))
                .unwrap_or_else(|| panic!("{popup} offers no {item}"))
                .rect();
        s.click_at(at.center(), NONE);
    }
    s.settle();
}

/// The numbers a pop-up of numbers offers, opened and closed again.
fn numbers_offered(s: &mut Screen, popup: &str) -> Vec<u16> {
    let at = s.h.get_by_role_and_label(Role::ComboBox, popup).rect();
    s.click_at(at.center(), NONE);
    let mut offered: Vec<u16> =
        s.h.query_all_by_role(Role::Button)
            .filter_map(|n| n.accesskit_node().label()?.parse().ok())
            .collect();
    offered.sort_unstable();
    s.click_at(at.center(), NONE);
    s.settle();
    offered
}

/// A cue's problem in the app's words.
fn problem_words(s: &Screen, id: CueId) -> Vec<String> {
    let label = openlab_app::ui::warnings::labeler(s.store());
    s.store()
        .problems(id)
        .iter()
        .map(|p| strings::problem(p, "mic", &label))
        .collect()
}

/// Whether the tooltip of the row's status column says `words`: the pointer rests there until it
/// shows, and is then moved away.
fn tip_says(s: &mut Screen, id: CueId, words: &str) -> bool {
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    let row = s.row(&title);
    let before = s.h.query_all_by_label_contains(words).count();
    s.h.event(Event::PointerMoved(pos2(row.left() + 20.0, row.center().y)));
    let mut said = false;
    for _ in 0..90 {
        s.frame();
        if s.h.query_all_by_label_contains(words).count() > before {
            said = true;
            break;
        }
    }
    s.h.event(Event::PointerMoved(pos2(2.0, 2.0)));
    s.frame();
    said
}

/// Whether the Warnings page lists `words`; the page is then put away, as with its close box.
fn warnings_say(s: &mut Screen, words: &str) -> bool {
    s.key(CTRL, Key::B);
    s.until("the status window", |s| s.window().warnings_open);
    let said = s.shows(words);
    let key = key_of(s);
    s.h.state_mut().window_mut(key).unwrap().warnings_open = false;
    s.settle();
    said
}

/// Selects a cue's row, as GO moves the selection on past it.
fn select_row(s: &mut Screen, id: CueId) {
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    let at = s.row(&title).center();
    s.click_at(at, NONE);
    s.settle();
}

fn playing(s: &Screen, id: CueId) -> bool {
    s.store().state(id).state == WireCueState::Running
}

/// Moves device time on until `done`, a tenth of a second at a time.
fn play_until(s: &mut Screen, what: &str, mut done: impl FnMut(&Screen) -> bool) {
    for _ in 0..100 {
        if done(s) {
            return;
        }
        s.advance(0.1);
    }
    panic!("never came: {what}");
}

/// How full the Levels tab's meter bar for an output is, from 0 to 1.
fn meter_fill(s: &Screen, output: u32) -> f64 {
    let name = format!("Meter, output {output}");
    let node =
        s.h.query_all_by_label_contains(&name)
            .next()
            .unwrap_or_else(|| panic!("no {name}"));
    node.accesskit_node().numeric_value().unwrap_or(-1.0)
}

/// The fill a level of `db` draws.
fn fill_of(db: f32) -> f64 {
    f64::from((db + 60.0) / 60.0)
}

/// The peaks the engine last sent for a cue's outputs.
fn peaks(s: &Screen, id: CueId) -> Vec<f32> {
    let meters = &s.store().meters.cues;
    meters
        .iter()
        .find(|m| m.cue == id)
        .map(|m| m.peaks.clone())
        .unwrap_or_default()
}

/// The engine meters `levels` (linear) on a cue's first outputs, and the Levels tab's bars show
/// them: at it just after a meter message, falling from it between (on the app's own clock).
fn metered(s: &mut Screen, id: CueId, levels: &[f32]) {
    let near = |p: f32, level: f32| (p - level).abs() < level * 0.1;
    s.until("the engine meters the levels", |s| {
        s.advance(0.1);
        let peaks = peaks(s, id);
        peaks.len() >= levels.len() && peaks.iter().zip(levels).all(|(p, l)| near(*p, *l))
    });
    // A bar holds what came and falls from a louder level a frame at a time, so it is looked at
    // in the frame that takes in a meter message, and device time moves on until one shows the
    // levels.
    let mut seen = s.store().meters.count;
    s.until("the bars show the levels", |s| {
        let count = s.store().meters.count;
        if count == seen {
            s.nudge(0.02);
            return false;
        }
        seen = count;
        levels.iter().enumerate().all(|(o, level)| {
            let top = fill_of(20.0 * level.log10()) + 0.01;
            let fill = meter_fill(s, o as u32 + 1);
            fill <= top && fill > top - 0.1
        })
    });
}

/// Add a Mic cue: the Cues menu, Ctrl+2, the toolbox and the toolbar's button beside Audio each
/// add one after the selection, selected; untitled, broken for want of an input patch (the
/// status tooltip says so), its Duration typed and its tabs the Mac's.
#[test]
fn add_a_mic_cue() {
    let mut s = Screen::workspace();
    assert!(s.store().workspace().input_patches.is_empty(), "no input");
    s.menu(strings::menu::CUES, &strings::menu::new_cue("mic"));
    s.until("a Mic cue", |s| s.row_names().len() == 1);
    let id = s.window().selection.one().unwrap();
    let cue = s.store().cue(id).unwrap();
    assert!(matches!(cue.kind, CueKind::Mic { .. }));
    assert_eq!(cue.name, "", "untitled");
    assert_eq!(s.row_names(), ["1 \u{b7} Mic"]);
    s.until("broken with no input patch", |s| {
        s.store().state(id).state == WireCueState::Broken
    });
    let words = problem_words(&s, id);
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(words[0].starts_with("No audio input patch"), "{words:?}");
    assert!(tip_says(&mut s, id, &words[0]));
    tab(&mut s, "Basics");
    assert!(enabled(&s, Role::TextInput, strings::DURATION));
    assert_eq!(field_text(&s, strings::DURATION), "00:00.000");
    for name in ["Basics", "Triggers", "I/O", "Levels", "Trim", "Audio FX"] {
        assert!(
            s.h.query_by_role_and_label(Role::Tab, name).is_some(),
            "{name}"
        );
    }

    // Ctrl+2, the toolbar's second button of its first group and a double click in the toolbox
    // each add another after the one selected.
    s.key(CTRL, Key::Num2);
    s.until("a second", |s| s.row_names().len() == 2);
    let toolbar = all_at(&s, strings::kind("mic"))[0];
    s.click_at(toolbar.center(), NONE);
    s.until("a third", |s| s.row_names().len() == 3);
    s.key(CTRL, Key::K);
    // The last over the inspector, whose Basics has the cue's type beside its name.
    let under = s.at("Basics").top();
    let mut named = all_at(&s, strings::kind("mic"));
    named.retain(|at| at.top() < under);
    let toolbox = *named.last().unwrap();
    s.double_click_at(toolbox.center());
    s.until("a fourth", |s| s.row_names().len() == 4);
    let cues = &s.store().workspace().cue_lists[0].cues;
    assert!(cues.iter().all(|c| matches!(c.kind, CueKind::Mic { .. })));
    assert_eq!(
        s.window().selection.one(),
        Some(cues[3].id),
        "the last added"
    );
}

/// Set the input and output on the I/O tab: the input pop-up lists the patch with its device; the
/// channel menu stops at the device's inputs and at 24; the first input leaves room; none breaks
/// the cue, a patch mends it; the output's format line; each Edit opens its settings.
#[test]
fn set_the_input_and_output_on_the_io_tab() {
    let (mut s, id) = mic_on(8);
    let patch = &s.store().workspace().input_patches[0];
    assert_eq!(patch.name, DESK);
    let item = strings::mic_patch_item(DESK, DESK);
    assert_eq!(shown_in(&s, strings::MIC_INPUT), item);
    choose_in(&mut s, strings::MIC_INPUT, &[strings::IO_PATCH_NONE]);
    s.until("broken with no input patch", |s| {
        s.store().state(id).state == WireCueState::Broken
    });
    let words = problem_words(&s, id);
    assert!(s.shows(&words[0]), "the inspector says why");
    choose_in(&mut s, strings::MIC_INPUT, &[&item]);
    s.until("playable again", |s| s.store().problems(id).is_empty());
    assert!(!s.shows(&words[0]));
    assert_eq!(
        numbers_offered(&mut s, strings::MIC_CHANNELS),
        (1..=8).collect::<Vec<_>>()
    );
    assert!(s.shows(&strings::mic_inputs(8)));
    choose_in(&mut s, strings::MIC_CHANNELS, &["3"]);
    s.until("three channels", |s| mic(s, id).1 == 3);
    assert_eq!(
        numbers_offered(&mut s, strings::MIC_FROM),
        (1..=6).collect::<Vec<_>>()
    );
    choose_in(&mut s, strings::MIC_FROM, &["6"]);
    s.until("from input 6", |s| mic(s, id).2 == 6);
    // More channels than leave room after it: the first input moves down so they fit.
    choose_in(&mut s, strings::MIC_CHANNELS, &["4"]);
    s.until("four from input 5", |s| {
        mic(s, id).1 == 4 && mic(s, id).2 == 5
    });
    // The output: the workspace's patch and its device's format; none breaks the cue.
    s.until("the output format line", |s| {
        s.h.query_all_by_label_contains(&strings::patch_outputs(2))
            .next()
            .is_some()
    });
    let output = shown_in(&s, strings::OUTPUT_PATCH);
    choose_in(&mut s, strings::OUTPUT_PATCH, &[strings::IO_PATCH_NONE]);
    s.until("broken with no output patch", |s| {
        s.store().state(id).state == WireCueState::Broken
    });
    choose_in(&mut s, strings::OUTPUT_PATCH, &[&output]);
    s.until("playable", |s| s.store().problems(id).is_empty());
    // A device with more inputs than a Mic cue takes: the menu stops at 24.
    plug_input(&mut s, "Big", 30);
    let edits = all_at(&s, strings::EDIT_PATCH);
    s.click_at(edits[0].center(), NONE);
    s.until("Audio Inputs", |s| {
        s.window().settings_open
            && s.window().settings_page == openlab_app::ui::settings::Page::AudioInputs
    });
    let device = words::row_field(words::COL_INPUT_DEVICE, 0);
    choose_in(&mut s, &device, &[&words::input_device("Big", 30)]);
    s.until("the patch reads Big", |s| {
        s.store().workspace().input_patches[0].device == InputDevice::Named { name: "Big".into() }
    });
    s.click(words::DONE);
    s.settle();
    assert_eq!(
        numbers_offered(&mut s, strings::MIC_CHANNELS),
        (1..=24).collect::<Vec<_>>()
    );
    // The pop-up's settings item opens them too, and the cue keeps its patch.
    let reading = mic(&s, id).0;
    choose_in(&mut s, strings::MIC_INPUT, &[strings::MIC_SETTINGS]);
    assert!(s.window().settings_open);
    assert_eq!(mic(&s, id).0, reading);
    s.click(words::DONE);
    s.settle();
    assert_eq!(
        shown_in(&s, strings::MIC_INPUT),
        strings::mic_patch_item(DESK, "Big")
    );
    // The output's Edit opens its patch's editor.
    let patch = s.store().workspace().patches[0].name.clone();
    let edits = all_at(&s, strings::EDIT_PATCH);
    s.click_at(edits[1].center(), NONE);
    s.until("the patch editor", |s| {
        s.shows(&strings::settings::patch_editor_title(&patch))
    });
    assert!(!s.window().settings_open, "the editor alone");
}

/// Create an input patch from the cue: the pop-up's new-patch submenu lists this computer's
/// inputs (not one with no inputs); a device chosen makes a patch on it that the cue reads, one
/// undo step, listed on Audio Inputs with its device and inputs.
#[test]
fn create_an_input_patch_from_the_cue() {
    let mut s = Screen::workspace();
    let id = add_mic(&mut s);
    tab(&mut s, "I/O");
    plug_input(&mut s, DESK, 2);
    choose_in(
        &mut s,
        strings::MIC_INPUT,
        &[strings::MIC_NEW_PATCH, &strings::input_system_now(DESK)],
    );
    s.until("a patch on the system input", |s| {
        s.store().workspace().input_patches.len() == 1
    });
    // Undone, both go; the device itself chosen next.
    s.key(CTRL, Key::Z);
    s.until("one undo takes both back", |s| {
        s.store().workspace().input_patches.is_empty() && mic(s, id).0.is_none()
    });
    choose_in(&mut s, strings::MIC_INPUT, &[strings::MIC_NEW_PATCH, DESK]);
    s.until("a patch on Desk that the cue reads", |s| {
        let patches = &s.store().workspace().input_patches;
        patches.len() == 1
            && mic(s, id).0 == Some(patches[0].id)
            && patches[0].device == InputDevice::Named { name: DESK.into() }
    });
    assert_eq!(
        shown_in(&s, strings::MIC_INPUT),
        strings::mic_patch_item(DESK, DESK)
    );
    s.until("playable", |s| s.store().problems(id).is_empty());
    choose_in(&mut s, strings::MIC_INPUT, &[strings::MIC_SETTINGS]);
    let name = words::row_field(words::COL_NAME, 0);
    assert_eq!(field_text(&s, &name), DESK);
    let device = words::row_field(words::COL_INPUT_DEVICE, 0);
    assert_eq!(shown_in(&s, &device), words::input_device(DESK, 2));
}

/// Start a Mic cue and hear it: GO plays it with its time counting and no end, Active Cues lists
/// it, and its Levels meters read the input's level on each routed output.
#[test]
fn start_a_mic_cue_and_hear_it() {
    let (mut s, id) = mic_on(2);
    choose_in(&mut s, strings::MIC_CHANNELS, &["2"]);
    s.until("two channels", |s| mic(s, id).1 == 2);
    s.key(NONE, Key::Space);
    play_until(&mut s, "playing", |s| playing(s, id));
    s.advance(1.0);
    s.until("a second in", |s| s.store().progress[&id].elapsed >= 0.9);
    let progress = s.store().progress[&id];
    assert_eq!(progress.remaining, None, "no end");
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    assert!(s.shows(&format!("{title}, playing")));
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(&strings::active_count_tab(1));
    assert!(s.shows(&format!("{}: {title}", strings::PANIC_CUE)));
    // GO moved the selection past the one cue: the operator goes back to it.
    select_row(&mut s, id);
    tab(&mut s, "Levels");
    metered(&mut s, id, &[0.25, 0.25]);
}

/// Stop, panic and a set duration: Stop and Panic end it and the row goes back to idle; with 5 s
/// typed it ends itself at 5 s; a Fade cue aimed at it fades it and stops it.
#[test]
fn stop_panic_and_a_set_duration() {
    let (mut s, id) = mic_on(2);
    s.key(NONE, Key::Space);
    play_until(&mut s, "playing", |s| playing(s, id));
    select_row(&mut s, id);
    s.key(NONE, Key::S);
    play_until(&mut s, "stopped", |s| {
        s.store().state(id).state == WireCueState::Idle
    });
    select_row(&mut s, id);
    s.key(NONE, Key::Space);
    play_until(&mut s, "playing again", |s| playing(s, id));
    s.key(NONE, Key::Escape);
    play_until(&mut s, "panicked", |s| {
        s.store().state(id).state == WireCueState::Idle
    });
    select_row(&mut s, id);
    tab(&mut s, "Basics");
    type_in(&mut s, strings::DURATION, "5");
    s.until("five seconds", |s| {
        matches!(s.store().cue(id).unwrap().kind, CueKind::Mic { duration, .. } if duration == 5.0)
    });
    s.key(NONE, Key::Space);
    play_until(&mut s, "playing", |s| playing(s, id));
    s.advance(4.5);
    assert!(playing(&s, id), "not yet");
    play_until(&mut s, "it ended at five seconds", |s| !playing(s, id));
    // A Fade cue added with the Mic cue selected aims at it; its main level ticked to -20, the
    // target stopped when done.
    select_row(&mut s, id);
    s.menu(strings::menu::CUES, &strings::menu::new_cue("fade"));
    s.until("a Fade", |s| s.row_names().len() == 2);
    let fade = s.window().selection.one().unwrap();
    let cue = s.store().cue(fade).unwrap();
    assert!(matches!(cue.kind, CueKind::Fade { target: Some(t), .. } if t == id));
    let change = openlab_app::cues::change(cue, |kind| {
        if let CueKind::Fade {
            levels,
            stop_target_when_done,
            ..
        } = kind
        {
            levels.master_db = Some(-20.0);
            *stop_target_when_done = true;
        }
    })
    .unwrap();
    let key = key_of(&s);
    s.h.state_mut().client.edit(key, change, None);
    s.settle();
    assert!(s.store().problems(fade).is_empty());
    select_row(&mut s, id);
    s.key(NONE, Key::Space);
    play_until(&mut s, "the Mic cue plays", |s| playing(s, id));
    select_row(&mut s, fade);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert_eq!(s.store().state(id).state, WireCueState::Fading);
    play_until(
        &mut s,
        "the Fade stopped it before its own five seconds",
        |s| s.store().state(id).state == WireCueState::Idle,
    );
}

/// Levels, trims and routing while playing: an input row per channel, the second routed to the
/// second output; a crosspoint, an input level and a trim typed in their boxes are heard at once,
/// each on the output it feeds, and the meters follow; Trim has the outputs.
#[test]
fn levels_trims_and_routing_while_playing() {
    let (mut s, id) = mic_on(2);
    choose_in(&mut s, strings::MIC_CHANNELS, &["2"]);
    s.until("two channels, the second routed to output 2", |s| {
        let levels = s.store().cue(id).unwrap().kind.levels().unwrap().clone();
        mic(s, id).1 == 2
            && levels
                .crosspoints
                .iter()
                .any(|c| c.input == 1 && c.output == 1)
    });
    tab(&mut s, "Levels");
    s.key(NONE, Key::Space);
    play_until(&mut s, "playing", |s| playing(s, id));
    select_row(&mut s, id);
    metered(&mut s, id, &[0.25, 0.25]);
    let levels = |s: &Screen| s.store().cue(id).unwrap().kind.levels().unwrap().clone();
    // Channel 1's crosspoint to output 1, 6 dB down: output 1 at half, output 2 as it was.
    type_level(&mut s, &strings::level_route(1, 1), "-6");
    s.until("the crosspoint is stored", |s| {
        levels(s)
            .crosspoints
            .iter()
            .any(|c| c.input == 0 && c.output == 0 && c.db == -6.0)
    });
    metered(&mut s, id, &[0.125, 0.25]);
    // Channel 2's input level, 6 dB down: output 2 at half.
    type_level(&mut s, &strings::level_input(2), "-6");
    s.until("the input level is stored", |s| {
        levels(s).input_db.get(1) == Some(&-6.0)
    });
    metered(&mut s, id, &[0.125, 0.125]);
    // Output 1's trim, 6 dB down: output 1 at a quarter.
    tab(&mut s, "Trim");
    assert!(
        s.h.query_all_by_label_contains("Meter, output 2")
            .next()
            .is_some()
    );
    type_level(&mut s, &strings::level_output(1), "-6");
    s.until("the trim is stored", |s| {
        levels(s).output_trim_db.first() == Some(&-6.0)
    });
    metered(&mut s, id, &[0.0625, 0.125]);
    assert!(playing(&s, id));
}

/// Types `text` in a level's box as the operator does: a double-click opens it with the old text
/// selected, so typing replaces it, and Enter takes it.
fn type_level(s: &mut Screen, name: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::SpinButton, name).rect();
    s.double_click_at(at.center());
    s.type_text(text);
    s.key(NONE, Key::Enter);
    s.settle();
}

/// Broken reasons: no input patch, no output patch, more channels than the device has, the
/// device gone; each in words of its own in the row's tooltip, the inspector and the Warnings
/// list, and gone when put right.
#[test]
fn broken_reasons() {
    let (mut s, id) = mic_on(1);
    let mut seen: Vec<String> = Vec::new();
    let mut broken = |s: &mut Screen, what: &str| {
        play_until(s, what, |s| !s.store().problems(id).is_empty());
        let words = problem_words(s, id);
        assert_eq!(words.len(), 1, "{what}: {words:?}");
        let words = words[0].clone();
        assert!(
            !seen.contains(&words),
            "{what} has words of its own: {words}"
        );
        assert!(s.shows(&words), "{what}: the inspector says it");
        // The tooltip names the cue first, then its state and why.
        let named = openlab_app::ui::warnings::labeler(s.store())(strings::problems::Item::Cue(id));
        let tip = format!("{named}\nBroken: {words}");
        assert!(tip_says(s, id, &tip), "{what}: the tooltip says it");
        assert!(warnings_say(s, &words), "{what}: Warnings says it");
        seen.push(words);
    };
    choose_in(&mut s, strings::MIC_INPUT, &[strings::IO_PATCH_NONE]);
    broken(&mut s, "no input patch");
    choose_in(
        &mut s,
        strings::MIC_INPUT,
        &[&strings::mic_patch_item(DESK, DESK)],
    );
    let output = shown_in(&s, strings::OUTPUT_PATCH);
    choose_in(&mut s, strings::OUTPUT_PATCH, &[strings::IO_PATCH_NONE]);
    broken(&mut s, "no output patch");
    choose_in(&mut s, strings::OUTPUT_PATCH, &[&output]);
    s.until("playable", |s| s.store().problems(id).is_empty());
    // Two channels on the one-input device: only settable from elsewhere (the menu stops at 1).
    assert_eq!(numbers_offered(&mut s, strings::MIC_CHANNELS), [1]);
    let cue = s.store().cue(id).unwrap();
    let two = openlab_app::cues::change(cue, |kind| {
        if let CueKind::Mic { channels, .. } = kind {
            *channels = 2;
        }
    })
    .unwrap();
    let key = key_of(&s);
    s.h.state_mut().client.edit(key, two, None);
    s.settle();
    broken(&mut s, "two channels on a one-input device");
    assert_eq!(
        shown_in(&s, strings::MIC_CHANNELS),
        "2",
        "the cue's own count is shown"
    );
    choose_in(&mut s, strings::MIC_CHANNELS, &["1"]);
    s.until("playable", |s| s.store().problems(id).is_empty());
    unplug_input(&mut s, DESK);
    broken(&mut s, "the device gone");
    assert!(seen.last().unwrap().contains(DESK), "names the device");
    plug_input(&mut s, DESK, 1);
    play_until(&mut s, "playable once it is back", |s| {
        s.store().problems(id).is_empty()
    });
}

/// A Mic cue with no output patch says so without a word of a file: it has none.
#[test]
fn no_output_patch_reason_is_the_mic_cues_own() {
    let (mut s, id) = mic_on(1);
    choose_in(&mut s, strings::OUTPUT_PATCH, &[strings::IO_PATCH_NONE]);
    play_until(&mut s, "broken with no output patch", |s| {
        !s.store().problems(id).is_empty()
    });
    let words = problem_words(&s, id)[0].clone();
    assert!(
        words.contains("No output patch is chosen") && !words.to_lowercase().contains("file"),
        "{words}"
    );
    assert!(s.shows(&words), "the I/O tab says it");
    assert!(tip_says(&mut s, id, &words), "the tooltip says it");
    assert!(warnings_say(&mut s, &words), "Warnings says it");
}

/// The reason for an input device that is not connected says GO plays the cue once it is, as the
/// paused cue's tooltip does: nothing restarts by itself.
#[test]
fn gone_input_device_reason_says_go_plays_it() {
    let (mut s, id) = mic_on(1);
    unplug_input(&mut s, DESK);
    play_until(&mut s, "broken with the device gone", |s| {
        !s.store().problems(id).is_empty()
    });
    let words = problem_words(&s, id)[0].clone();
    assert!(words.contains("GO plays the cue"), "{words}");
    assert!(!words.contains("plays again"), "{words}");
    assert!(s.shows(&words), "the I/O tab says it");
    assert!(warnings_say(&mut s, &words), "Warnings says it");
}

/// At the least window the Levels tab's two input rows lie whole above the window's foot: the
/// second is not cut off under it.
#[test]
fn levels_tab_at_the_least_window_shows_both_input_rows() {
    let (mut s, id) = mic_on(2);
    choose_in(&mut s, strings::MIC_CHANNELS, &["2"]);
    s.until("two channels", |s| mic(s, id).1 == 2);
    resize(&mut s, openlab_app::ui::window::MIN_SIZE);
    select_row(&mut s, id);
    tab(&mut s, "Levels");
    let foot = s.h.get_by_label(&strings::cue_count(1, 1, 0)).rect().top();
    for input in [1, 2] {
        let rect =
            s.h.get_by_role_and_label(Role::SpinButton, &strings::level_input(input))
                .rect();
        assert!(rect.bottom() <= foot, "input {input} {rect:?} under {foot}");
    }
}

/// A Mic cue of six, then eight, inputs at the least window: every fader keeps its least height,
/// so it can still be dragged, and the wheel scrolls the board until each input row has been
/// shown whole inside its scroll bar's span, the last at the foot.
#[test]
fn a_tall_levels_board_scrolls_to_its_last_row_at_the_least_window() {
    let (mut s, id) = mic_on(8);
    resize(&mut s, openlab_app::ui::window::MIN_SIZE);
    for n in [6_u32, 8] {
        tab(&mut s, "I/O");
        choose_in(&mut s, strings::MIC_CHANNELS, &[&n.to_string()]);
        s.until("the channels", |s| u32::from(mic(s, id).1) == n);
        select_row(&mut s, id);
        tab(&mut s, "Levels");
        let faders: Vec<_> =
            s.h.get_all_by_role(Role::Slider)
                .filter(|f| {
                    f.accesskit_node()
                        .label()
                        .is_some_and(|l| l.ends_with("level fader"))
                })
                .map(|f| f.rect())
                .collect();
        assert_eq!(
            faders.len(),
            3,
            "{n} inputs: the main fader and two outputs'"
        );
        for f in &faders {
            // The least fader height, room for the knob to travel.
            assert!(f.height() >= 48.0, "{n} inputs: a fader of {f:?}");
        }
        let right = faders.iter().map(|f| f.right()).fold(f32::MIN, f32::max);
        // The board's bar is right of its faders and under the inspector's tabs.
        let tabs =
            s.h.get_by_role_and_label(Role::Tab, "Levels")
                .rect()
                .bottom();
        let span = |s: &Screen| {
            s.h.get_all_by_role(Role::ScrollBar)
                .map(|b| b.rect())
                .find(|b| b.height() > b.width() && b.left() > right && b.top() >= tabs)
                .map(|b| b.y_range())
        };
        let shown =
            span(&s).unwrap_or_else(|| panic!("{n} inputs: no scroll bar beside the board"));
        let row = |s: &Screen, i: u32| {
            s.h.get_by_role_and_label(Role::SpinButton, &strings::level_input(i))
                .rect()
        };
        // Over the board, inside what it shows.
        let over = eframe::egui::pos2(faders[0].center().x, shown.center());
        let wheel = |s: &mut Screen, dy: f32| {
            s.h.event(eframe::egui::Event::PointerMoved(over));
            let phase = if dy == 0.0 {
                eframe::egui::TouchPhase::End
            } else {
                eframe::egui::TouchPhase::Move
            };
            s.h.event(eframe::egui::Event::MouseWheel {
                unit: eframe::egui::MouseWheelUnit::Point,
                delta: eframe::egui::vec2(0.0, dy),
                phase,
                source: eframe::egui::MouseWheelSource::Wheel,
                modifiers: NONE,
            });
            s.frame();
        };
        // Back to the top, where the last board was left scrolled.
        for _ in 0..40 {
            wheel(&mut s, 10.0);
        }
        wheel(&mut s, 0.0);
        s.settle();
        let mut whole = std::collections::BTreeSet::new();
        for _ in 0..200 {
            for i in 1..=n {
                let r = row(&s, i);
                if r.top() >= shown.min - 0.5 && r.bottom() <= shown.max + 0.5 {
                    whole.insert(i);
                }
            }
            if whole.contains(&n) {
                break;
            }
            wheel(&mut s, -10.0);
        }
        wheel(&mut s, 0.0);
        s.settle();
        assert_eq!(
            whole,
            (1..=n).collect(),
            "{n} inputs: every row shown whole in {shown:?}"
        );
        assert_eq!(span(&s), Some(shown), "{n} inputs: the board's span stays");
    }
}

/// Unplugged input device: the playing cue stops and shows paused by the loss, another cue plays
/// on, Warnings names the input; plugged back, nothing starts by itself and GO plays it again.
#[test]
fn unplugged_input_device() {
    let (mut s, id) = mic_on(2);
    s.add_waits(&[60.0]);
    select_row(&mut s, id);
    s.key(NONE, Key::Space);
    s.key(NONE, Key::Space);
    let wait = s.store().workspace().cue_lists[0].cues[1].id;
    play_until(&mut s, "both playing", |s| {
        playing(s, id) && playing(s, wait)
    });
    unplug_input(&mut s, DESK);
    play_until(&mut s, "paused by the loss", |s| {
        let run = s.store().state(id);
        run.state == WireCueState::Paused
            && run.reason == Some(openlab_core::protocol::WireBrokenReason::DeviceLost)
    });
    assert!(playing(&s, wait), "the other cue plays on");
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    assert!(s.shows(&format!("{title}, paused")));
    assert!(warnings_say(&mut s, DESK), "Warnings names the input");
    plug_input(&mut s, DESK, 2);
    play_until(&mut s, "playable again", |s| {
        s.store().problems(id).is_empty()
    });
    s.advance(1.0);
    assert!(!playing(&s, id), "nothing starts by itself");
    select_row(&mut s, id);
    s.key(NONE, Key::Space);
    play_until(&mut s, "GO plays it again", |s| playing(s, id));
}

/// Microphone permission: refused, the Mic cue alone is broken with words that say where to allow
/// it, Warnings says so, Audio Inputs shows it with the privacy button; once allowed the cue plays
/// with no restart and the page's line goes.
#[test]
fn microphone_permission() {
    let mut s = Screen::new();
    plug_input(&mut s, DESK, 2);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    // Refused before a Mic cue opened the input: the system asks once, at that first open.
    input_access(&mut s, MicrophoneAccess::Denied);
    let id = add_mic(&mut s);
    s.add_waits(&[30.0]);
    let other = s.store().workspace().cue_lists[0].cues[1].id;
    play_until(&mut s, "broken for the access", |s| {
        problem_words(s, id)
            .iter()
            .any(|w| w.contains("Microphone"))
    });
    assert!(s.store().problems(other).is_empty(), "only the Mic cue");
    let words = problem_words(&s, id).remove(0);
    assert!(tip_says(&mut s, id, &words));
    assert!(warnings_say(&mut s, "Privacy & security > Microphone"));
    select_row(&mut s, id);
    tab(&mut s, "I/O");
    choose_in(&mut s, strings::MIC_INPUT, &[strings::MIC_SETTINGS]);
    assert!(s.shows(words::INPUTS_ACCESS_DENIED));
    assert!(enabled(&s, Role::Button, words::INPUTS_PRIVACY));
    // At the settings window's least width the note gives way to the button beside it.
    use openlab_app::ui::tool_window::{Tool, Which};
    let window = ("tool window", s.window().key.0, Which::of(Tool::Settings));
    let window = eframe::egui::Id::unique(window);
    let frame = s.h.ctx.memory(|m| m.area_rect(window)).unwrap();
    let corner = frame.max - eframe::egui::vec2(2.0, 2.0);
    s.drag(corner, corner - eframe::egui::vec2(300.0, 0.0));
    let button = s.at(words::INPUTS_PRIVACY);
    assert!(button.right() <= s.at(words::DONE).right(), "{button:?}");
    input_access(&mut s, MicrophoneAccess::Granted);
    play_until(&mut s, "playable with no restart", |s| {
        s.store().problems(id).is_empty()
    });
    s.settle();
    assert!(!s.shows(words::INPUTS_PRIVACY), "the page's line goes");
    s.click(words::DONE);
    s.settle();
    select_row(&mut s, id);
    s.key(NONE, Key::Space);
    play_until(&mut s, "it plays", |s| playing(s, id));
}

/// Show Mode, narrow window: GO plays a Mic cue, the I/O tab's pop-ups are locked and Edit still
/// opens the settings; at the least window its controls lie inside the window, uncut and apart.
#[test]
fn show_mode_narrow_window_overrides() {
    let (mut s, id) = mic_on(2);
    // The Audio Inputs page, opened from the cue's Edit and left on.
    let edit = all_at(&s, strings::EDIT_PATCH)[0];
    s.click_at(edit.center(), NONE);
    s.until("Audio Inputs", |s| s.window().settings_open);
    s.click(words::DONE);
    s.settle();
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    // Show Mode hides the inspector, as the Mac's: nothing of the I/O tab is there to change.
    select_row(&mut s, id);
    assert!(!s.shows(strings::MIC_INPUT));
    s.key(NONE, Key::Space);
    play_until(&mut s, "GO plays it", |s| playing(s, id));
    s.key(NONE, Key::Escape);
    play_until(&mut s, "stopped", |s| !playing(s, id));
    // The settings open, their Audio Inputs page locked.
    s.key(CTRL, Key::Comma);
    s.until("the settings", |s| s.window().settings_open);
    assert!(!enabled(&s, Role::Button, words::NEW_INPUT_PATCH));
    let device = words::row_field(words::COL_INPUT_DEVICE, 0);
    assert!(!enabled(&s, Role::ComboBox, &device));
    s.click(words::DONE);
    s.settle();
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.h.state().client.docs()[0].show_mode());
    resize(&mut s, openlab_app::ui::window::MIN_SIZE);
    select_row(&mut s, id);
    tab(&mut s, "I/O");
    let mut frames: Vec<(String, eframe::egui::Rect)> = [
        strings::MIC_INPUT,
        strings::MIC_CHANNELS,
        strings::MIC_FROM,
        strings::OUTPUT_PATCH,
    ]
    .iter()
    .map(|p| {
        let rect = s.h.get_by_role_and_label(Role::ComboBox, p).rect();
        ((*p).to_owned(), rect)
    })
    .collect();
    for (i, rect) in all_at(&s, strings::EDIT_PATCH).into_iter().enumerate() {
        frames.push((format!("Edit {i}"), rect));
    }
    let window = openlab_app::ui::window::MIN_SIZE;
    for (name, rect) in &frames {
        assert!(
            rect.left() >= 0.0 && rect.right() <= window.x,
            "{name} {rect:?}"
        );
        assert!(rect.width() >= 20.0, "{name} not cut: {rect:?}");
    }
    for (i, (a, ra)) in frames.iter().enumerate() {
        for (b, rb) in &frames[i + 1..] {
            assert!(!ra.shrink(1.0).intersects(*rb), "{a} and {b} overlap");
        }
    }
}

/// In Show Mode a Mic cue starts by its own hotkey, and by a Start cue that GO starts, as an Audio
/// cue does; Esc stops it.
#[test]
fn a_mic_cue_starts_by_its_hotkey_and_by_a_start_cue_in_show_mode() {
    let (mut s, id) = mic_on(2);
    let mut triggers = s.store().cue(id).unwrap().triggers.clone();
    triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f6".to_owned(),
        modifiers: Default::default(),
    });
    triggers.hotkey_enabled = true;
    s.edit(Command::SetCueProperty {
        id,
        property: CueProperty::Triggers { value: triggers },
    });
    s.menu(strings::menu::CUES, &strings::menu::new_cue("start"));
    s.until("a Start cue", |s| s.row_names().len() == 2);
    let start = s.window().selection.one().unwrap();
    s.edit(Command::SetCueProperty {
        id: start,
        property: CueProperty::Target { value: Some(id) },
    });
    s.until("it can play", |s| s.store().problems(start).is_empty());
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());

    s.key(NONE, Key::F6);
    play_until(&mut s, "its hotkey starts it", |s| playing(s, id));
    s.key(NONE, Key::Escape);
    play_until(&mut s, "stopped", |s| {
        s.store().state(id).state == WireCueState::Idle
    });
    select_row(&mut s, start);
    s.key(NONE, Key::Space);
    play_until(&mut s, "the Start cue starts it", |s| playing(s, id));
}

/// Save, reopen, copy and paste: the input patch, channels, first input and levels come back from
/// the file; a pasted copy keeps them; Paste Properties takes an Audio cue's levels, and offers
/// its patch but not its rate.
#[test]
fn save_reopen_copy_and_paste() {
    let (mut s, id) = mic_on(4);
    choose_in(&mut s, strings::MIC_CHANNELS, &["2"]);
    s.until("two", |s| mic(s, id).1 == 2);
    choose_in(&mut s, strings::MIC_FROM, &["3"]);
    s.until("from 3", |s| mic(s, id).2 == 3);
    let before = s.store().cue(id).unwrap().kind.clone();
    let file = s.dir.path().join("mic.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL | SHIFT, Key::S);
    s.until("saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::O);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    s.until("the cue is back", |s| s.store().cue(id).is_some());
    assert_eq!(
        s.store().cue(id).unwrap().kind,
        before,
        "every field as saved"
    );
    select_row(&mut s, id);
    tab(&mut s, "I/O");
    s.until("the I/O tab shows it", |s| {
        shown_in(s, strings::MIC_CHANNELS) == "2" && shown_in(s, strings::MIC_FROM) == "3"
    });
    s.copy();
    s.paste();
    s.until("a pasted copy", |s| s.row_names().len() == 2);
    let copy = s.store().workspace().cue_lists[0].cues[1].clone();
    assert_ne!(copy.id, id);
    assert_eq!(copy.kind, before, "the copy keeps them");
    // Paste Properties from an Audio cue with its own level.
    s.menu(strings::menu::CUES, &strings::menu::new_cue("audio"));
    s.until("an Audio cue", |s| s.row_names().len() == 3);
    let audio = s.window().selection.one().unwrap();
    let source = s.store().cue(audio).unwrap();
    let loud = openlab_app::cues::change(source, |kind| {
        if let Some(levels) = kind.levels_mut() {
            levels.master_db = -9.0;
        }
    })
    .unwrap();
    let key = key_of(&s);
    s.h.state_mut().client.edit(key, loud, None);
    s.settle();
    let source = s.store().cue(audio).unwrap().clone();
    let target = s.store().cue(id).unwrap();
    let offered: Vec<openlab_app::paste::Prop> =
        openlab_app::paste::offered(s.store(), &source, &[target])
            .into_iter()
            .flat_map(|(_, props)| props)
            .collect();
    assert!(offered.contains(&openlab_app::paste::Prop::Levels));
    assert!(offered.contains(&openlab_app::paste::Prop::OutputPatch));
    assert!(
        !offered.contains(&openlab_app::paste::Prop::Rate),
        "a Mic cue has no rate"
    );
    s.copy();
    select_row(&mut s, id);
    s.menu(
        strings::menu::EDIT,
        strings::action(openlab_app::ui::actions::Action::PasteProperties),
    );
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY));
    // The quick set of the levels alone, by its key.
    s.key(NONE, openlab_app::paste::Preset::AudioLevels.key());
    s.click(strings::PASTE_APPLY);
    s.until("the Audio cue's level", |s| {
        s.store().cue(id).unwrap().kind.levels().unwrap().master_db == -9.0
    });
    assert_eq!(mic(&s, id).1, 2, "its channels stay");
}

/// A QLab 5 workspace with Mic cues, brought in from the launcher: the cues are there on the input
/// patches it had, with their channels, first input and levels, and the I/O tab shows them; what
/// had to be changed is in the notes.
#[test]
fn a_qlab_workspace_with_mic_cues_opens_with_them() {
    let mut s = Screen::new();
    plug_input(&mut s, "Desk Interface", 8);
    let file = s.dir.path().join("mics.qlab5");
    let made = include_bytes!("../../../fuzz/qlab-seeds/mic-cues.bin");
    std::fs::write(&file, made).unwrap();
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_OUTPUTS_HEADING));
    // Its output patch on a device of this computer.
    let mut patches = s.h.query_all_by_role(Role::ComboBox);
    let at = patches.next().unwrap().rect().center();
    drop(patches);
    s.click_at(at, NONE);
    s.settle();
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::Enter);
    s.settle();
    s.click(words::QLAB_CREATE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.until("the notes", |s| {
        s.shows(&words::qlab_notes_title("mics.qlab5"))
    });
    let told = s.drawn_words();
    assert!(
        told.iter()
            .any(|(text, ..)| text.contains("input channels")),
        "{told:?}"
    );
    s.click(words::QLAB_NOTES_DONE);
    s.settle();

    let ws = s.store().workspace().clone();
    let ids = list_cues(&s);
    let reads: Vec<_> = ids.iter().map(|id| mic(&s, *id)).collect();
    let patches: Vec<_> = ws.input_patches.iter().map(|p| Some(p.id)).collect();
    assert_eq!(reads[0], (patches[0], 2, 3));
    assert_eq!(reads[1].0, patches[1]);
    assert_eq!(reads[2].0, None, "a patch the workspace does not have");
    let levels = ws.find_cue(ids[0]).unwrap().kind.levels().unwrap();
    assert!((levels.master_db + 6.02).abs() < 0.01);

    let first = ids[0];
    s.advance(1.0);
    assert_eq!(problem_words(&s, first), Vec::<String>::new());
    select_row(&mut s, first);
    tab(&mut s, "I/O");
    s.until("the I/O tab shows it", |s| {
        shown_in(s, strings::MIC_CHANNELS) == "2" && shown_in(s, strings::MIC_FROM) == "3"
    });
    assert_eq!(
        shown_in(&s, strings::MIC_INPUT),
        strings::mic_patch_item("Desk", "Desk Interface")
    );
}

// Timecode in (TRG-04, CUE-09; QLab 5 manual pp. 129, 134, 167): the cue list's Timecode tab, a
// cue's timecode trigger, the Timecode Status window and the Warnings rows, against the engine
// with MIDI timecode from a virtual input.

use openlab_app::strings::timecode as tc;
use openlab_core::{
    TimecodeFormat, TimecodeKind, TimecodeStop, TimecodeSync, TimecodeTrigger, TriggerTimeFormat,
};

const TC_IN: &str = "TC In";

/// The list's timecode settings, as the store has them.
fn list_timecode(s: &Screen) -> TimecodeSync {
    s.store().workspace().cue_lists[0].timecode.clone()
}

/// A cue's timecode trigger, as the store has it.
fn trigger_of(s: &Screen, id: CueId) -> TimecodeTrigger {
    s.store().cue(id).unwrap().triggers.timecode
}

/// The cues of the workspace's first list, in order.
fn list_cues(s: &Screen) -> Vec<CueId> {
    s.store().workspace().cue_lists[0]
        .cues
        .iter()
        .map(|c| c.id)
        .collect()
}

/// A trigger at `label` (frames at 30 non-drop), on.
fn trigger_at(label: &str) -> TimecodeTrigger {
    let rate = TimecodeFormat::Fps30Nd.labels();
    let (h, m, sec, f) = rate.fields(rate.parse(label).unwrap());
    TimecodeTrigger {
        enabled: true,
        format: TriggerTimeFormat::Timecode,
        hours: h as u8,
        minutes: m as u8,
        seconds: sec as u8,
        fraction: f as u8,
    }
}

/// A new workspace with `TC_IN` plugged in and three five-second waits whose timecode triggers
/// are at 1:00:00:00, 1:00:10:00 and 1:00:20:00; the list follows MTC from `TC_IN` at 30 fps
/// non-drop when `synced`.
fn timecode_list(synced: bool) -> (Screen, [CueId; 3]) {
    let mut s = Screen::workspace();
    s.plug(TC_IN, false);
    s.add_waits(&[5.0, 5.0, 5.0]);
    let ids = list_cues(&s);
    let ids = [ids[0], ids[1], ids[2]];
    let key = key_of(&s);
    let mut commands: Vec<Command> = ["1:00:00:00", "1:00:10:00", "1:00:20:00"]
        .iter()
        .zip(ids)
        .map(|(label, id)| {
            let mut value = s.store().cue(id).unwrap().triggers.clone();
            value.timecode = trigger_at(label);
            openlab_app::cues::set(id, openlab_core::CueProperty::Triggers { value })
        })
        .collect();
    if synced {
        let list = s.store().workspace().cue_lists[0].id;
        let timecode = TimecodeSync {
            sync: true,
            kind: TimecodeKind::Mtc,
            midi_device: Some(TC_IN.to_owned()),
            ..TimecodeSync::default()
        };
        commands.push(Command::SetCueListTimecode { id: list, timecode });
    }
    let client = &mut s.h.state_mut().client;
    client.edit(key, Command::Transaction { commands }, None);
    s.settle();
    (s, ids)
}

/// The list chosen in the sidebar, shown first, and its Timecode tab.
fn list_timecode_tab(s: &mut Screen) {
    if !s.window().layout.sidebar {
        s.key(CTRL, Key::L);
    }
    let name = s.store().workspace().cue_lists[0].name.clone();
    let at = s.h.get_by_role_and_label(Role::ListItem, &name).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    tab(s, tc::TAB);
}

fn status_of(s: &Screen) -> Option<openlab_core::protocol::TimecodeInputStatus> {
    let list = s.store().workspace().cue_lists[0].id;
    s.store().timecode_inputs.get(&list).cloned()
}

fn checked(s: &Screen, name: &str) -> bool {
    let node = s.h.get_by_role_and_label(Role::CheckBox, name);
    node.accesskit_node().toggled() == Some(eframe::egui::accesskit::Toggled::True)
}

#[test]
fn set_a_timecode_trigger_on_a_cue() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    let id = list_cues(&s)[0];
    select_row(&mut s, id);
    tab(&mut s, "Triggers");
    // A new cue's trigger is off at the start of the day.
    assert!(!checked(&s, tc::TRIGGER_ON));
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "0:00:00:00");

    let at =
        s.h.get_by_role_and_label(Role::CheckBox, tc::TRIGGER_ON)
            .rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert!(trigger_of(&s, id).enabled);
    assert!(checked(&s, tc::TRIGGER_ON));

    // Digits are read from the right, as the other time fields.
    type_in(&mut s, tc::TRIGGER_TIME, "1000500");
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "1:00:05:00");
    let t = trigger_of(&s, id);
    assert_eq!((t.hours, t.minutes, t.seconds, t.fraction), (1, 0, 5, 0));

    // Past the list's frames: refused, the old time back, and said why.
    type_in(&mut s, tc::TRIGGER_TIME, "1:00:00:45");
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "1:00:05:00");
    assert_eq!(trigger_of(&s, id).seconds, 5);
    assert!(s.shows(tc::TRIGGER_REFUSED));

    // Written as real time it names the same moment.
    choose_in(&mut s, tc::TRIGGER_FORMAT, &[tc::TRIGGER_REAL_TIME]);
    assert_eq!(trigger_of(&s, id).format, TriggerTimeFormat::RealTime);
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "1:00:05.00");
    // A decimal point is the seconds', as in the other time fields: half a second.
    type_in(&mut s, tc::TRIGGER_TIME, "1:00:00.5");
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "1:00:00.50");
    let t = trigger_of(&s, id);
    assert_eq!((t.hours, t.minutes, t.seconds, t.fraction), (1, 0, 0, 50));

    // A cue added after it starts off again.
    s.add_waits(&[5.0]);
    let other = list_cues(&s)[1];
    assert_eq!(trigger_of(&s, other), TimecodeTrigger::default());
}

#[test]
fn turn_on_sync_for_a_cue_list() {
    let mut s = Screen::new();
    plug_input(&mut s, DESK_IN, 2);
    s.plug(TC_IN, false);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    list_timecode_tab(&mut s);
    assert!(!checked(&s, tc::SYNC));
    let at = s.h.get_by_role_and_label(Role::CheckBox, tc::SYNC).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert!(list_timecode(&s).sync);
    // No source yet: the line says so.
    assert!(s.shows(tc::NO_SOURCE));

    choose_in(&mut s, tc::SOURCE, &[TC_IN]);
    assert_eq!(list_timecode(&s).midi_device.as_deref(), Some(TC_IN));
    assert_eq!(shown_in(&s, tc::SOURCE), TC_IN);
    s.until("the line says it waits", |s| s.shows(tc::NOT_SYNCED));

    // LTC reads an input patch, chosen there: the MIDI input is not offered, and the MIDI choice is kept.
    choose_in(&mut s, tc::KIND, &[tc::kind(TimecodeKind::Ltc)]);
    assert_eq!(list_timecode(&s).kind, TimecodeKind::Ltc);
    let at = s.h.get_by_role_and_label(Role::ComboBox, tc::SOURCE).rect();
    s.click_at(at.center(), NONE);
    assert!(s.h.query_by_role_and_label(Role::Button, TC_IN).is_none());
    s.click_at(at.center(), NONE);
    s.settle();
    let desk = strings::mic_patch_item(DESK_IN, DESK_IN);
    choose_in(&mut s, tc::SOURCE, &[&desk]);
    let patch = s.store().workspace().input_patches[0].id;
    assert_eq!(list_timecode(&s).input_patch, Some(patch));
    assert_eq!(shown_in(&s, tc::SOURCE), desk);
    choose_in(&mut s, tc::KIND, &[tc::kind(TimecodeKind::Mtc)]);
    assert_eq!(list_timecode(&s).midi_device.as_deref(), Some(TC_IN));

    // None leaves the list without a source.
    choose_in(&mut s, tc::SOURCE, &[tc::NO_SOURCE_ITEM]);
    assert_eq!(list_timecode(&s).midi_device, None);
    assert!(s.shows(tc::NO_SOURCE));

    // Each format is offered, the video-speed ones too.
    for format in TimecodeFormat::ALL.into_iter().rev() {
        choose_in(&mut s, tc::FORMAT, &[tc::format(format)]);
        assert_eq!(list_timecode(&s).format, format);
    }
    choose_in(&mut s, tc::FORMAT, &[tc::format(TimecodeFormat::Fps25)]);
    choose_in(&mut s, tc::ON_STOP, &[tc::on_stop(TimecodeStop::Stop)]);
    assert_eq!(list_timecode(&s).on_stop, TimecodeStop::Stop);

    type_in(&mut s, tc::FREEWHEEL, "0.5");
    assert!((list_timecode(&s).freewheel - 0.5).abs() < 1e-9);
    // Past the most: refused, the field back, and said why.
    type_in(&mut s, tc::FREEWHEEL, "5");
    assert!((list_timecode(&s).freewheel - 0.5).abs() < 1e-9);
    assert_eq!(field_text(&s, tc::FREEWHEEL), "0.5");
    assert!(s.shows(&tc::freewheel_refused("2")));

    // Choosing a cue leaves the list.
    let id = {
        s.add_waits(&[1.0]);
        list_cues(&s)[0]
    };
    select_row(&mut s, id);
    assert!(
        s.h.query_by_role_and_label(Role::CheckBox, tc::SYNC)
            .is_none()
    );
}

#[test]
fn play_mtc_in_and_see_the_cues_fire() {
    let (mut s, [first, second, _]) = timecode_list(true);
    list_timecode_tab(&mut s);
    s.mtc(TC_IN, "0:59:58:00", TimecodeFormat::Fps30Nd, 3.0, true);
    assert!(playing(&s, first), "the cue at 1:00:00:00 runs");
    assert!(!playing(&s, second), "the cue at 1:00:10:00 waits");
    let status = status_of(&s).unwrap();
    assert_eq!(
        status.state,
        openlab_core::protocol::TimecodeInputState::Running
    );
    assert!(s.shows(&format!(
        "{}  {}",
        tc::RUNNING,
        openlab_app::timecode::frame_text(Some(&status), TimecodeFormat::Fps30Nd)
    )));

    // Code at another rate than the list's: warned under the format, and followed on.
    s.mtc(TC_IN, "1:00:05:00", TimecodeFormat::Fps25, 1.0, true);
    let warning = tc::mismatch(TimecodeFormat::Fps25, TimecodeFormat::Fps30Nd);
    assert!(s.h.query_all_by_label_contains(&warning).next().is_some());
}

/// Override Controls' timecode input switch: off, MTC starts nothing, the footer says so and the
/// list still reads the code; on again, the code is taken up as if it had just begun.
#[test]
fn the_timecode_input_switch_holds_incoming_timecode_back() {
    let (mut s, [first, ..]) = timecode_list(true);
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    s.overrides_known();
    let off = |s: &Screen| {
        s.store()
            .status
            .as_ref()
            .is_some_and(|st| st.timecode_input_disabled)
    };
    let switch = |s: &mut Screen, want| {
        let at = s.h.get_by_label(words::OVERRIDE_TIMECODE_INPUT).rect();
        s.click_at(at.center(), NONE);
        s.settle();
        s.until("the status", |s| {
            s.advance(0.3);
            off(s) == want
        });
    };
    switch(&mut s, true);
    assert!(s.shows(strings::FOOTER_TIMECODE_INPUT_OVERRIDE));
    s.mtc(TC_IN, "0:59:59:00", TimecodeFormat::Fps30Nd, 2.0, true);
    assert!(!playing(&s, first), "nothing starts");
    assert_eq!(
        status_of(&s).unwrap().state,
        openlab_core::protocol::TimecodeInputState::Running
    );
    // The status window says so too, whatever the list reads.
    let workspace =
        s.h.state()
            .client
            .doc(key_of(&s))
            .unwrap()
            .name()
            .to_owned();
    let row = |s: &Screen| openlab_app::timecode::incoming(s.store(), &workspace).remove(0);
    assert!(row(&s).detail.starts_with(tc::INPUT_OFF), "{:?}", row(&s));
    switch(&mut s, false);
    assert!(!row(&s).detail.contains(tc::INPUT_OFF));
    assert!(!s.shows(strings::FOOTER_TIMECODE_INPUT_OVERRIDE));
    s.mtc(TC_IN, "1:00:01:00", TimecodeFormat::Fps30Nd, 1.0, true);
    assert!(playing(&s, first), "by the list's on-start choice");
}

#[test]
fn timecode_stops_freewheel_and_on_stop() {
    let (mut s, [first, ..]) = timecode_list(true);
    s.key(CTRL | SHIFT, Key::E);
    s.until("the status window", |s| s.h.state().timecode_status.open);
    s.mtc(TC_IN, "0:59:59:00", TimecodeFormat::Fps30Nd, 2.0, true);
    assert!(playing(&s, first));
    // The code ends: the list freewheels, shown as a pause disc while its time runs out.
    s.advance(0.1);
    s.until("a freewheel", |s| {
        status_of(s)
            .is_some_and(|st| st.state == openlab_core::protocol::TimecodeInputState::Freewheel)
    });
    assert!(
        s.h.query_all_by_label(tc::mark_freewheel(TimecodeStop::Pause))
            .next()
            .is_some()
    );
    // Then the cues timecode started are paused, and the list waits.
    play_until(&mut s, "the cue paused", |s| {
        s.store().state(first).state == WireCueState::Paused
    });
    s.until("the list waits", |s| {
        status_of(s)
            .is_some_and(|st| st.state == openlab_core::protocol::TimecodeInputState::Waiting)
    });
    assert!(s.h.query_all_by_label(tc::MARK_WAITING).next().is_some());
}

#[test]
fn capture_a_trigger_from_incoming_timecode() {
    let (mut s, [first, ..]) = timecode_list(true);
    select_row(&mut s, first);
    tab(&mut s, "Triggers");
    let before = trigger_of(&s, first);
    // No code arriving: nothing changes, and the footer says why.
    let at =
        s.h.get_by_role_and_label(Role::Button, tc::CAPTURE_NAME)
            .rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(trigger_of(&s, first), before);
    let list = s.store().workspace().cue_lists[0].name.clone();
    assert!(s.shows(&tc::no_code(&list)));

    s.mtc(TC_IN, "1:00:30:00", TimecodeFormat::Fps30Nd, 1.0, true);
    let frame = status_of(&s).and_then(|st| st.frame).unwrap();
    s.click_at(at.center(), NONE);
    s.settle();
    let rate = TimecodeFormat::Fps30Nd.labels();
    let t = trigger_of(&s, first);
    assert!(t.enabled);
    let took = rate
        .frame_of(
            t.hours.into(),
            t.minutes.into(),
            t.seconds.into(),
            t.fraction.into(),
        )
        .unwrap();
    // The frame the list reads as the button is pressed (the code freewheels on meanwhile).
    assert!(took >= frame && took <= frame + 2, "{took} from {frame}");
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), rate.label(took));
}

#[test]
fn timecode_status_window() {
    let (mut s, _) = timecode_list(false);
    s.key(CTRL | SHIFT, Key::E);
    s.until("the status window", |s| s.h.state().timecode_status.open);
    let workspace =
        s.h.state()
            .client
            .doc(key_of(&s))
            .unwrap()
            .name()
            .to_owned();
    let list = s.store().workspace().cue_lists[0].name.clone();
    let row = tc::list_in(&list, &workspace);
    // Nothing follows timecode: no rows.
    assert!(s.h.query_all_by_label_contains(&row).next().is_none());

    // A list that follows: its row, its source, and the code it reads.
    let key = key_of(&s);
    let id = s.store().workspace().cue_lists[0].id;
    let timecode = TimecodeSync {
        sync: true,
        kind: TimecodeKind::Mtc,
        midi_device: Some(TC_IN.to_owned()),
        ..TimecodeSync::default()
    };
    s.h.state_mut()
        .client
        .edit(key, Command::SetCueListTimecode { id, timecode }, None);
    s.settle();
    s.until("the row", |s| {
        s.h.query_all_by_label_contains(&row).next().is_some()
    });
    s.mtc(TC_IN, "0:59:59:00", TimecodeFormat::Fps30Nd, 2.0, true);
    let code = openlab_app::timecode::frame_text(status_of(&s).as_ref(), TimecodeFormat::Fps30Nd);
    assert!(s.h.query_all_by_label_contains(&code).next().is_some());
    assert!(s.h.query_all_by_label(tc::MARK_RUNNING).next().is_some());

    // Show: a monitor of the stream, in large figures.
    let at =
        s.h.get_by_role_and_label(Role::Button, tc::SHOW_INCOMING)
            .rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(
        s.h.state().timecode_status.monitor,
        Some(openlab_app::ui::timecode_status::Section::Incoming)
    );
    // Float keeps it over the other windows.
    let at = s.h.get_by_role_and_label(Role::CheckBox, tc::FLOAT).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert!(s.h.state().timecode_status.float);

    // A Timecode cue sending: its row in Outgoing.
    let patch = s.store().workspace().patches[0].id;
    let start = openlab_core::TimecodeRate::Fps30Nd
        .parse("2:00:00:00")
        .unwrap();
    let list = s.window().list;
    let cue = common::cue(
        90,
        CueKind::Timecode {
            patch,
            channel: 1,
            rate: openlab_core::TimecodeRate::Fps30Nd,
            start_frame: start,
            end_frame: None,
        },
    );
    let index = list_cues(&s).len();
    let add = Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index,
        },
        cue,
        auto_number: true,
    };
    s.h.state_mut().client.edit(key, add, None);
    s.settle();
    let sender = *list_cues(&s).last().unwrap();
    // The harness draws the window over the list: it is put away, as with its close box, while
    // the cue is chosen and started, then opened again.
    s.h.state_mut().timecode_status.open = false;
    s.settle();
    select_row(&mut s, sender);
    s.key(NONE, Key::Space);
    play_until(&mut s, "the Timecode cue runs", |s| playing(s, sender));
    s.key(CTRL | SHIFT, Key::E);
    s.advance(0.5);
    let outgoing = openlab_app::timecode::outgoing(s.store(), &workspace);
    let [sent] = outgoing.as_slice() else {
        panic!("one outgoing row: {outgoing:?}");
    };
    assert!(sent.code.starts_with("2:00:00"), "{}", sent.code);
    assert!(s.h.query_all_by_label_contains(&sent.title).count() >= 1);
    assert!(enabled(&s, Role::Button, tc::SHOW_OUTGOING));
}

#[test]
fn cue_list_inspector_states() {
    // The list names an input that is not plugged in: kept, named as missing.
    let (mut s, [first, ..]) = timecode_list(true);
    s.unplug(TC_IN);
    list_timecode_tab(&mut s);
    assert_eq!(
        shown_in(&s, tc::SOURCE),
        strings::input_not_connected(TC_IN)
    );
    assert_eq!(list_timecode(&s).midi_device.as_deref(), Some(TC_IN));

    // A list that cannot read its source warns of each cue with a timecode trigger.
    s.until("the engine says the source is missing", |s| {
        status_of(s).and_then(|st| st.problem) == Some(TimecodeInputProblem::SourceMissing)
    });
    assert!(s.shows(tc::problem(TimecodeInputProblem::SourceMissing)));
    let title = openlab_app::cues::title(s.store(), s.store().cue(first).unwrap());
    assert!(warnings_say(&mut s, &title));

    // A narrow window: the tab's rows stay inside the inspector.
    s.h.set_size(eframe::egui::vec2(
        800.0,
        521.0 + openlab_app::ui::window::MENU_BAR,
    ));
    s.frame();
    s.frame();
    let freewheel =
        s.h.get_by_role_and_label(Role::TextInput, tc::FREEWHEEL)
            .rect();
    let width = s.h.ctx.content_rect().width();
    assert!(freewheel.right() <= width, "{freewheel:?} in {width}");

    // Show Mode: the docked inspector goes; nothing in the list can be changed from here.
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.settle();
    assert!(s.h.state().client.doc(key_of(&s)).unwrap().show_mode());
    assert!(
        s.h.query_by_role_and_label(Role::CheckBox, tc::SYNC)
            .is_none()
    );
}

#[test]
fn warnings_list_a_list_that_cannot_read_its_timecode() {
    let (mut s, [first, second, third]) = timecode_list(false);
    // A list following an input that is not here.
    let key = key_of(&s);
    let id = s.store().workspace().cue_lists[0].id;
    let timecode = TimecodeSync {
        sync: true,
        kind: TimecodeKind::Mtc,
        midi_device: Some("Gone".to_owned()),
        ..TimecodeSync::default()
    };
    s.h.state_mut()
        .client
        .edit(key, Command::SetCueListTimecode { id, timecode }, None);
    s.settle();
    s.until("the engine says the source is missing", |s| {
        status_of(s).is_some_and(|st| st.problem.is_some())
    });
    let rows = openlab_app::ui::warnings::rows(s.store());
    let timed: Vec<_> = rows.iter().filter(|r| r.key.starts_with("t:")).collect();
    assert_eq!(
        timed.iter().map(|r| r.cue).collect::<Vec<_>>(),
        vec![Some(first), Some(second), Some(third)]
    );
    let title = openlab_app::cues::title(s.store(), s.store().cue(second).unwrap());
    assert!(warnings_say(&mut s, &title));
}

#[test]
fn two_lists_two_sources() {
    // An input plugged in before the workspace is made gives it an input patch.
    let mut s = Screen::new();
    plug_input(&mut s, "Desk In", 2);
    s.plug(TC_IN, false);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[5.0]);
    let first = list_cues(&s)[0];
    let key = key_of(&s);
    let main = s.store().workspace().cue_lists[0].id;
    let second = openlab_core::CueListId(uuid::Uuid::from_u128(78));
    let patch = s.store().workspace().input_patches[0].id;
    let mut value = s.store().cue(first).unwrap().triggers.clone();
    value.timecode = trigger_at("1:00:00:00");
    let commands = vec![
        openlab_app::cues::set(first, openlab_core::CueProperty::Triggers { value }),
        Command::SetCueListTimecode {
            id: main,
            timecode: TimecodeSync {
                sync: true,
                kind: TimecodeKind::Mtc,
                midi_device: Some(TC_IN.to_owned()),
                ..TimecodeSync::default()
            },
        },
        Command::AddCueList {
            index: 1,
            id: second,
            name: "Second".into(),
        },
        Command::SetCueListTimecode {
            id: second,
            timecode: TimecodeSync {
                sync: true,
                kind: TimecodeKind::Ltc,
                input_patch: Some(patch),
                channel: 1,
                ..TimecodeSync::default()
            },
        },
    ];
    let client = &mut s.h.state_mut().client;
    client.edit(key, Command::Transaction { commands }, None);
    s.settle();
    s.key(CTRL | SHIFT, Key::E);
    s.until("the status window", |s| s.h.state().timecode_status.open);
    let workspace = s.h.state().client.doc(key).unwrap().name().to_owned();
    let main_name = s.store().workspace().cue_lists[0].name.clone();
    for (list, source) in [
        (main_name.as_str(), tc::source_line("MTC", TC_IN)),
        (
            "Second",
            tc::source_line("LTC", &tc::ltc_source("Desk In", 1)),
        ),
    ] {
        let row = tc::list_in(list, &workspace);
        s.until("both lists listed", |s| {
            s.h.query_all_by_label_contains(&row).next().is_some()
        });
        assert!(
            s.h.query_all_by_label_contains(&source).next().is_some(),
            "{source}"
        );
    }

    // MTC runs the first list; the LTC list, with no code on its input, is untouched.
    s.mtc(TC_IN, "0:59:59:00", TimecodeFormat::Fps30Nd, 2.0, true);
    assert!(playing(&s, first));
    let running = |s: &Screen, list| {
        s.store()
            .timecode_inputs
            .get(&list)
            .is_some_and(|st| st.state == openlab_core::protocol::TimecodeInputState::Running)
    };
    assert!(running(&s, main));
    assert!(!running(&s, second));
    // The monitor shows the stream that started last: the MTC one.
    let at =
        s.h.get_by_role_and_label(Role::Button, tc::SHOW_INCOMING)
            .rect();
    s.click_at(at.center(), NONE);
    s.settle();
    let rows = openlab_app::ui::timecode_status::Rows {
        incoming: openlab_app::timecode::incoming(s.store(), &workspace)
            .into_iter()
            .map(|r| (key, r))
            .collect(),
        outgoing: vec![],
    };
    let shown = s.h.state_mut().timecode_status.monitor_text(&rows).0;
    assert_eq!(shown, tc::list_in(&main_name, &workspace));
}

#[test]
fn show_mode_and_the_engine_under_stress() {
    let (mut s, [first, second, _]) = timecode_list(true);
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    // The list's settings are an edit: Show Mode refuses it.
    let key = key_of(&s);
    let id = s.store().workspace().cue_lists[0].id;
    let before = list_timecode(&s);
    let refused = s.h.state_mut().client.edit(
        key,
        Command::SetCueListTimecode {
            id,
            timecode: TimecodeSync::default(),
        },
        None,
    );
    s.settle();
    assert!(matches!(
        refused.take(),
        Some(Err(openlab_app::client::Failure::ShowMode))
    ));
    assert_eq!(list_timecode(&s), before);

    // A thousand broken messages: no cue starts, nothing hangs, the app draws on.
    let junk: [&[u8]; 5] = [
        &[0xF1],
        &[0xF1, 0x7F],
        &[0xF0, 0x7F, 0x7F, 0x01],
        &[0xF0, 0x7F, 0x7F, 0x01, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xF7],
        &[0xF1, 0x70],
    ];
    s.play(TC_IN, junk[0]);
    for n in 0..1000 {
        let bytes = junk[n % junk.len()].to_vec();
        let _ = s.request(Request::MidiPlay {
            device: TC_IN.to_owned(),
            bytes,
        });
        if n % 100 == 0 {
            s.advance(0.01);
        }
    }
    s.advance(0.5);
    assert!(!playing(&s, first) && !playing(&s, second));

    // Good code after it is followed as ever, in Show Mode too.
    s.mtc(TC_IN, "0:59:59:00", TimecodeFormat::Fps30Nd, 2.0, true);
    assert!(playing(&s, first));
    assert!(!playing(&s, second));
}

// LTC in, fed to a virtual input through the test-support `input_ltc` request.

use openlab_core::TimecodeStart;
use openlab_core::protocol::{TimecodeInputProblem, TimecodeInputState};

const DESK_IN: &str = "Desk In";

/// LTC at 30 fps non-drop from `from` on `channel` of `DESK_IN` from now on, running on with
/// device time; `None`: the steady level again, which carries no code.
fn ltc(s: &mut Screen, channel: u16, from: Option<&str>) {
    let rate = openlab_core::TimecodeRate::Fps30Nd;
    let code = from.map(|label| openlab_core::protocol::InputLtcCode {
        rate,
        start_frame: rate.parse(label).unwrap(),
        level: 0.5,
    });
    s.request(Request::InputLtc {
        name: DESK_IN.to_owned(),
        channel,
        code,
    })
    .unwrap();
}

/// A new workspace made with `DESK_IN` (two channels) plugged in, so it has an input patch on
/// it, and Wait cues of `waits` (trigger label, seconds) in its first list.
fn ltc_workspace(waits: &[(&str, f64)]) -> Screen {
    let mut s = Screen::new();
    plug_input(&mut s, DESK_IN, 2);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    let list = s.window().list;
    let commands = waits.iter().enumerate().map(|(i, (at, secs))| {
        let mut cue = common::cue(i as u128 + 1, CueKind::Wait { duration: *secs });
        cue.triggers.timecode = trigger_at(at);
        Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: None,
                index: i,
            },
            cue,
            auto_number: true,
        }
    });
    let key = key_of(&s);
    let commands = commands.collect();
    s.h.state_mut()
        .client
        .edit(key, Command::Transaction { commands }, None);
    s.settle();
    s
}

/// `list` follows LTC on `channel` of the workspace's input patch at 30 fps non-drop.
fn follow_ltc(s: &mut Screen, list: openlab_core::CueListId, channel: u16, start: TimecodeStart) {
    let patch = s.store().workspace().input_patches[0].id;
    let timecode = TimecodeSync {
        sync: true,
        kind: TimecodeKind::Ltc,
        input_patch: Some(patch),
        channel,
        on_start: start,
        ..TimecodeSync::default()
    };
    let key = key_of(s);
    s.h.state_mut().client.edit(
        key,
        Command::SetCueListTimecode { id: list, timecode },
        None,
    );
    s.settle();
}

fn state_of(s: &Screen) -> Option<TimecodeInputState> {
    status_of(s).map(|st| st.state)
}

fn elapsed(s: &Screen, id: CueId) -> f64 {
    s.store().progress.get(&id).map_or(0.0, |p| p.elapsed)
}

#[test]
fn play_ltc_in_and_see_the_cues_fire() {
    let mut s = ltc_workspace(&[
        ("1:00:00:00", 5.0),
        ("1:00:10:00", 5.0),
        ("1:00:20:00", 5.0),
    ]);
    let [first, second, third] = [cue_id(1), cue_id(2), cue_id(3)];
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    list_timecode_tab(&mut s);
    s.key(CTRL | SHIFT, Key::E);
    s.until("the status window", |s| s.h.state().timecode_status.open);
    ltc(&mut s, 1, Some("0:59:58:00"));
    s.advance(1.5);
    assert!(!playing(&s, first), "not before its frame");
    play_until(&mut s, "cue 1 starts on its frame", |s| playing(s, first));
    // On the frame: at most a tenth of a second (one step) after 1:00:00:00.
    let status = status_of(&s).unwrap();
    assert_eq!(status.state, TimecodeInputState::Running);
    let rate = TimecodeFormat::Fps30Nd.labels();
    let frame = status.frame.unwrap();
    let at = rate.parse("1:00:00:00").unwrap();
    assert!(frame >= at && frame <= at + 4, "{}", rate.label(frame));
    assert!(s.shows("cue 1, playing"), "drawn playing in the list");
    assert!(!playing(&s, second) && !playing(&s, third));
    // In sync with the code, on the tab and in the status window.
    let code = openlab_app::timecode::frame_text(Some(&status), TimecodeFormat::Fps30Nd);
    assert!(s.shows(&format!("{}  {code}", tc::RUNNING)));
    assert!(s.h.query_all_by_label(tc::MARK_RUNNING).next().is_some());
    s.advance(9.0);
    play_until(&mut s, "cue 2 on its frame", |s| playing(s, second));
    s.advance(9.0);
    play_until(&mut s, "cue 3 on its frame", |s| playing(s, third));
    assert!(!playing(&s, first), "cue 1 ran its five seconds");
    // Active Cues lists the one the code started (the sidebar is shown with the list's tab).
    s.h.state_mut().timecode_status.open = false;
    s.settle();
    s.click(&strings::active_count_tab(1));
    assert!(s.shows(&format!("{}: 3 \u{b7} cue 3", strings::PAUSE)));
}

#[test]
fn start_in_the_middle_on_start_rule() {
    // A ends at 1:00:05, B still runs at 1:00:15, C lies ahead.
    let mut s = ltc_workspace(&[
        ("1:00:00:00", 5.0),
        ("1:00:10:00", 20.0),
        ("1:00:20:00", 5.0),
    ]);
    let list = s.store().workspace().cue_lists[0].id;
    // A new list starts all earlier cues: the tab shows it.
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    list_timecode_tab(&mut s);
    assert_eq!(
        shown_in(&s, tc::ON_START),
        tc::on_start(TimecodeStart::AllEarlier)
    );
    // Do not start, chosen on the tab: only what would still be running.
    choose_in(
        &mut s,
        tc::ON_START,
        &[tc::on_start(TimecodeStart::DoNotStart)],
    );
    assert_eq!(list_timecode(&s).on_start, TimecodeStart::DoNotStart);
    ltc(&mut s, 1, Some("1:00:15:00"));
    play_until(&mut s, "B seeks in", |s| playing(s, cue_id(2)));
    s.advance(0.3);
    assert!(
        elapsed(&s, cue_id(2)) > 5.0 && elapsed(&s, cue_id(2)) < 6.0,
        "B from where it would be: {}",
        elapsed(&s, cue_id(2))
    );
    assert!(
        !s.store().played.contains(&cue_id(1)),
        "A ended before: not started"
    );
    assert!(!playing(&s, cue_id(3)), "C waits for its frame");
    play_until(&mut s, "C on its frame", |s| playing(s, cue_id(3)));

    // All earlier: the same code starts A too (its run is over, so it ends at once).
    let mut s = ltc_workspace(&[
        ("1:00:00:00", 5.0),
        ("1:00:10:00", 20.0),
        ("1:00:20:00", 5.0),
    ]);
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    ltc(&mut s, 1, Some("1:00:15:00"));
    play_until(&mut s, "B seeks in", |s| playing(s, cue_id(2)));
    s.until("A was started", |s| s.store().played.contains(&cue_id(1)));
    assert!(!playing(&s, cue_id(3)));
}

#[test]
fn timecode_jumps_and_runs_backward() {
    let mut s = ltc_workspace(&[
        ("1:00:00:00", 3.8),
        ("1:00:10:00", 30.0),
        ("1:00:40:00", 30.0),
    ]);
    let [first, second, third] = [cue_id(1), cue_id(2), cue_id(3)];
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    ltc(&mut s, 1, Some("0:59:59:00"));
    play_until(&mut s, "cue 1 runs", |s| playing(s, first));
    // Forward past cue 2: the on-start choice starts it at the new time; cue 1, run in this
    // pass, is not run again.
    ltc(&mut s, 1, Some("1:00:20:00"));
    play_until(&mut s, "cue 2 started by the jump", |s| playing(s, second));
    assert!(elapsed(&s, second) > 9.0, "{}", elapsed(&s, second));
    s.advance(4.0);
    assert!(!playing(&s, first), "cue 1 ran once and ended");
    // Back before cue 1: nothing stops, and cue 1 starts again on its frame.
    ltc(&mut s, 1, Some("0:59:59:00"));
    s.advance(0.5);
    assert!(
        playing(&s, second),
        "a playing cue after the new time plays on"
    );
    play_until(&mut s, "cue 1 again on its frame", |s| playing(s, first));
    assert!(s.shows("cue 2, playing"));
    assert!(!playing(&s, third));
    assert_eq!(state_of(&s), Some(TimecodeInputState::Running));
}

#[test]
fn timecode_returns_after_a_stop() {
    let mut s = ltc_workspace(&[("1:00:00:00", 60.0), ("1:00:01:00", 60.0)]);
    let [first, second] = [cue_id(1), cue_id(2)];
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    ltc(&mut s, 1, Some("0:59:59:00"));
    s.advance(3.0);
    assert!(playing(&s, first) && playing(&s, second));
    // The code stops at 1:00:02:00: after the freewheel both are paused.
    ltc(&mut s, 1, None);
    play_until(&mut s, "paused by the stop", |s| {
        s.store().state(first).state == WireCueState::Paused
    });
    let held = elapsed(&s, first);
    // The operator stops cue 2 meanwhile.
    select_row(&mut s, second);
    let title = openlab_app::cues::title(s.store(), s.store().cue(second).unwrap());
    let at = s.row(&title).center();
    s.right_click_at(at);
    s.click(strings::ROW_PANIC);
    s.settle();
    play_until(&mut s, "cue 2 stopped", |s| {
        s.store().state(second).state == WireCueState::Idle
    });
    // Back at the same time: cue 1 resumes where it was. The stopped cue is not resumed: its
    // trigger lies behind the code, so the on-start choice starts it again from where it would be.
    ltc(&mut s, 1, Some("1:00:02:01"));
    play_until(&mut s, "cue 1 resumes", |s| playing(s, first));
    assert!(
        (elapsed(&s, first) - held).abs() < 1.0,
        "resumed, not moved: {held} then {}",
        elapsed(&s, first)
    );
    assert!(s.shows("cue 1, playing"));
    play_until(&mut s, "cue 2 started by the on-start choice", |s| {
        playing(s, second)
    });
    assert!(elapsed(&s, second) < 2.0, "{}", elapsed(&s, second));

    // Stopped again, back at another time: cue 1 is seeked there, cue 2 (passed) starts by the
    // on-start choice from where it would be.
    ltc(&mut s, 1, None);
    play_until(&mut s, "paused again", |s| {
        s.store().state(first).state == WireCueState::Paused
    });
    ltc(&mut s, 1, Some("1:00:30:00"));
    play_until(&mut s, "both run at the new time", |s| {
        playing(s, first) && playing(s, second)
    });
    s.advance(0.3);
    assert!(elapsed(&s, first) > 29.0, "{}", elapsed(&s, first));
    assert!(elapsed(&s, second) > 28.0, "{}", elapsed(&s, second));
}

/// An input that carries sound but no code (a steady level, then noise): no cue starts, and the
/// tab, the status window and the Warnings rows say the input cannot be read; good code then
/// locks, fires the cue and clears it.
#[test]
fn an_unreadable_ltc_input_warns_and_starts_nothing() {
    let mut s = ltc_workspace(&[("1:00:00:00", 5.0)]);
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::DoNotStart);
    list_timecode_tab(&mut s);
    s.advance(1.0);
    s.until("unreadable", |s| {
        status_of(s).and_then(|st| st.problem) == Some(TimecodeInputProblem::Unreadable)
    });
    let words = tc::problem(TimecodeInputProblem::Unreadable);
    assert!(s.shows(words), "the tab says why");
    assert!(!playing(&s, cue_id(1)));
    let title = openlab_app::cues::title(s.store(), s.store().cue(cue_id(1)).unwrap());
    let rows = openlab_app::ui::warnings::rows(s.store());
    let row = rows.iter().find(|r| r.cue == Some(cue_id(1))).unwrap();
    assert!(row.detail.contains(words), "{}", row.detail);
    assert!(warnings_say(&mut s, &title));
    s.key(CTRL | SHIFT, Key::E);
    s.until("the status window", |s| s.h.state().timecode_status.open);
    assert!(s.h.query_all_by_label_contains(words).next().is_some());
    s.h.state_mut().timecode_status.open = false;
    s.settle();

    // Good code: it locks, the cue starts on its frame, the warning goes.
    ltc(&mut s, 1, Some("0:59:59:15"));
    play_until(&mut s, "the cue fires", |s| playing(s, cue_id(1)));
    assert_eq!(status_of(&s).unwrap().problem, None);
    assert!(!s.shows(words));
    let rows = openlab_app::ui::warnings::rows(s.store());
    assert!(rows.iter().all(|r| r.cue != Some(cue_id(1))));
}

/// The list's status after the app comes back: a list that cannot read its input says so in the
/// new app's tab and Warnings rows, with nothing about it changing meanwhile.
#[test]
fn a_relaunched_app_shows_each_lists_timecode_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.ends_with_app = false;
    let mut s = Screen::starting(launch.clone(), Look::default(), dir);
    plug_input(&mut s, DESK_IN, 2);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[5.0]);
    let mut value = s.store().cue(cue_id(1)).unwrap().triggers.clone();
    value.timecode = trigger_at("1:00:00:00");
    let key = key_of(&s);
    let set = openlab_app::cues::set(cue_id(1), openlab_core::CueProperty::Triggers { value });
    s.h.state_mut().client.edit(key, set, None);
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 1, TimecodeStart::AllEarlier);
    s.advance(1.0);
    s.until("unreadable", |s| {
        status_of(s).and_then(|st| st.problem) == Some(TimecodeInputProblem::Unreadable)
    });
    let dir = s.killed();

    let mut s = Screen::starting(launch, Look::default(), dir);
    s.until("the show", |s| !s.h.state().windows().is_empty());
    s.until("the new app has the list's status", |s| {
        status_of(s).and_then(|st| st.problem) == Some(TimecodeInputProblem::Unreadable)
    });
    list_timecode_tab(&mut s);
    assert!(s.shows(tc::problem(TimecodeInputProblem::Unreadable)));
    let title = openlab_app::cues::title(s.store(), s.store().cue(cue_id(1)).unwrap());
    assert!(warnings_say(&mut s, &title));
}

/// Set a timecode trigger, kept: the trigger and the list's settings come back from the file;
/// a pasted copy of the cue has its trigger off at 0:00:00:00.
#[test]
fn a_timecode_trigger_and_the_lists_sync_survive_save_and_reopen() {
    let mut s = ltc_workspace(&[("1:00:05:00", 5.0)]);
    let id = cue_id(1);
    let list = s.store().workspace().cue_lists[0].id;
    follow_ltc(&mut s, list, 2, TimecodeStart::Lookback);
    let synced = list_timecode(&s);
    let file = s.dir.path().join("timecode.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL | SHIFT, Key::S);
    s.until("saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::O);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    s.until("the cue is back", |s| s.store().cue(id).is_some());
    assert_eq!(list_timecode(&s), synced, "every setting as saved");
    select_row(&mut s, id);
    tab(&mut s, "Triggers");
    assert!(checked(&s, tc::TRIGGER_ON));
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "1:00:05:00");
    list_timecode_tab(&mut s);
    assert_eq!(
        shown_in(&s, tc::ON_START),
        tc::on_start(TimecodeStart::Lookback)
    );
    assert_eq!(shown_in(&s, tc::CHANNEL), tc::channel(2));
    // As wide for this two-input device as for 64 inputs, so nothing beside it moves.
    let channel =
        s.h.get_by_role_and_label(Role::ComboBox, tc::CHANNEL)
            .rect();
    assert!((channel.width() - 104.0).abs() < 1.0, "{channel:?}");

    // A pasted copy: its own trigger off at the start of the day, the original's kept.
    select_row(&mut s, id);
    s.copy();
    s.paste();
    s.until("a pasted copy", |s| s.row_names().len() == 2);
    let copy = s.window().selection.one().unwrap();
    assert_ne!(copy, id);
    assert_eq!(trigger_of(&s, copy), TimecodeTrigger::default());
    assert!(trigger_of(&s, id).enabled);
    tab(&mut s, "Triggers");
    assert!(!checked(&s, tc::TRIGGER_ON));
    assert_eq!(field_text(&s, tc::TRIGGER_TIME), "0:00:00:00");
}

/// Two cues are clicked, and both answers are in before the news of either playhead move. As the
/// first one's comes the second stays selected, in the workspace window and in a list window: Cut
/// and Delete take it and no other.
#[test]
fn cut_and_delete_take_the_cue_clicked_last_while_the_playheads_news_is_late() {
    use openlab_app::ui::actions::Action;
    for (cut, in_list_window) in [(true, false), (false, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let news = dir.path().join("news");
        let mut launch = common::launch(dir.path());
        launch.arguments.push("--virtual-news".into());
        launch.arguments.push(news.to_str().unwrap().into());
        let mut s = Screen::starting(launch, Look::default(), dir);
        s.click(strings::LAUNCH_NEW);
        s.until("the workspace", |s| !s.h.state().windows().is_empty());
        s.add_waits(&[1.0, 2.0, 3.0, 4.0]);
        if in_list_window {
            s.click(strings::action(Action::ToggleSidebar));
            s.click(strings::OPEN_IN_WINDOW);
            s.settle();
        }
        let names = s.row_names();
        let which = usize::from(in_list_window);
        let [second, third] = [1, 2].map(|i| all_at(&s, &names[i])[which].center());
        let list = s.window().list;
        let head = |s: &Screen| s.store().playhead(list);
        assert_eq!(head(&s), Some(cue_id(1)));

        let seq = s.store().runtime_seq();
        std::fs::write(&news, seq.to_string()).unwrap();
        s.click_at(second, NONE);
        s.click_at(third, NONE);
        s.settle();
        assert_eq!(head(&s), Some(cue_id(1)), "the answers came first");
        // One message at a time up to the first move: other news may still have been on its way when
        // `seq` was read, and it comes before the move.
        let mut up_to = seq;
        s.until("the first move", |s| {
            let moved = head(s) == Some(cue_id(2));
            if !moved && s.store().runtime_seq() >= up_to {
                up_to += 1;
                std::fs::write(&news, up_to.to_string()).unwrap();
            }
            moved
        });
        let chosen = |s: &Screen| {
            let w = s.window();
            let of = if in_list_window {
                w.list_windows[0].selection()
            } else {
                &w.selection
            };
            of.in_order(s.store())
        };
        assert_eq!(chosen(&s), [cue_id(3)]);
        if cut {
            s.h.event(egui::Event::Cut);
        } else {
            s.key_down(NONE, Key::Delete, false);
        }
        s.frame();
        std::fs::remove_file(&news).unwrap();
        s.until("a cue goes", |s| {
            s.store().workspace().cue_lists[0].cues.len() < 4
        });
        s.settle();
        let left = s.store().workspace().cue_lists[0].cues.iter();
        let left: Vec<_> = left.map(|c| c.id).collect();
        assert_eq!(left, [cue_id(1), cue_id(2), cue_id(4)]);
    }
}

/// GO, then a click on the cue it fired before the playhead's move is heard of: the cue still shows
/// standing by, and it is what stands by in the end.
#[test]
fn a_click_on_the_cue_just_fired_has_it_stand_by_again() {
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-news".into());
    launch.arguments.push(news.to_str().unwrap().into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0, 30.0]);
    let list = s.window().list;
    let first = s.row("1 \u{b7} cue 1").center();
    std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
    s.key(NONE, Key::Space);
    assert_eq!(s.store().playhead(list), Some(cue_id(1)), "not heard yet");
    s.click_at(first, NONE);
    s.settle();
    std::fs::remove_file(&news).unwrap();
    s.until("it plays", |s| playing(s, cue_id(1)));
    while s.wait() {
        s.frame();
    }
    assert_eq!(s.store().playhead(list), Some(cue_id(1)));
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"]);
}

/// A cue is clicked, and a cue added, a paste and a group made at once, before the news of the
/// click: what is made is chosen and stays so as all of it comes, and Delete takes that and not the
/// cue clicked.
#[test]
fn a_cue_made_right_after_a_click_stays_chosen_as_the_clicks_news_comes() {
    for made_by in ["add", "paste", "group"] {
        let dir = tempfile::tempdir().unwrap();
        let news = dir.path().join("news");
        let mut launch = common::launch(dir.path());
        launch.arguments.push("--virtual-news".into());
        launch.arguments.push(news.to_str().unwrap().into());
        let mut s = Screen::starting(launch, Look::default(), dir);
        s.click(strings::LAUNCH_NEW);
        s.until("the workspace", |s| !s.h.state().windows().is_empty());
        s.add_waits(&[1.0, 2.0, 3.0]);
        s.click_at(s.row("2 \u{b7} cue 2").center(), NONE);
        s.settle();
        s.copy();
        let list = s.window().list;
        s.until("it stands by", |s| {
            s.store().playhead(list) == Some(cue_id(2))
        });

        std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
        s.click_at(s.row("3 \u{b7} cue 3").center(), NONE);
        s.settle();
        match made_by {
            "add" => s.key_unanswered(CTRL, Key::Num2),
            "paste" => s.h.event(egui::Event::Paste(s.clipboard.clone())),
            _ => s.key_unanswered(CTRL, Key::Num0),
        }
        s.frame();
        assert_eq!(s.store().playhead(list), Some(cue_id(2)), "not heard yet");
        std::fs::remove_file(&news).unwrap();
        // No frame between: the click's news and what was made are taken in as one.
        while s.wait() {}
        let old = [1, 2, 3].map(cue_id);
        let ids = |s: &Screen| -> Vec<_> { s.store().workspace().cues().map(|c| c.id).collect() };
        s.until("it is made", |s| ids(s).len() == 4);
        s.settle();
        let made = ids(&s).into_iter().find(|id| !old.contains(id)).unwrap();
        assert_eq!(
            s.window().selection.in_order(s.store()),
            [made],
            "{made_by}"
        );
        s.until("it stands by", |s| s.store().playhead(list) == Some(made));
        assert_eq!(s.window().selection.in_order(s.store()), [made]);
        s.key(NONE, Key::Delete);
        s.until("it is gone", |s| !ids(s).contains(&made));
        // A group's cues stay when it goes.
        assert_eq!(ids(&s), old, "{made_by}");
    }
}

/// Cut, Paste moves a cue and it keeps its timecode trigger; a second Paste, a Copy's Paste, and
/// a Paste after the Cut was Undone are copies whose trigger is off, so no frame has two cues.
#[test]
fn a_cut_cue_keeps_its_timecode_trigger_when_pasted_and_a_copy_does_not() {
    use openlab_core::{CueProperty, TimecodeTrigger, TriggerTimeFormat};
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let set = TimecodeTrigger {
        enabled: true,
        format: TriggerTimeFormat::RealTime,
        hours: 1,
        minutes: 2,
        seconds: 3,
        fraction: 4,
    };
    let key = s.window().key;
    let mut triggers = s.store().cue(cue_id(1)).unwrap().triggers.clone();
    triggers.timecode = set;
    let edit = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Triggers { value: triggers },
    };
    s.h.state_mut().client.edit(key, edit, None);
    s.settle();
    let timecodes = |s: &Screen| -> Vec<bool> {
        let w = s.store().workspace();
        w.cue_lists[0]
            .cues
            .iter()
            .map(|c| c.triggers.timecode.enabled)
            .collect()
    };
    let on = |s: &Screen| timecodes(s).iter().filter(|t| **t).count();
    assert_eq!(timecodes(&s), [true, false]);
    // Cut, Undo, Paste: the cue is back, so the paste is a copy.
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.cut();
    assert_eq!(timecodes(&s), [false]);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(timecodes(&s), [true, false]);
    s.paste();
    assert_eq!((timecodes(&s).len(), on(&s)), (3, 1));
    // Cut that cue, Paste: it moves back with its trigger; the next Paste is a copy.
    let moved = s.store().workspace().cue_lists[0]
        .cues
        .iter()
        .position(|c| c.triggers.timecode.enabled)
        .unwrap();
    let name = s.row_names()[moved].clone();
    s.click_at(s.row(&name).center(), NONE);
    s.cut();
    assert_eq!((timecodes(&s).len(), on(&s)), (2, 0));
    s.paste();
    assert_eq!((timecodes(&s).len(), on(&s)), (3, 1));
    s.paste();
    assert_eq!((timecodes(&s).len(), on(&s)), (4, 1));
    // A Copy of the moved cue pastes with the trigger off.
    let moved = s.store().workspace().cue_lists[0]
        .cues
        .iter()
        .position(|c| c.triggers.timecode.enabled)
        .unwrap();
    let name = s.row_names()[moved].clone();
    s.click_at(s.row(&name).center(), NONE);
    s.copy();
    s.paste();
    assert_eq!((timecodes(&s).len(), on(&s)), (5, 1));
}

// Carts (CL-04): each flow of the cart's checklist, on the real engine.

/// A new workspace with the sidebar open and a cart made with New Cart, shown.
fn with_cart() -> Screen {
    let mut s = Screen::workspace();
    show_new_cart(&mut s);
    s
}

fn show_new_cart(s: &mut Screen) {
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart is shown", |s| shown_is_cart(s));
}

fn shown_is_cart(s: &Screen) -> bool {
    s.store().list(s.window().list).is_some_and(|l| l.is_cart())
}

fn at_tile(row: u16, column: u16) -> openlab_core::CartPosition {
    openlab_core::CartPosition { row, column }
}

/// The cue on a tile of the cart shown.
fn tile_cue(s: &Screen, row: u16, column: u16) -> Option<openlab_core::Cue> {
    openlab_app::cues::cart_cue(s.store(), s.window().list, at_tile(row, column)).cloned()
}

fn tile_title(s: &Screen, row: u16, column: u16) -> String {
    let cue = tile_cue(s, row, column).unwrap();
    openlab_app::cues::title(s.store(), &cue)
}

/// Where a tile is drawn, empty or holding a cue.
fn tile(s: &Screen, row: u16, column: u16) -> eframe::egui::Rect {
    match tile_cue(s, row, column) {
        Some(_) => s.row(&tile_title(s, row, column)),
        None => s.at(&strings::empty_tile(row, column)),
    }
}

/// A sound dropped onto an empty tile: an Audio cue there, ready to play.
fn drop_sound(s: &mut Screen, name: &str, seconds: f64, row: u16, column: u16) {
    let file = sounds(s, &[name], seconds);
    let at = tile(s, row, column).center();
    s.drop_files_at(at, &file);
    s.until("the tile's cue", |s| {
        tile_cue(s, row, column).is_some_and(|c| s.store().state(c.id).state == WireCueState::Idle)
    });
}

/// The start button of a tile, clicked.
fn start_tile(s: &mut Screen, row: u16, column: u16) {
    let title = tile_title(s, row, column);
    s.click(&strings::start_tile(&title));
    s.settle();
}

fn tile_state(s: &Screen, row: u16, column: u16) -> WireCueState {
    s.store().state(tile_cue(s, row, column).unwrap().id).state
}

#[test]
fn create_a_cart_from_the_sidebar() {
    let mut s = with_cart();
    let cart = s.store().list(s.window().list).unwrap().clone();
    assert_eq!(cart.name, "Cue Cart");
    assert_eq!(
        cart.cart,
        Some(openlab_core::CartGrid {
            rows: 4,
            columns: 4
        })
    );
    // Its 16 tiles, all empty, in four rows of four.
    for (row, column) in [(1, 1), (1, 4), (3, 1), (3, 4)] {
        assert!(s.shows(&strings::empty_tile(row, column)));
    }
    assert!(!s.shows(&strings::empty_tile(1, 5)));
    assert!(tile(&s, 1, 2).left() > tile(&s, 1, 1).right());
    assert!(tile(&s, 2, 1).top() > tile(&s, 1, 1).bottom());
    // The sidebar row, the tab, the footer, the title and the GO area say it is a cart.
    let row = s.h.get_by_role_and_label(Role::ListItem, "Cue Cart");
    let picked = row.accesskit_node().toggled();
    assert_eq!(picked, Some(eframe::egui::accesskit::Toggled::True));
    assert!(s.shows(&strings::lists_tab(1, 1)));
    assert!(s.shows(&strings::cue_count(0, 1, 1)));
    let app = s.h.state();
    let doc = app.client.doc(s.window().key).unwrap();
    assert!(openlab_app::ui::window::title(doc, s.window()).contains("Cue Cart"));
    assert!(s.shows(strings::PREVIEW));
    assert!(s.shows(strings::NOTHING_STANDING_BY));
    assert_eq!(s.standby(), None);
    // The inspector shows the new cart, not "no cue selected".
    let grid = s.h.query_by_role_and_label(Role::Tab, "Grid Size");
    assert!(grid.is_some(), "the cart's own tabs");
    // A second cart is numbered.
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the second cart", |s| {
        s.store()
            .list(s.window().list)
            .is_some_and(|l| l.name == "Cue Cart 2")
    });
    assert!(s.shows(&strings::lists_tab(1, 2)));
    // In Show Mode no cart is made.
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.settle();
    s.until("the button off", |s| {
        let new = s.h.get_by_label(strings::NEW_CART);
        new.accesskit_node().is_disabled()
    });
}

#[test]
fn add_a_cue_to_a_tile() {
    let mut s = with_cart();
    // A tile chosen takes the next new cue.
    s.click_at(tile(&s, 2, 3).center(), NONE);
    s.menu(strings::menu::CUES, "Memo");
    s.until("the memo", |s| tile_cue(s, 2, 3).is_some());
    assert!(s.shows(&tile_title(&s, 2, 3)));
    // A file dropped on an empty tile is an Audio cue aimed at it there.
    drop_sound(&mut s, "bell", 2.0, 1, 1);
    let audio = tile_cue(&s, 1, 1).unwrap();
    assert!(matches!(audio.kind, CueKind::Audio { .. }));
    assert_eq!(audio.continue_mode, ContinueMode::DoNotContinue);
    // On a tile that holds a cue it is refused, and nothing changes.
    let before = s.store().list(s.window().list).unwrap().cues.len();
    let file = sounds(&s, &["other"], 1.0);
    let at = tile(&s, 2, 3).center();
    s.drop_files_at(at, &file);
    s.settle();
    assert_eq!(s.store().list(s.window().list).unwrap().cues.len(), before);
    assert!(s.shows(strings::TILE_TAKEN));
    // The empty tile's menu: Paste, which puts the copied cue on that tile.
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.copy();
    s.right_click_at(tile(&s, 2, 4).center());
    s.click(strings::action(openlab_app::ui::actions::Action::Paste));
    // The system answers the app's ask for the clipboard with its text.
    s.paste();
    s.until("the pasted cue", |s| tile_cue(s, 2, 4).is_some());
    assert!(matches!(
        tile_cue(&s, 2, 4).unwrap().kind,
        CueKind::Audio { .. }
    ));
    // A Group cue is refused in a cart, with why.
    let before = s.store().list(s.window().list).unwrap().cues.len();
    s.menu(strings::menu::CUES, "Group");
    s.settle();
    assert_eq!(s.store().list(s.window().list).unwrap().cues.len(), before);
    assert!(s.shows(strings::GROUP_IN_CART));
}

/// A workspace with a display and a cart shown, a movie of so many frames, 25 a second, dropped on its
/// tile (2, 3), and that movie. `None`, the test skipped, as
/// `a_video_cue_with_a_movie_plays_on_the_stage_host_and_stops` is.
fn with_movie_on_a_tile(frames: u16) -> Option<(Screen, std::path::PathBuf)> {
    let skip = |why: &str| {
        common::skip(why);
        None
    };
    let Some(host) = common::stage_host() else {
        return skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let movie = s.dir.path().join("clip.mov");
    if let Err(why) = common::make_movie(&host, &movie, "h264", frames, 25) {
        return skip(&format!("no test movie here: {why}"));
    }
    match common::decodes_reliably(&host, &movie) {
        Ok(false) if !common::stage_required() => {
            return skip("the movie decodes in a virtual machine's hardware");
        }
        Ok(_) => {}
        Err(why) => panic!("the decoder test: {why}"),
    }
    show_new_cart(&mut s);
    let at = tile(&s, 2, 3).center();
    s.drop_files_at(at, std::slice::from_ref(&movie));
    // Told once without a length first, while the file is still being read.
    s.until("the movie's length", |s| {
        (s.store().durations.values()).any(|d| d.duration.is_some())
    });
    s.settle();
    Some((s, movie))
}

/// The words drawn on a tile.
fn tile_words(s: &Screen, row: u16, column: u16) -> Vec<String> {
    let shown = tile(s, row, column);
    let words = s.drawn_words().into_iter();
    let inside = words.filter(|(_, at, _)| shown.contains(*at));
    inside.map(|(text, ..)| text).collect()
}

/// A movie dropped on an empty tile is a Video cue there, on the workspace's stage; its start button
/// plays it: the tile says so with the movie's time and bar, the picture is on the display, and Esc
/// ends both.
#[test]
fn a_movie_dropped_on_a_tile_shows_and_plays_there() {
    let Some((mut s, movie)) = with_movie_on_a_tile(100) else {
        return;
    };
    let at = tile(&s, 2, 3).center();
    let cue = tile_cue(&s, 2, 3).expect("on the tile it was dropped on");
    let CueKind::Video { stage, .. } = &cue.kind else {
        panic!("{:?}", cue.kind);
    };
    assert_eq!(*stage, Some(s.store().workspace().stages[0].id));
    let title = tile_title(&s, 2, 3);
    assert!(title.ends_with("clip.mov"), "{title}");
    let words = |s: &Screen| tile_words(s, 2, 3);
    let length = openlab_app::times::running(4.0);
    assert!(words(&s).contains(&length), "its length: {:?}", words(&s));

    start_tile(&mut s, 2, 3);
    s.advance(1.0);
    assert_eq!(tile_state(&s, 2, 3), WireCueState::Running);
    let playing = strings::state(WireCueState::Running);
    assert!(s.shows(&format!("{title}, {playing}")));
    assert!(!words(&s).contains(&length), "it counts: {:?}", words(&s));
    let frame = display_frame(&mut s).expect("the movie is on V1");
    assert!((15..=35).contains(&frame), "{frame}");
    // A second movie is refused on a tile that has one.
    s.drop_files_at(at, &[movie]);
    assert_eq!(s.store().list(s.window().list).unwrap().cues.len(), 1);
    assert!(s.shows(strings::TILE_TAKEN));

    for _ in 0..2 {
        s.key(NONE, Key::Escape);
        s.advance(0.1);
    }
    assert_eq!(tile_state(&s, 2, 3), WireCueState::Idle);
    assert!(words(&s).contains(&length), "its length again");
    assert_eq!(display_frame(&mut s), None, "the picture left V1");
}

/// A movie on a tile, set to loop: it plays on past its length, the tile saying so and counting;
/// paused, the tile says that and its time and the picture stand still; resumed, both go on.
#[test]
fn a_movie_on_a_tile_shows_it_playing_paused_and_looping() {
    let Some((mut s, _)) = with_movie_on_a_tile(50) else {
        return;
    };
    let cue = tile_cue(&s, 2, 3).unwrap();
    let mut kind = cue.kind.clone();
    if let CueKind::Video { timing, .. } = &mut kind {
        timing.last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    s.edit(Command::SetCueProperty {
        id: cue.id,
        property: openlab_core::CueProperty::Kind { value: kind },
    });
    let title = tile_title(&s, 2, 3);
    let says = |s: &Screen, state| {
        assert_eq!(tile_state(s, 2, 3), state);
        assert!(s.shows(&format!("{title}, {}", strings::state(state))));
    };

    start_tile(&mut s, 2, 3);
    // Two seconds of movie: a second into its second pass.
    s.advance(3.0);
    says(&s, WireCueState::Running);
    let frame = display_frame(&mut s).expect("the movie is on V1");
    assert!((15..=35).contains(&frame), "{frame}");
    let words = tile_words(&s, 2, 3);
    s.advance(0.4);
    assert_ne!(tile_words(&s, 2, 3), words, "it counts");

    s.key(NONE, Key::OpenBracket);
    s.advance(0.2);
    says(&s, WireCueState::Paused);
    let (words, frame) = (tile_words(&s, 2, 3), display_frame(&mut s));
    assert!(frame.is_some(), "the picture stays up");
    s.advance(1.0);
    assert_eq!(tile_words(&s, 2, 3), words, "its time stands still");
    assert_eq!(display_frame(&mut s), frame, "and its picture");

    s.key(NONE, Key::CloseBracket);
    s.advance(0.4);
    says(&s, WireCueState::Running);
    assert_ne!(tile_words(&s, 2, 3), words, "it counts on");
    assert_ne!(display_frame(&mut s), frame, "from the frame it held");
}

#[test]
fn fire_a_tile_by_click() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    drop_sound(&mut s, "two", 10.0, 1, 2);
    // The start button starts its cue and leaves the selection as it was.
    s.click_at(tile(&s, 1, 2).center(), NONE);
    s.settle();
    start_tile(&mut s, 1, 1);
    assert_eq!(s.selected(), [tile_title(&s, 1, 2)]);
    s.advance(1.0);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Idle);
    // The tile says it plays, and the cue is among the active ones.
    let playing = format!(
        "{}, {}",
        tile_title(&s, 1, 1),
        strings::state(WireCueState::Running)
    );
    assert!(s.shows(&playing));
    assert!(s.shows(&strings::active_count_tab(1)));
    // Again while it plays: its second trigger, nothing by default.
    start_tile(&mut s, 1, 1);
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    // A cue with no file is broken: its tile is marked and has no start button.
    s.click_at(tile(&s, 2, 4).center(), NONE);
    s.menu(strings::menu::CUES, "Audio");
    s.until("the broken cue", |s| tile_cue(s, 2, 4).is_some());
    s.settle();
    let title = tile_title(&s, 2, 4);
    assert_eq!(tile_state(&s, 2, 4), WireCueState::Broken);
    assert!(s.shows(&format!(
        "{title}, {}",
        strings::state(WireCueState::Broken)
    )));
    assert!(!s.shows(&strings::start_tile(&title)));
}

#[test]
fn fire_by_key_preview_and_space() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    drop_sound(&mut s, "two", 10.0, 1, 2);
    // Space starts the selected tile and moves no playhead.
    s.click_at(tile(&s, 1, 2).center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.settle();
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Running);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Idle);
    assert_eq!(s.standby(), None);
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Idle);
    // The masthead's Preview button does the same.
    s.click(strings::PREVIEW);
    s.settle();
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    // V previews the selected tile.
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    let first = tile_cue(&s, 1, 1).unwrap().id;
    s.key(NONE, Key::V);
    s.settle();
    s.advance(0.2);
    s.until("V previews the tile", |s| {
        s.store().previewing.contains(&first)
    });
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Idle);
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    assert!(s.store().previewing.is_empty());
    // A cart cue's hotkey fires it with a cue list shown.
    let id = tile_cue(&s, 1, 1).unwrap().id;
    let mut triggers = tile_cue(&s, 1, 1).unwrap().triggers;
    triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f6".to_owned(),
        modifiers: Default::default(),
    });
    triggers.hotkey_enabled = true;
    s.edit(Command::SetCueProperty {
        id,
        property: openlab_core::CueProperty::Triggers { value: triggers },
    });
    let main = s.store().workspace().cue_lists[0].name.clone();
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &main)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    assert!(!shown_is_cart(&s));
    s.key(NONE, Key::F6);
    s.settle();
    s.advance(0.5);
    assert_eq!(s.store().state(id).state, WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    // In Show Mode the masthead has no Preview button, and a tile still fires.
    let cart = s.store().workspace().cue_lists[1].name.clone();
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &cart)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.settle();
    s.until("no Preview in Show Mode", |s| !s.shows(strings::PREVIEW));
    // Show Mode over a cart has no masthead at all (QLab 5, manual p. 136): no standby line, no notes.
    assert!(!s.shows(strings::NOTHING_STANDING_BY));
    start_tile(&mut s, 1, 2);
    s.advance(0.5);
    s.until("it plays", |s| tile_state(s, 1, 2) == WireCueState::Running);
    // A cue list in Show Mode keeps it, and Edit Mode over the cart has it back with Preview.
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &main)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    assert!(s.shows(strings::action(openlab_app::ui::actions::Action::Go)));
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &cart)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    s.click(strings::action(openlab_app::ui::actions::Action::EditMode));
    s.settle();
    s.until("Preview again", |s| s.shows(strings::PREVIEW));
    assert!(s.shows(strings::NOTHING_STANDING_BY));
}

/// The start button pressed and held for `seconds`, then let go.
fn hold_start(s: &mut Screen, row: u16, column: u16, seconds: f64) {
    let title = tile_title(s, row, column);
    let at = s.at(&strings::start_tile(&title)).center();
    s.h.event(Event::PointerMoved(at));
    s.frame();
    for pressed in [true, false] {
        s.h.event(Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        });
        s.frame();
        s.settle();
        if pressed {
            s.advance(seconds);
            assert_eq!(tile_state(s, row, column), WireCueState::Running);
        }
    }
    s.frame();
    s.settle();
    s.advance(0.1);
}

#[test]
fn second_trigger_on_release() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    let id = tile_cue(&s, 1, 1).unwrap().id;
    s.edit(Command::SetCueProperty {
        id,
        property: openlab_core::CueProperty::SecondTrigger {
            value: openlab_core::SecondTrigger::Stop,
        },
    });
    // With the box off, letting go does nothing.
    hold_start(&mut s, 1, 1, 1.0);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    // On: pressing starts it, letting go is its second trigger, and it stops.
    s.edit(Command::SetCueProperty {
        id,
        property: openlab_core::CueProperty::SecondTriggerOnRelease { value: true },
    });
    hold_start(&mut s, 1, 1, 1.0);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Idle);
}

/// Two steps of a cart's stepper before a slow engine answers are two (Mac: the stepper counts on),
/// and the tab key commands stop at the strip's ends, a list's tabs and a cue's
/// (CueListInspectorView.swift:124-129, NSTabView's next and previous item).
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_carts_steps_add_up_and_the_inspectors_tabs_stop_at_their_ends() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    // The strip draws the chosen tab's name and the rest's alike: which it is, its node says.
    let shown = |s: &Screen| {
        let mut tabs = s.h.query_all_by_role(Role::Tab);
        // The footer's two modes are tabs too.
        let modes = ["Edit Mode", "Show Mode"];
        let on = tabs.find(|n| {
            let n = n.accesskit_node();
            n.toggled() == Some(egui::accesskit::Toggled::True)
                && !n.label().is_some_and(|l| modes.contains(&l.as_str()))
        });
        on.and_then(|n| n.accesskit_node().label())
    };
    let tab = |s: &mut Screen, key| {
        s.key(CTRL, key);
        shown(s)
    };
    let first = shown(&s);
    assert!(first.is_some());
    assert_eq!(tab(&mut s, Key::ArrowLeft), first);
    let second = tab(&mut s, Key::ArrowRight);
    assert_ne!(second, first);
    assert_eq!(tab(&mut s, Key::ArrowRight), second, "a Wait cue has two");

    s.key(CTRL, Key::L);
    s.click(strings::NEW_CART);
    s.settle();
    for _ in 0..4 {
        s.key(CTRL, Key::ArrowRight);
    }
    assert!(s.shows(strings::GRID_SIZE), "the last tab");
    let size = |s: &Screen| s.store().workspace().cue_lists[1].cart.unwrap();
    let before = size(&s);
    let step = s.at(&format!("{} +", strings::GRID_ROWS)).center();
    let paused = s.pause_engine();
    s.click_at(step, NONE);
    s.click_at(step, NONE);
    drop(paused);
    s.settle();
    assert_eq!(size(&s).rows, before.rows + 2);
}

/// A Memo cue on an empty tile, made from the Cues menu with that tile chosen.
fn memo_at(s: &mut Screen, row: u16, column: u16) {
    s.click_at(tile(s, row, column).center(), NONE);
    s.menu(strings::menu::CUES, "Memo");
    s.until("the memo", |s| tile_cue(s, row, column).is_some());
}

fn tile_of(s: &Screen, id: openlab_core::CueId) -> Option<openlab_core::CartPosition> {
    s.store().cue(id).and_then(|c| c.cart_position)
}

#[test]
fn move_copy_paste_and_delete_tiles() {
    let mut s = with_cart();
    for column in 1..=3 {
        memo_at(&mut s, 1, column);
    }
    let [a, b, c] = [1, 2, 3].map(|column| tile_cue(&s, 1, column).unwrap().id);
    let number = s.store().cue(a).unwrap().number.clone();
    // Dragged to an empty tile, it moves there; Undo puts it back.
    s.drag(tile(&s, 1, 1).center(), tile(&s, 2, 2).center());
    s.until("moved", |s| tile_of(s, a) == Some(at_tile(2, 2)));
    s.key(CTRL, Key::Z);
    s.until("put back", |s| tile_of(s, a) == Some(at_tile(1, 1)));
    // Onto a tile another cue holds: refused, nothing swapped or lost.
    s.drag(tile(&s, 1, 2).center(), tile(&s, 1, 3).center());
    s.settle();
    assert_eq!(tile_of(&s, b), Some(at_tile(1, 2)));
    assert_eq!(tile_of(&s, c), Some(at_tile(1, 3)));
    // Copied and pasted onto the empty tile chosen.
    s.click_at(tile(&s, 1, 3).center(), NONE);
    s.copy();
    s.click_at(tile(&s, 2, 1).center(), NONE);
    s.paste();
    s.until("pasted on the tile", |s| tile_cue(s, 2, 1).is_some());
    // With a cue selected and no tile chosen, the first free tile takes it.
    s.click_at(tile(&s, 1, 3).center(), NONE);
    s.paste();
    s.until("pasted on the first free tile", |s| {
        tile_cue(s, 1, 4).is_some()
    });
    let cues = |s: &Screen| s.store().list(s.window().list).unwrap().cues.len();
    assert_eq!(cues(&s), 5);
    // Cut, and Undo brings it back to its tile.
    s.click_at(tile(&s, 1, 2).center(), NONE);
    s.cut();
    assert_eq!(tile_of(&s, b), None);
    s.key(CTRL, Key::Z);
    s.until("cut undone", |s| tile_of(s, b) == Some(at_tile(1, 2)));
    // Deleted with the key, and Undo restores its tile and number.
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.key(NONE, Key::Delete);
    s.until("deleted", |s| s.store().cue(a).is_none());
    s.key(CTRL, Key::Z);
    s.until("delete undone", |s| tile_of(s, a) == Some(at_tile(1, 1)));
    assert_eq!(s.store().cue(a).unwrap().number, number);
}

#[test]
fn cart_inspector_grid_size() {
    let mut s = with_cart();
    memo_at(&mut s, 2, 3);
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, "Cue Cart")
            .rect()
            .center(),
        NONE,
    );
    s.click(strings::GRID_TAB);
    let grid = |s: &Screen| s.store().list(s.window().list).unwrap().cart.unwrap();
    // The steppers: one more column, the grid redrawn at once.
    s.click(&format!("{} +", strings::GRID_COLUMNS));
    s.until("five columns", |s| grid(s).columns == 5);
    assert!(s.shows(&strings::empty_tile(1, 5)));
    s.click(&format!("{} \u{2212}", strings::GRID_COLUMNS));
    s.until("four columns", |s| grid(s).columns == 4);
    // Typed: out of range is refused with the range, and the field shows the cart's again.
    type_in(&mut s, strings::GRID_ROWS, "16");
    assert!(s.shows(strings::GRID_RANGE));
    assert_eq!(grid(&s).rows, 4);
    type_in(&mut s, strings::GRID_COLUMNS, "0");
    assert_eq!(grid(&s).columns, 4);
    // Up to 15 by 15: the grid scrolls, the last tile is off the window.
    type_in(&mut s, strings::GRID_ROWS, "15");
    type_in(&mut s, strings::GRID_COLUMNS, "15");
    s.until("15 by 15", |s| {
        grid(s)
            == openlab_core::CartGrid {
                rows: 15,
                columns: 15,
            }
    });
    assert!(s.shows(&strings::empty_tile(1, 1)));
    assert!(!s.shows(&strings::empty_tile(15, 15)));
    // Down to one row: the memo on row 2 is in the way, so the engine refuses and the size stays.
    type_in(&mut s, strings::GRID_ROWS, "1");
    assert_eq!(grid(&s).rows, 15);
    let field =
        s.h.get_by_role_and_label(Role::TextInput, strings::GRID_ROWS);
    assert_eq!(field.accesskit_node().value().as_deref(), Some("15"));
    // The tab says why in a whole sentence naming the cue as the list does, never by its id,
    // whole inside the tab at the least window.
    let memo = tile_cue(&s, 2, 3).unwrap();
    let said = "The cart's grid would leave";
    let refusal = s.h.query_all_by_label_contains(said).next().unwrap();
    let text = refusal.accesskit_node().value().unwrap().to_owned();
    assert!(text.ends_with("first."), "{text}");
    assert!(!text.contains(&memo.id.0.to_string()), "{text}");
    assert!(
        text.contains(&format!(
            "leave cue {} off",
            memo.number.as_deref().unwrap()
        )),
        "{text}"
    );
    resize(&mut s, openlab_app::ui::window::MIN_SIZE);
    let refusal = s.h.query_all_by_label_contains(said).next().unwrap().rect();
    assert!(
        refusal.right() <= openlab_app::ui::window::MIN_SIZE.x,
        "the refusal is cut at the window's edge: {refusal:?}"
    );
    resize(&mut s, openlab_app::ui::window::DEFAULT_SIZE);
    // A size then taken clears it.
    type_in(&mut s, strings::GRID_COLUMNS, "14");
    s.until("14 columns", |s| grid(s).columns == 14);
    assert!(!s.shows(said));
    type_in(&mut s, strings::GRID_COLUMNS, "15");
    s.until("15 columns", |s| grid(s).columns == 15);
    // With the memo gone, 1 by 1 holds, and the stepper goes no lower.
    s.edit(Command::RemoveCue {
        id: tile_cue(&s, 2, 3).unwrap().id,
    });
    let row = s.h.get_by_role_and_label(Role::ListItem, "Cue Cart").rect();
    s.click_at(row.center(), NONE);
    type_in(&mut s, strings::GRID_ROWS, "1");
    type_in(&mut s, strings::GRID_COLUMNS, "1");
    s.until("1 by 1", |s| {
        grid(s)
            == openlab_core::CartGrid {
                rows: 1,
                columns: 1,
            }
    });
    s.click(&format!("{} \u{2212}", strings::GRID_ROWS));
    s.settle();
    assert_eq!(grid(&s).rows, 1);
}

#[test]
fn cart_inspector_basics_and_triggers() {
    let mut s = with_cart();
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, "Cue Cart")
            .rect()
            .center(),
        NONE,
    );
    let tabs = |s: &Screen| -> Vec<String> {
        s.h.query_all_by_role(Role::Tab)
            .filter_map(|n| n.accesskit_node().label())
            .collect()
    };
    let shown = tabs(&s);
    assert!(shown.iter().any(|t| t == strings::GRID_TAB));
    assert!(!shown.iter().any(|t| t == strings::timecode::TAB));
    s.click(strings::tab(openlab_app::ui::inspector::Tab::Triggers));
    s.settle();
    // A tile's cue: its continue mode off, at "do not continue".
    memo_at(&mut s, 1, 1);
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.click(strings::tab(openlab_app::ui::inspector::Tab::Basics));
    let pick = s.h.get_by_role_and_label(Role::ComboBox, strings::CONTINUE);
    assert!(pick.accesskit_node().is_disabled());
    let value = pick.accesskit_node().value();
    assert_eq!(
        value.as_deref(),
        Some(strings::continue_mode(ContinueMode::DoNotContinue))
    );
}

#[test]
fn rules_for_what_a_cart_holds() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let wait = cue_id(1);
    s.edit(Command::SetCueProperty {
        id: wait,
        property: openlab_core::CueProperty::ContinueMode {
            value: ContinueMode::AutoContinue,
        },
    });
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.copy();
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart", |s| shown_is_cart(s));
    // A Group is refused, with why.
    s.menu(strings::menu::CUES, "Group");
    s.settle();
    assert!(s.store().list(s.window().list).unwrap().cues.is_empty());
    assert!(s.shows(strings::GROUP_IN_CART));
    // A cue that auto-continues lands as "do not continue".
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.paste();
    s.until("pasted", |s| tile_cue(s, 1, 1).is_some());
    assert_eq!(
        tile_cue(&s, 1, 1).unwrap().continue_mode,
        ContinueMode::DoNotContinue
    );
    // A Start cue in a tile, aimed at the list's cue, runs it.
    memo_at(&mut s, 1, 2);
    s.edit(Command::RemoveCue {
        id: tile_cue(&s, 1, 2).unwrap().id,
    });
    s.click_at(tile(&s, 1, 2).center(), NONE);
    s.menu(strings::menu::CUES, "Start");
    s.until("the start cue", |s| tile_cue(s, 1, 2).is_some());
    s.edit(Command::SetCueProperty {
        id: tile_cue(&s, 1, 2).unwrap().id,
        property: openlab_core::CueProperty::Target { value: Some(wait) },
    });
    start_tile(&mut s, 1, 2);
    s.advance(0.5);
    assert_eq!(s.store().state(wait).state, WireCueState::Running);
}

#[test]
fn switch_and_organise_carts_and_lists() {
    let mut s = with_cart();
    memo_at(&mut s, 1, 1);
    let cart = s.window().list;
    let memo = tile_cue(&s, 1, 1).unwrap().id;
    s.click(strings::NEW_LIST);
    s.settle();
    s.until("the second list", |s| {
        s.store().workspace().cue_lists.len() == 3
    });
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the second cart", |s| {
        s.store().workspace().cue_lists.len() == 4
    });
    // Each shows when picked in the sidebar, the cart with its tile.
    let pick = |s: &mut Screen, name: &str| {
        let row = s.h.get_by_role_and_label(Role::ListItem, name).rect();
        s.click_at(row.center(), NONE);
        s.settle();
    };
    let main = s.store().workspace().cue_lists[0].name.clone();
    pick(&mut s, &main);
    assert!(!shown_is_cart(&s));
    assert!(s.shows(strings::action(openlab_app::ui::actions::Action::Go)));
    pick(&mut s, "Cue Cart");
    assert_eq!(s.window().list, cart);
    assert!(s.shows(&tile_title(&s, 1, 1)));
    // In a window of its own the cart's tiles are there, and they fire.
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
    let title = tile_title(&s, 1, 1);
    assert_eq!(all_at(&s, &strings::start_tile(&title)).len(), 2);
    // The last cue list cannot be deleted while a cart stays; a cart can.
    let second = s.store().workspace().cue_lists[2].name.clone();
    let rows = |s: &Screen| s.store().workspace().cue_lists.len();
    // Deleting a cart with cues asks first, and Undo brings it back with them.
    s.right_click_at(
        s.h.get_by_role_and_label(Role::ListItem, "Cue Cart")
            .rect()
            .center(),
    );
    s.click(strings::DELETE_LIST);
    assert!(s.shows(&strings::delete_list_title("Cue Cart")));
    s.click(strings::action(openlab_app::ui::actions::Action::Delete));
    s.until("the cart is gone", |s| rows(s) == 3);
    assert!(s.store().cue(memo).is_none());
    s.key(CTRL, Key::Z);
    s.until("the cart is back", |s| rows(s) == 4);
    assert_eq!(tile_of(&s, memo), Some(at_tile(1, 1)));
    // With one cue list left, it cannot be deleted.
    s.right_click_at(
        s.h.get_by_role_and_label(Role::ListItem, &second)
            .rect()
            .center(),
    );
    s.click(strings::DELETE_LIST);
    s.click(strings::action(openlab_app::ui::actions::Action::Delete));
    s.until("the second list is gone", |s| rows(s) == 3);
    s.right_click_at(
        s.h.get_by_role_and_label(Role::ListItem, &main)
            .rect()
            .center(),
    );
    let delete = s.h.get_by_label(strings::DELETE_LIST);
    assert!(delete.accesskit_node().is_disabled());
}

/// A cart is renamed and opened in a window of its own from its menu in the sidebar: that window
/// has the tiles, no GO area, and a selection of its own. A Start, a Fade and a Stop cue in the
/// list are aimed at a cue of the cart by its number, and act on it with the list on screen.
#[test]
fn a_cart_is_renamed_and_opened_from_its_menu_and_a_lists_cues_are_aimed_into_it() {
    let mut s = with_cart();
    drop_sound(&mut s, "bed", 30.0, 1, 1);
    drop_sound(&mut s, "sting", 30.0, 1, 2);
    let bed = tile_cue(&s, 1, 1).unwrap().id;
    s.edit(Command::SetCueNumbers {
        numbers: vec![openlab_core::NumberAssignment {
            id: bed,
            number: Some("77".into()),
        }],
    });
    let menu = |s: &mut Screen, name: &str, path: &[&str]| {
        let at = s.h.get_by_role_and_label(Role::ListItem, name).rect();
        s.right_click_at(at.center());
        s.choose_in_menu(path);
    };
    menu(&mut s, "Cue Cart", &[strings::ROW_EDIT, strings::RENAME]);
    type_in(&mut s, strings::LIST_NAME, "Spots");
    s.until("the new name", |s| {
        s.store().workspace().cue_lists[1].name == "Spots"
    });
    assert!(
        s.h.query_by_role_and_label(Role::ListItem, "Spots")
            .is_some()
    );

    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    let previews = all_at(&s, strings::PREVIEW).len();
    menu(&mut s, "Spots", &[strings::OPEN_IN_WINDOW]);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
    let sting = tile_title(&s, 1, 2);
    let tiles = all_at(&s, &strings::start_tile(&sting));
    assert_eq!(tiles.len(), 2, "its tiles are in both windows");
    assert_eq!(all_at(&s, strings::PREVIEW).len(), previews, "no GO area");
    let rows = all_at(&s, &sting);
    s.click_at(rows.last().unwrap().center(), NONE);
    s.settle();
    let there = s.window().list_windows[0].selection();
    let id = tile_cue(&s, 1, 2).unwrap().id;
    assert!(there.contains(id) && !there.contains(bed));
    assert_eq!(s.selected(), [tile_title(&s, 1, 1)], "its own selection");
    let key = key_of(&s);
    s.h.state_mut()
        .window_mut(key)
        .unwrap()
        .list_windows
        .clear();
    s.settle();

    let main = first_list_name(&s);
    pick_list(&mut s, &main);
    assert!(!shown_is_cart(&s));
    let mut aimed = Vec::new();
    for kind in ["start", "fade", "stop"] {
        s.menu(strings::menu::CUES, &strings::menu::new_cue(kind));
        s.until("the cue", |s| s.row_names().len() == aimed.len() + 1);
        s.settle();
        let cue = s.window().selection.one().unwrap();
        type_in(&mut s, strings::TARGET, "77");
        assert_eq!(
            s.store().cue(cue).unwrap().kind.target(),
            Some(bed),
            "{kind}"
        );
        aimed.push(cue);
    }
    let [start, fade, stop] = aimed[..] else {
        panic!("{aimed:?}")
    };
    let kind = openlab_app::cues::change(s.store().cue(fade).unwrap(), |kind| {
        if let CueKind::Fade { levels, .. } = kind {
            levels.master_db = Some(-20.0);
        }
    });
    s.edit(kind.unwrap());
    let go = |s: &mut Screen, cue| {
        select_row(s, cue);
        s.key(NONE, Key::Space);
        s.advance(0.5);
        s.store().state(bed).state
    };
    assert_eq!(go(&mut s, start), WireCueState::Running);
    assert_eq!(go(&mut s, fade), WireCueState::Fading);
    go(&mut s, stop);
    play_until(&mut s, "the Stop cue stopped it", |s| {
        s.store().state(bed).state == WireCueState::Idle
    });
    assert!(!shown_is_cart(&s));
}

#[test]
fn tile_size_scrolling_and_narrow_window() {
    let mut s = workspace_at(eframe::egui::vec2(800.0, 828.0));
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart", |s| shown_is_cart(s));
    let list = s.window().list;
    s.edit(Command::SetCartGrid {
        id: list,
        grid: openlab_core::CartGrid {
            rows: 15,
            columns: 15,
        },
    });
    memo_at(&mut s, 1, 1);
    s.edit(Command::SetCueProperty {
        id: tile_cue(&s, 1, 1).unwrap().id,
        property: openlab_core::CueProperty::Name {
            value: "A very long name for a memo that cannot fit on one line of any tile".into(),
        },
    });
    for (size, height) in [
        (openlab_core::RowSize::Small, 56.0),
        (openlab_core::RowSize::Medium, 110.0),
        (openlab_core::RowSize::Large, 160.0),
    ] {
        s.edit(Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::CartTileSize { value: size },
        });
        let first = tile(&s, 1, 1);
        assert_eq!(first.height(), height);
        assert!(first.width() >= openlab_app::ui::cart::tile_least_width(size));
        // Its neighbours are beside and under it, none over another; past the window's edge
        // the grid scrolls, so the far tiles are not drawn.
        let right = tile(&s, 1, 2);
        let under = tile(&s, 2, 1);
        assert!(right.left() >= first.right() && under.top() >= first.bottom());
        assert!(!s.shows(&strings::empty_tile(15, 15)));
        let title = tile_title(&s, 1, 1);
        let button = s.at(&strings::start_tile(&title));
        assert!(first.contains_rect(button));
    }
}

/// In the least window the inspector gives a cart's row its room, and keeps to that height when
/// the tiles are made small, so more of their second row shows; a cue list gives it back.
#[test]
fn small_tiles_keep_the_room_a_carts_row_took() {
    let mut s = workspace_at(openlab_app::ui::window::MIN_SIZE);
    s.add_waits(&[5.0]);
    let inspector_top = |s: &Screen| s.at("Basics").top();
    let over_a_list = inspector_top(&s);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart", |s| shown_is_cart(s));
    memo_at(&mut s, 1, 1);
    let over_medium = inspector_top(&s);
    assert!(over_medium > over_a_list + 20.0, "{over_medium}");
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::CartTileSize {
            value: openlab_core::RowSize::Small,
        },
    });
    s.frame();
    assert_eq!(inspector_top(&s), over_medium);
    let main = s.store().workspace().cue_lists[0].name.clone();
    let row = s.h.get_by_role_and_label(Role::ListItem, &main).rect();
    s.click_at(row.center(), NONE);
    s.settle();
    s.frame();
    assert!(!shown_is_cart(&s));
    assert_eq!(inspector_top(&s), over_a_list);
}

#[test]
fn playing_and_looping_cues_in_a_cart() {
    let mut s = with_cart();
    drop_sound(&mut s, "bed", 1.0, 1, 1);
    drop_sound(&mut s, "sting", 10.0, 1, 2);
    let bed = tile_cue(&s, 1, 1).unwrap();
    let mut kind = bed.kind.clone();
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut kind
    {
        *last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    s.edit(Command::SetCueProperty {
        id: bed.id,
        property: openlab_core::CueProperty::Kind { value: kind },
    });
    start_tile(&mut s, 1, 1);
    start_tile(&mut s, 1, 2);
    // A one-second loop plays on past its length.
    s.advance(3.0);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    let playing = format!(
        "{}, {}",
        tile_title(&s, 1, 1),
        strings::state(WireCueState::Running)
    );
    assert!(s.shows(&playing));
    // Pause All and Resume All reach the tiles.
    s.key(NONE, Key::OpenBracket);
    s.settle();
    s.advance(0.2);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Paused);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Paused);
    let paused = format!(
        "{}, {}",
        tile_title(&s, 1, 2),
        strings::state(WireCueState::Paused)
    );
    assert!(s.shows(&paused));
    s.key(NONE, Key::CloseBracket);
    s.settle();
    s.advance(0.2);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Running);
    // Panic stops them all.
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Idle);
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Idle);
}

/// A tile takes its second colour once its cue was started, and Stop, which stops the chosen one
/// alone, leaves it that; Reset All stops what plays and gives every tile its first colour back.
#[test]
fn a_tile_shows_its_second_colour_once_started_until_reset_all() {
    let mut s = with_cart();
    drop_sound(&mut s, "bed", 30.0, 1, 1);
    drop_sound(&mut s, "sting", 30.0, 1, 2);
    let bed = tile_cue(&s, 1, 1).unwrap().id;
    for property in [
        CueProperty::Color {
            value: CueColor::Red,
        },
        CueProperty::SecondColor {
            value: CueColor::Green,
        },
    ] {
        s.edit(Command::SetCueProperty { id: bed, property });
    }
    // What the tile is filled with, over its own ground: red or green.
    let filled = |s: &Screen| {
        let at = tile(s, 1, 1);
        let shapes = s.h.output().shapes.iter();
        let fills: Vec<_> = shapes
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r)
                    if at.expand(1.0).contains_rect(r.rect)
                        && r.rect.height() > at.height() * 0.8 =>
                {
                    Some(r.fill)
                }
                _ => None,
            })
            .collect();
        let red = fills.iter().any(|f| f.r() > f.g().saturating_add(20));
        let green = fills.iter().any(|f| f.g() > f.r().saturating_add(20));
        assert!(red != green, "{fills:?}");
        if red { CueColor::Red } else { CueColor::Green }
    };
    assert_eq!(filled(&s), CueColor::Red, "not started yet");
    start_tile(&mut s, 1, 1);
    start_tile(&mut s, 1, 2);
    s.advance(0.5);
    assert_eq!(filled(&s), CueColor::Green);

    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    s.key(NONE, Key::S);
    play_until(&mut s, "Stop stops the chosen tile", |s| {
        tile_state(s, 1, 1) == WireCueState::Idle
    });
    assert_eq!(tile_state(&s, 1, 2), WireCueState::Running);
    assert_eq!(filled(&s), CueColor::Green, "it was started");

    start_tile(&mut s, 1, 1);
    s.advance(0.5);
    s.click(strings::action(openlab_app::ui::actions::Action::ResetAll));
    play_until(&mut s, "Reset All stops both", |s| {
        [1, 2].map(|column| tile_state(s, 1, column)) == [WireCueState::Idle; 2]
    });
    s.settle();
    assert_eq!(filled(&s), CueColor::Red);
}

#[test]
fn osc_and_show_file_round_trip() {
    let mut s = with_cart();
    drop_sound(&mut s, "bell", 2.0, 2, 3);
    let list = s.window().list;
    s.edit(Command::SetCartGrid {
        id: list,
        grid: openlab_core::CartGrid {
            rows: 3,
            columns: 5,
        },
    });
    let file = s.dir.path().join("cart.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    std::fs::remove_file(s.dir.path().join("bell.wav")).unwrap();
    s.hand_over(vec![file]);
    s.until("open again", |s| !s.h.state().windows().is_empty());
    if !s.shows(&strings::lists_tab(1, 1)) {
        s.click(strings::action(
            openlab_app::ui::actions::Action::ToggleSidebar,
        ));
    }
    // It opens on its cue list; the cart comes back with its size and its tile.
    assert!(!shown_is_cart(&s));
    let cart = s.store().workspace().cue_lists[1].clone();
    assert_eq!(
        cart.cart,
        Some(openlab_core::CartGrid {
            rows: 3,
            columns: 5
        })
    );
    assert_eq!(cart.cues[0].cart_position, Some(at_tile(2, 3)));
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &cart.name)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    // The tile's file is gone: it is marked as a list's row would be.
    s.until("marked broken", |s| {
        tile_state(s, 2, 3) == WireCueState::Broken
    });
    let title = tile_title(&s, 2, 3);
    assert!(s.shows(&format!(
        "{title}, {}",
        strings::state(WireCueState::Broken)
    )));
}

/// A show whose first list is a cart opens on its cue list, so GO and Space fire the list.
#[test]
fn with_a_cart_first_the_workspace_opens_on_the_cue_list_and_go_fires_it() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.edit(Command::AddCart {
        index: 0,
        id: openlab_core::CueListId(uuid::Uuid::from_u128(0xca)),
        name: "Cue Cart".into(),
        grid: openlab_core::CartGrid::default(),
    });
    let file = s.dir.path().join("first.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    s.hand_over(vec![file]);
    s.until("open again", |s| !s.h.state().windows().is_empty());
    assert!(s.store().workspace().cue_lists[0].is_cart());
    assert!(!shown_is_cart(&s));
    assert_eq!(s.standby(), Some("1 \u{b7} cue 1".to_owned()));
    s.key(NONE, Key::Space);
    s.settle();
    s.advance(0.5);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
}

/// How many notices the workspace has had.
fn notices(s: &Screen) -> u64 {
    let app = s.h.state();
    app.client.doc(app.windows()[0].key).unwrap().notice_count
}

/// A cell key (N, Q, T, E, D, W) in a cart opens no field: the tiles would hide it, and it would
/// take every key after it. Space then still fires the tile, and its name is as it was.
#[test]
fn a_cell_key_in_a_cart_opens_no_field_and_the_keys_still_fire() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    let name = tile_cue(&s, 1, 1).unwrap().name;
    for key in [Key::N, Key::Q, Key::T, Key::E, Key::D, Key::W] {
        s.key(NONE, key);
        s.settle();
        assert!(s.window().editing.is_none(), "{key:?} opened a field");
    }
    s.key(NONE, Key::Space);
    s.settle();
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    assert_eq!(tile_cue(&s, 1, 1).unwrap().name, name);
}

/// C with a tile chosen changes nothing and says nothing: a cart cue never continues.
#[test]
fn the_continue_key_in_a_cart_does_nothing() {
    let mut s = with_cart();
    memo_at(&mut s, 1, 1);
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    let before = notices(&s);
    s.key(NONE, Key::C);
    s.settle();
    assert_eq!(notices(&s), before, "nothing is refused");
    assert_eq!(
        tile_cue(&s, 1, 1).unwrap().continue_mode,
        ContinueMode::DoNotContinue
    );
}

/// An empty tile's Paste is greyed until this app has copied cues, as the Mac's is with nothing
/// on its clipboard.
#[test]
fn an_empty_tiles_paste_waits_for_copied_cues() {
    let mut s = with_cart();
    memo_at(&mut s, 1, 1);
    let paste = strings::action(openlab_app::ui::actions::Action::Paste);
    let greyed = |s: &Screen| s.h.get_by_label(paste).accesskit_node().is_disabled();
    s.right_click_at(tile(&s, 1, 2).center());
    assert!(greyed(&s), "nothing copied yet");
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.copy();
    s.right_click_at(tile(&s, 1, 3).center());
    assert!(!greyed(&s), "a cue copied");
}

/// The cue toolbar's Group button is off while a cart is shown (a cart holds no Group cue), and
/// on again over a cue list.
#[test]
fn the_group_button_is_off_over_a_cart() {
    let mut s = with_cart();
    let group = strings::kind("group");
    let off = |s: &Screen| s.h.get_by_label(group).accesskit_node().is_disabled();
    assert!(off(&s));
    assert!(
        !s.h.get_by_label(strings::kind("audio"))
            .accesskit_node()
            .is_disabled()
    );
    let before = notices(&s);
    s.click(group);
    s.settle();
    assert!(s.store().list(s.window().list).unwrap().cues.is_empty());
    assert_eq!(notices(&s), before, "nothing is refused");
    let main = s.store().workspace().cue_lists[0].name.clone();
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, &main)
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    assert!(!off(&s));
}

/// A press on an empty tile leaves the cart's settings: the inspector shows no cue, as a press on
/// a cue list's empty rows does.
#[test]
fn a_press_on_an_empty_tile_shows_no_cue_in_the_inspector() {
    let mut s = with_cart();
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, "Cue Cart")
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    assert!(s.shows(strings::GRID_TAB));
    s.click_at(tile(&s, 2, 2).center(), NONE);
    s.settle();
    assert!(!s.shows(strings::GRID_TAB));
    assert!(s.shows(strings::INSPECT_NONE));
}

/// At the least window, with the inspector shown, the cart keeps one whole row of tiles above it.
#[test]
fn at_the_least_window_a_cart_shows_a_whole_row_of_tiles() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart", |s| shown_is_cart(s));
    s.click_at(
        s.h.get_by_role_and_label(Role::ListItem, "Cue Cart")
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    resize(&mut s, MIN_SIZE);
    let first = tile(&s, 1, 1);
    assert_eq!(first.height(), 110.0);
    let inspector = s.at(strings::GRID_TAB).top();
    assert!(
        first.bottom() <= inspector,
        "the tile ends at {} under the inspector at {inspector}",
        first.bottom()
    );
    // Large tiles do not fit there: they shrink rather than have their row cut.
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::CartTileSize {
            value: openlab_core::RowSize::Large,
        },
    });
    s.settle();
    let first = tile(&s, 1, 1);
    let inspector = s.at(strings::GRID_TAB).top();
    assert!(first.height() < 160.0 && first.bottom() <= inspector);
}

/// At the least window a grid that scrolls sideways has its bar's room under the first row, as
/// on the Mac, so the next row is seen to go on above it; and the inspector keeps what its
/// Basics tab needs, down to the foot of Continue and of the notes.
#[test]
fn at_the_least_window_a_wide_cart_shows_its_next_row_and_basics_whole() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = workspace_at(MIN_SIZE);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart", |s| shown_is_cart(s));
    let id = s.window().list;
    s.edit(Command::SetCartGrid {
        id,
        grid: openlab_core::CartGrid {
            rows: 15,
            columns: 15,
        },
    });
    for size in [openlab_core::RowSize::Small, openlab_core::RowSize::Medium] {
        s.edit(Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::CartTileSize { value: size },
        });
        s.settle();
        resize(&mut s, MIN_SIZE);
        let inspector = s.at(strings::GRID_TAB).top() - 4.0;
        if size == openlab_core::RowSize::Small {
            let next = tile(&s, 2, 1).top();
            assert!(
                inspector - next >= 15.0,
                "the second row starts at {next}, the inspector at {inspector}"
            );
        }
        // The footer is 36 points high, the inspector's message line above it 22.
        let foot = MIN_SIZE.y - 36.0 - 22.0;
        let mode = strings::continue_mode(openlab_core::ContinueMode::DoNotContinue);
        let drawn = s.at(mode).bottom();
        assert!(
            drawn <= foot,
            "{size:?}: Continue ends at {drawn} of {foot}"
        );
    }
}

// Audio effects (AUD-16).

use openlab_core::{Effect, EffectKind, ParamValue};

/// A workspace with a long sound for each name, the first selected and its Audio FX tab shown.
fn with_effects(names: &[&str], seconds: f64) -> Screen {
    let mut s = Screen::workspace();
    let files = sounds(&s, names, seconds);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == names.len());
    choose(&mut s, 0);
    audio_fx(&mut s);
    s
}

fn choose(s: &mut Screen, row: usize) {
    let title = s.row_names()[row].clone();
    let at = s.row(&title).center();
    s.click_at(at, NONE);
    s.settle();
}

fn audio_fx(s: &mut Screen) {
    let tab = s.h.get_by_role_and_label(Role::Tab, "Audio FX").rect();
    s.click_at(tab.center(), NONE);
    s.settle();
}

fn cue_at(s: &Screen, row: usize) -> openlab_core::CueId {
    s.window().rows.all()[row].cue
}

fn effects_of(s: &Screen, row: usize) -> Vec<Effect> {
    let cue = s.store().cue(cue_at(s, row)).unwrap();
    cue.kind.effects().map(|e| e.to_vec()).unwrap_or_default()
}

fn kinds_of(s: &Screen, row: usize) -> Vec<Option<EffectKind>> {
    effects_of(s, row).iter().map(Effect::kind).collect()
}

fn add_effect(s: &mut Screen, kind: &str) {
    s.click("Add an Effect");
    s.settle();
    s.click(kind);
    s.settle();
}

/// Closes the open effect window titled for `kind` by its close button.
fn close_effect(s: &mut Screen, kind: &str) {
    let title = s
        .drawn()
        .into_iter()
        .find(|(words, _)| words.ends_with(&format!("\u{2013} {kind}")))
        .unwrap_or_else(|| panic!("no window for {kind}"))
        .1;
    let button = s.h.get_by_label("Close window").rect();
    assert!((button.center().y - title.center().y).abs() < 12.0);
    s.click_at(button.center(), NONE);
    s.settle();
}

fn window_open(s: &Screen, kind: &str) -> bool {
    let end = format!("\u{2013} {kind}");
    s.drawn().iter().any(|(words, _)| words.ends_with(&end))
}

fn number_of(s: &Screen, row: usize, effect: usize, key: &str) -> f64 {
    match effects_of(s, row)[effect].param(key) {
        Some(ParamValue::Number(v)) => v,
        other => panic!("{key}: {other:?}"),
    }
}

/// Types `text` into the box named `name` and ends with `key`.
fn type_value(s: &mut Screen, name: &str, text: &str, key: Key) {
    let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
    s.click_at(at.center(), NONE);
    s.type_text(text);
    s.key(NONE, key);
    s.settle();
}

fn box_shows(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::TextInput, name);
    node.accesskit_node().value().unwrap_or_default()
}

fn run_of(s: &Screen, row: usize) -> WireCueState {
    s.store().state(cue_at(s, row)).state
}

#[test]
fn flow_1_adding_an_effect_shows_a_ticked_row_and_its_window_and_undo_takes_both_back() {
    let mut s = with_effects(&["a", "b"], 30.0);
    assert!(s.shows("This cue has no effects."));
    add_effect(&mut s, "Equaliser");
    assert_eq!(kinds_of(&s, 0), [Some(EffectKind::Eq)]);
    let tick = s.h.get_by_role_and_label(Role::CheckBox, "Equaliser on");
    assert_eq!(
        tick.accesskit_node().toggled(),
        Some(eframe::egui::accesskit::Toggled::True)
    );
    assert!(s.shows("Open Equaliser"));
    assert!(window_open(&s, "Equaliser"));

    // The window has no caret of its own: GO is not swallowed by a box.
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    assert_eq!(effects_of(&s, 0).len(), 1);

    s.key(CTRL, Key::Z);
    s.until("undone", |s| effects_of(s, 0).is_empty());
    s.settle();
    assert!(!window_open(&s, "Equaliser"));
    assert!(s.shows("This cue has no effects."));
}

#[test]
fn the_audio_effects_menu_offers_no_effect_of_pictures() {
    let mut s = with_effects(&["a"], 5.0);
    s.click("Add an Effect");
    s.settle();
    for spec in s.store().effects.as_ref().unwrap().kinds.clone() {
        let name = openlab_app::strings::effects::kind(spec.kind);
        let sound = spec.medium == openlab_core::Medium::Sound;
        assert_eq!(s.shows(name), sound, "{name}");
    }
}

#[test]
fn flow_1_at_the_least_window_a_long_name_is_cut_and_the_rows_buttons_stay() {
    let mut s = workspace_at(openlab_app::ui::window::MIN_SIZE);
    let files = sounds(&s, &["a"], 5.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    choose(&mut s, 0);
    audio_fx(&mut s);
    add_effect(&mut s, "Compressor and Limiter");
    close_effect(&mut s, "Compressor and Limiter");
    let right = s.h.ctx.content_rect().right();
    let open = s.h.get_by_label("Open Compressor and Limiter").rect();
    let remove = s.h.get_by_label("Take Compressor and Limiter off").rect();
    assert!(open.right() < remove.left(), "{open:?} {remove:?}");
    assert!(remove.right() <= right, "{remove:?} in {right}");
}

#[test]
fn flow_2_a_value_changed_while_the_cue_plays_is_heard_without_stopping_it() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Equaliser");
    s.key(NONE, Key::Space);
    s.advance(1.0);
    type_value(&mut s, "Band 1 gain", "-12", Key::Enter);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -12.0);
    assert_eq!(box_shows(&s, "Band 1 gain"), "-12.0");
    let was = s.store().progress[&cue_at(&s, 0)].elapsed;
    s.advance(1.0);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    assert!(s.store().progress[&cue_at(&s, 0)].elapsed > was + 0.5);

    // Esc leaves the stored value on show, and ends the typing: Space is GO again.
    let at =
        s.h.get_by_role_and_label(Role::TextInput, "Band 1 gain")
            .rect();
    s.click_at(at.center(), NONE);
    s.type_text("7");
    s.key(NONE, Key::Escape);
    s.settle();
    assert_eq!(box_shows(&s, "Band 1 gain"), "-12.0");
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -12.0);

    // A word is said and not taken; a value past the most is held at it.
    type_value(&mut s, "Band 1 gain", "loud", Key::Enter);
    assert!(s.shows("Band 1 gain: that is not a number."));
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -12.0);
    type_value(&mut s, "Band 1 gain", "99", Key::Enter);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), 24.0);

    // A drag of a handle is one undo step.
    let graph =
        s.h.get_by_label("What the equaliser does to each frequency")
            .rect();
    let x = graph.left()
        + graph.width() * openlab_app::effects::place(number_of(&s, 0, 0, "band_2.freq")) as f32;
    let from = pos2(x, graph.center().y);
    s.drag(from, pos2(x + 40.0, graph.center().y + 30.0));
    s.settle();
    assert!(number_of(&s, 0, 0, "band_2.gain") < -1.0);
    assert!(number_of(&s, 0, 0, "band_2.freq") > 800.0);
    assert_eq!(
        effects_of(&s, 0)[0].param("band_2.on"),
        Some(ParamValue::Switch(true))
    );
    s.key(CTRL, Key::Z);
    s.until("the drag is undone", |s| {
        number_of(s, 0, 0, "band_2.gain") == 0.0
    });
    assert_eq!(number_of(&s, 0, 0, "band_2.freq"), 800.0);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), 24.0);
}

#[test]
fn flow_2_the_compressors_ceiling_is_off_with_its_limiter_and_a_release_of_1_500_is_not_1_5() {
    let mut s = with_effects(&["a"], 5.0);
    add_effect(&mut s, "Compressor and Limiter");
    type_value(&mut s, "Release", "1,500", Key::Enter);
    assert_eq!(number_of(&s, 0, 0, "release"), 1500.0);
    let limited = effects_of(&s, 0)[0].param("limiter_on") == Some(ParamValue::Switch(true));
    let off = |s: &Screen| {
        let ceiling =
            s.h.get_by_role_and_label(Role::TextInput, "Limiter ceiling");
        ceiling.accesskit_node().is_disabled()
    };
    assert_eq!(off(&s), !limited);
    s.click("Limiter");
    s.settle();
    assert_eq!(off(&s), limited);
}

#[test]
fn flow_3_an_effect_unticked_and_one_dragged_above_it_keep_their_order_in_the_saved_show() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Delay");
    close_effect(&mut s, "Delay");
    add_effect(&mut s, "Reverb");
    close_effect(&mut s, "Reverb");
    s.click("GO");
    s.advance(1.0);
    choose(&mut s, 0);
    let tick = s.h.get_by_role_and_label(Role::CheckBox, "Delay on").rect();
    s.click_at(tick.center(), NONE);
    s.settle();
    assert!(!effects_of(&s, 0)[0].on);
    let reverb = s.h.get_by_label("Open Reverb").rect();
    let delay = s.h.get_by_label("Open Delay").rect();
    // By the row's name, which is no button.
    let from = pos2(reverb.right() + 60.0, reverb.center().y);
    s.drag(from, pos2(from.x, delay.top() - 6.0));
    s.settle();
    assert_eq!(
        kinds_of(&s, 0),
        [Some(EffectKind::Reverb), Some(EffectKind::Delay)]
    );
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);

    let file = s.dir.path().join("order.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("saved", |s| {
        s.store().document.path.is_some() && !s.store().document.dirty
    });
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.until("quiet", |s| !s.store().is_playing());
    s.key(CTRL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    s.hand_over(vec![file]);
    s.until("open again", |s| {
        !s.h.state().windows().is_empty() && !s.row_names().is_empty()
    });
    let saved = effects_of(&s, 0);
    assert_eq!(
        kinds_of(&s, 0),
        [Some(EffectKind::Reverb), Some(EffectKind::Delay)]
    );
    assert_eq!([saved[0].on, saved[1].on], [true, false]);
}

/// A sound with a reverb and a Stop cue aimed at it next in the list: GO plays it, the next GO
/// stops it.
fn with_stop(seconds: f64) -> Screen {
    let mut s = with_effects(&["a"], seconds);
    add_effect(&mut s, "Reverb");
    close_effect(&mut s, "Reverb");
    s.click(strings::kind("stop"));
    s.settle();
    choose(&mut s, 0);
    s
}

/// Plays the first cue for `seconds`, then stops it by its Stop cue.
fn play_and_stop(s: &mut Screen, seconds: f64) {
    s.right_click_at(s.row(&s.row_names()[0].clone()).center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(seconds);
    s.key(NONE, Key::Space);
    s.advance(0.5);
}

/// Advances until the first cue's tail has stopped, a second at a time.
fn ring_out(s: &mut Screen) {
    for _ in 0..40 {
        if !s.store().any_tail() {
            break;
        }
        s.advance(1.0);
    }
    assert!(!s.store().any_tail(), "the tail never ended");
}

#[test]
fn flow_4_a_stopped_cue_with_a_reverb_shows_the_tail_mark_until_it_has_rung_out() {
    let mut s = with_stop(60.0);
    play_and_stop(&mut s, 2.0);
    assert_eq!(run_of(&s, 0), WireCueState::Idle);
    let rung = "1 \u{b7} a.wav, Ringing on";
    assert!(s.shows(rung));
    // The Duration cell stands where the cue was stopped.
    let stood = s.cell_words("1 \u{b7} a.wav", Field::Duration);
    assert!(stood.starts_with("00:0") && stood != "00:00.00", "{stood}");
    s.advance(0.5);
    assert_eq!(s.cell_words("1 \u{b7} a.wav", Field::Duration), stood);

    // GO during the tail starts the cue afresh.
    choose(&mut s, 0);
    s.right_click_at(s.row("1 \u{b7} a.wav").center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    assert!(s.shows("1 \u{b7} a.wav, playing"));

    s.key(NONE, Key::Escape);
    s.advance(5.0);
    ring_out(&mut s);
    assert!(!s.shows(rung));
}

#[test]
fn flow_5_the_next_cue_starts_at_the_files_end_while_the_echoes_go_on() {
    let mut s = with_effects(&["a", "b"], 2.0);
    add_effect(&mut s, "Delay");
    close_effect(&mut s, "Delay");
    let key = s.window().key;
    let first = cue_at(&s, 0);
    s.h.state_mut().client.edit(
        key,
        openlab_app::cues::set(
            first,
            openlab_core::CueProperty::ContinueMode {
                value: ContinueMode::AutoFollow,
            },
        ),
        None,
    );
    s.settle();
    s.click("GO");
    s.advance(2.3);
    assert_eq!(run_of(&s, 1), WireCueState::Running);
    assert!(s.shows("1 \u{b7} a.wav, Ringing on"));
}

#[test]
fn flow_6_hard_stop_and_panic_leave_nothing_ringing() {
    let mut s = with_stop(60.0);
    // A panic of a playing cue: nothing rings after its fade.
    s.click("GO");
    s.advance(2.0);
    s.key(NONE, Key::Escape);
    s.advance(6.0);
    assert!(!s.store().any_tail());

    // Only a tail left: the row's Panic is on and silences it.
    play_and_stop(&mut s, 2.0);
    let rung = "1 \u{b7} a.wav, Ringing on";
    assert!(s.shows(rung));
    choose(&mut s, 0);
    s.right_click_at(s.row("1 \u{b7} a.wav").center());
    assert!(
        !s.menu_item(strings::ROW_PANIC)
            .accesskit_node()
            .is_disabled()
    );
    s.click(strings::ROW_PANIC);
    s.advance(6.0);
    assert!(!s.store().any_tail());

    // A second Esc is a hard stop: silent at once.
    play_and_stop(&mut s, 2.0);
    assert!(s.shows(rung));
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.advance(0.2);
    assert!(!s.store().any_tail(), "a hard stop is silent at once");
}

#[test]
fn flow_7_a_paused_cue_stands_still_and_plays_on_from_there() {
    let mut s = with_effects(&["a"], 30.0);
    add_effect(&mut s, "Delay");
    close_effect(&mut s, "Delay");
    s.click("GO");
    s.advance(2.0);
    choose(&mut s, 0);
    s.key(NONE, Key::P);
    s.advance(0.5);
    assert!(s.shows("1 \u{b7} a.wav, paused"));
    let stood = s.cell_words("1 \u{b7} a.wav, paused", Field::Duration);
    s.advance(3.0);
    assert_eq!(
        s.cell_words("1 \u{b7} a.wav, paused", Field::Duration),
        stood
    );
    s.key(NONE, Key::P);
    s.advance(1.0);
    assert!(s.shows("1 \u{b7} a.wav, playing"));
    assert!(s.store().progress[&cue_at(&s, 0)].elapsed > 2.5);
}

#[test]
fn flow_8_a_fade_moves_the_ticked_effects_of_its_target_and_is_broken_by_one_taken_off() {
    let mut s = with_effects(&["a"], 60.0);
    s.click("Fade");
    s.settle();
    audio_fx(&mut s);
    assert!(s.shows("There are no audio effects to fade."));
    choose(&mut s, 0);
    add_effect(&mut s, "Equaliser");
    type_value(&mut s, "Band 1 gain", "-6", Key::Enter);
    close_effect(&mut s, "Equaliser");

    choose(&mut s, 1);
    audio_fx(&mut s);
    let tick =
        s.h.get_by_role_and_label(Role::CheckBox, "Equaliser on")
            .rect();
    s.click_at(tick.center(), NONE);
    s.settle();
    s.click("Take Settings from Target");
    s.settle();
    assert_eq!(number_of(&s, 1, 0, "band_1.gain"), -6.0);
    assert!(effects_of(&s, 1)[0].on);
    s.click("Open Equaliser");
    s.settle();
    assert!(s.shows("Fade to these settings"));
    type_value(&mut s, "Band 1 gain", "-18", Key::Enter);
    assert_eq!(number_of(&s, 1, 0, "band_1.gain"), -18.0);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -6.0);
    close_effect(&mut s, "Equaliser");

    s.right_click_at(s.row(&s.row_names()[0]).center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(1.0);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert_eq!(run_of(&s, 1), WireCueState::Running);
    s.advance(10.0);

    choose(&mut s, 0);
    audio_fx(&mut s);
    s.click("Take Equaliser off");
    s.settle();
    let fade = cue_at(&s, 1);
    s.until("the fade is broken", |s| {
        !s.store().problems(fade).is_empty()
    });
    let why = strings::problem(&s.store().problems(fade)[0], "fade", &|_| String::new());
    assert!(why.contains("its target no longer has"), "{why}");
    choose(&mut s, 1);
    audio_fx(&mut s);
    assert!(
        s.drawn()
            .iter()
            .any(|(words, _)| words.contains("no longer on the target"))
    );
    s.click("Take Equaliser off");
    s.settle();
    // Its entry gone, the Fade has nothing left to fade and says so instead.
    let missing = |s: &Screen| {
        let words = strings::problem(&s.store().problems(fade)[0], "fade", &|_| String::new());
        words.contains("its target no longer has")
    };
    s.until("mended", |s| !missing(s));
    assert!(s.shows("There are no audio effects to fade."));
}

#[test]
fn flow_9_a_mic_cue_has_the_same_tab_and_window() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, "Mic");
    s.settle();
    audio_fx(&mut s);
    add_effect(&mut s, "Compressor and Limiter");
    assert_eq!(kinds_of(&s, 0), [Some(EffectKind::Compressor)]);
    assert!(window_open(&s, "Compressor and Limiter"));
    type_value(&mut s, "Threshold", "-30", Key::Enter);
    assert_eq!(number_of(&s, 0, 0, "threshold"), -30.0);
}

#[test]
fn flow_10_several_cues_have_no_tab_and_show_mode_only_reads() {
    let mut s = with_effects(&["a", "b"], 30.0);
    add_effect(&mut s, "Reverb");
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.settle();
    assert!(s.h.state().client.docs()[0].show_mode());
    // The open window is read only: a tick, a box and a slider send nothing.
    let before = effects_of(&s, 0);
    let slider = s.h.get_by_label("Decay, slider").rect();
    s.drag(slider.center(), slider.right_center());
    let at = s.h.get_by_role_and_label(Role::TextInput, "Decay").rect();
    s.drag(at.center(), pos2(at.center().x, at.center().y - 40.0));
    s.click("On");
    s.settle();
    assert_eq!(effects_of(&s, 0), before);
    // GO works in Show Mode with the window open.
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    close_effect(&mut s, "Reverb");

    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.settle();
    choose(&mut s, 0);
    let second = s.row_names()[1].clone();
    let at = s.row(&second).center();
    s.click_at(at, CTRL);
    s.settle();
    assert_eq!(s.selected().len(), 2);
    assert!(s.h.query_by_role_and_label(Role::Tab, "Audio FX").is_none());
}

#[test]
fn flow_10_a_drag_is_let_go_when_show_mode_comes_on() {
    let mut s = with_effects(&["a"], 5.0);
    add_effect(&mut s, "Reverb");
    let slider = s.h.get_by_label("Mix, slider").rect();
    let from = slider.center();
    s.h.event(Event::PointerMoved(from));
    s.frame();
    s.h.event(Event::PointerButton {
        pos: from,
        button: eframe::egui::PointerButton::Primary,
        pressed: true,
        modifiers: NONE,
    });
    s.frame();
    s.h.event(Event::PointerMoved(pos2(from.x + 40.0, from.y)));
    s.frame();
    s.settle();
    let held = number_of(&s, 0, 0, "mix");
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.settle();
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.settle();
    s.h.event(Event::PointerMoved(pos2(from.x - 60.0, from.y)));
    s.frame();
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "mix"), held);
}

#[test]
fn flow_11_a_show_saved_on_the_mac_opens_with_the_same_effects_order_and_values() {
    let mut s = Screen::new();
    let file = s.dir.path().join("Effects.openlab");
    let saved = include_str!("../../../../mac/TestShows/Effects/Effects.openlab");
    std::fs::write(&file, saved).unwrap();
    std::fs::create_dir(s.dir.path().join("media")).unwrap();
    wav(&s.dir.path().join("media/a.wav"), 30.0);
    wav(&s.dir.path().join("media/short.wav"), 2.0);
    s.hand_over(vec![file]);
    s.until("it is open", |s| {
        !s.h.state().windows().is_empty() && !s.row_names().is_empty()
    });
    let row = s
        .row_names()
        .iter()
        .position(|n| n.contains("Voice from the well"))
        .unwrap();
    choose(&mut s, row);
    audio_fx(&mut s);
    let title = "Chamber of the old library, second floor";
    let rows: Vec<String> = [
        "Equaliser",
        "Compressor and Limiter",
        "Delay",
        "Reverb",
        title,
    ]
    .map(|n| format!("Open {n}"))
    .into();
    let tops: Vec<f32> = rows
        .iter()
        .map(|n| s.h.get_by_label(n).rect().top())
        .collect();
    assert!(tops.windows(2).all(|w| w[0] < w[1]), "{tops:?}");
    assert!(s.h.get_by_label(&rows[4]).accesskit_node().is_disabled());
    assert!(s.drawn().iter().any(|(w, _)| w == "not in this openLab"));
    assert_eq!(number_of(&s, row, 0, "band_1.gain"), -7.5);
    s.click("Open Equaliser");
    s.settle();
    assert_eq!(box_shows(&s, "Band 1 gain"), "-7.5");
    assert_eq!(box_shows(&s, "Band 3 frequency"), "2800");
    assert_eq!(box_shows(&s, "Low cut frequency"), "70.0");
    close_effect(&mut s, "Equaliser");

    // Warnings names the effect openLab lacks; the cue plays without it.
    let warning = format!("effect \u{201c}{title}\u{201d} is not one this openLab has");
    assert!(warnings_say_part(&mut s, &warning));
    let id = cue_at(&s, row);
    s.key(NONE, Key::Space);
    s.advance(1.0);
    assert_eq!(run_of(&s, row), WireCueState::Running);
    let meters = &s.store().meters.cues;
    let own = meters.iter().find(|m| m.cue == id).expect("its meter");
    assert!(own.peaks[0] > 0.01, "{:?}", own.peaks);

    // An edit beside it, a save, and the show opened again: every cue's effects are as the Mac saved
    // them, but the one switched on.
    choose(&mut s, row);
    click_tick(&mut s, "Delay on");
    let mut wanted = effects_saved(saved, "effects");
    let delay = &mut wanted.get_mut(&id.to_string()).unwrap()[2];
    assert_eq!(
        (&delay["kind"], &delay["on"]),
        (&"delay".into(), &false.into())
    );
    delay["on"] = true.into();
    saved_and_opened(&mut s, "Effects");
    let now = std::fs::read_to_string(s.dir.path().join("Effects.openlab")).unwrap();
    assert_eq!(effects_saved(&now, "effects"), wanted);
    choose(&mut s, row);
    audio_fx(&mut s);
    assert!(is_ticked(&s, "Delay on"));
    assert!(s.h.get_by_label(&rows[4]).accesskit_node().is_disabled());
    assert!(warnings_say_part(&mut s, &warning));
}

/// The list of effects each cue of a show file has under `field`, by the cue's id.
fn effects_saved(file: &str, field: &str) -> std::collections::BTreeMap<String, serde_json::Value> {
    let show: serde_json::Value = serde_json::from_str(file).unwrap();
    let show = show.get("workspace").unwrap_or(&show);
    let mut found = std::collections::BTreeMap::new();
    for list in show["cue_lists"].as_array().unwrap() {
        for cue in list["cues"].as_array().unwrap() {
            if let Some(effects) = cue["kind"].get(field) {
                found.insert(cue["id"].as_str().unwrap().to_owned(), effects.clone());
            }
        }
    }
    assert!(!found.is_empty());
    found
}

/// Whether some words on the Warnings page hold `part`; the page is then put away.
fn warnings_say_part(s: &mut Screen, part: &str) -> bool {
    s.key(CTRL, Key::B);
    s.until("the status window", |s| s.window().warnings_open);
    let said = shows_words(s, part);
    let key = key_of(s);
    s.h.state_mut().window_mut(key).unwrap().warnings_open = false;
    s.settle();
    said
}

/// Saves the show, closes it (it may be playing) and opens it again from the launcher.
fn saved_and_opened(s: &mut Screen, name: &str) {
    s.key(CTRL, Key::S);
    s.until("saved", |s| !s.store().document.dirty);
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.advance(0.5);
    s.until("nothing plays", |s| !s.store().is_playing());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.open_recent(name);
    s.until("it is open again", |s| {
        !s.h.state().windows().is_empty() && !s.row_names().is_empty()
    });
    s.settle();
}

#[test]
fn flow_12_a_tail_ends_when_its_device_is_lost_and_nothing_sounds_on_its_return() {
    let mut s = with_stop(60.0);
    play_and_stop(&mut s, 2.0);
    assert!(s.shows("1 \u{b7} a.wav, Ringing on"));
    s.request(openlab_core::protocol::Request::LoseDevice { device: None })
        .unwrap();
    s.advance(0.5);
    assert!(!s.store().any_tail());
    assert!(!s.shows("1 \u{b7} a.wav, Ringing on"));
    s.request(openlab_core::protocol::Request::RestoreDevice { device: None })
        .unwrap();
    s.advance(1.0);
    assert!(!s.store().any_tail());
    assert!(!s.store().is_playing());
}

// Effects on the outputs of a patch (flows 13 and 14), in the patch editor.

use openlab_app::strings::{effects as fx, settings as patch_words};
use openlab_app::ui::actions::Action;
use openlab_core::PatchPlace;

const CUE_OUT_1: PatchPlace = PatchPlace::Output { output: 0 };
const CUE_OUT_2: PatchPlace = PatchPlace::Output { output: 1 };

/// The first patch's editor open on `tab`, from the settings' Audio page, over a workspace with a
/// long sound for each name.
fn outputs_of_patch(names: &[&str], tab: &str) -> Screen {
    let mut s = Screen::workspace();
    if !names.is_empty() {
        let files = sounds(&s, names, 60.0);
        s.drop_files(&files);
        s.until("the lengths", |s| s.store().durations.len() == names.len());
        choose(&mut s, 0);
    }
    open_patch_editor(&mut s, tab);
    s
}

fn open_patch_editor(s: &mut Screen, tab: &str) {
    s.key(CTRL, Key::Comma);
    s.settle();
    let page = Role::ListItem;
    let at = s.h.get_by_role_and_label(page, patch_words::GROUP_AUDIO);
    let at = at.rect().center();
    s.click_at(at, NONE);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    let patch = s.store().workspace().patches[0].name.clone();
    s.click(&patch_words::patch_edit_for(&patch));
    s.settle();
    s.click(tab);
    s.settle();
}

fn chain_of(s: &Screen, at: PatchPlace) -> openlab_core::OutputChain {
    openlab_app::effects::chain(&s.store().workspace().patches[0], at).unwrap()
}

fn kinds_on(s: &Screen, at: PatchPlace) -> Vec<Option<EffectKind>> {
    chain_of(s, at).effects.iter().map(Effect::kind).collect()
}

fn add_to_output(s: &mut Screen, at: PatchPlace, kind: EffectKind) {
    pick(s, &fx::add_to(&fx::place(at)), fx::kind(kind));
}

fn named_on(kind: EffectKind, at: PatchPlace) -> String {
    fx::of_output(fx::kind(kind), &fx::place(at))
}

/// Where the patch editor's window is.
fn editor_frame(s: &Screen) -> eframe::egui::Rect {
    use openlab_app::ui::tool_window::{Tool, Which};
    let patch = s.window().settings.patch.unwrap();
    let which = Which::part(Tool::PatchEditor, patch.0.as_u128());
    let id = eframe::egui::Id::unique(("tool window", s.window().key.0, which));
    s.h.ctx.memory(|m| m.area_rect(id)).unwrap()
}

/// Closes the effect windows open, as their close buttons do.
fn close_effects(s: &mut Screen) {
    for which in s.window().effect_windows.windows() {
        let id = eframe::egui::Id::unique(("tool window", s.window().key.0, which));
        let frame = s.h.ctx.memory(|m| m.area_rect(id)).unwrap();
        let away = |r: &eframe::egui::Rect| r.center().distance_sq(frame.right_top());
        let all = s.h.query_all_by_label("Close window").map(|n| n.rect());
        let close = all.min_by(|a, b| away(a).total_cmp(&away(b))).unwrap();
        s.click_at(close.center(), NONE);
        s.settle();
    }
}

/// What reaches device output 1 through the patch now.
fn heard(s: &mut Screen) -> f32 {
    s.advance(0.5);
    s.advance(0.2);
    let meters = &s.store().meters.outputs;
    meters.first().map_or(0.0, |m| m.peaks[0])
}

#[test]
fn flow_13_an_effect_on_a_cue_output_is_shared_rings_on_and_is_silent_when_muted() {
    let mut s = outputs_of_patch(&["a", "b"], patch_words::TAB_CUE_OUTPUTS);
    let patch = s.store().workspace().patches[0].name.clone();
    assert!(s.shows(fx::NONE_ON_OUTPUT));
    add_to_output(&mut s, CUE_OUT_1, EffectKind::Reverb);
    assert_eq!(kinds_on(&s, CUE_OUT_1), [Some(EffectKind::Reverb)]);
    // A ticked tile, and its window, named after the patch and the output.
    let reverb = named_on(EffectKind::Reverb, CUE_OUT_1);
    let ticked = fx::row_on(&reverb);
    let tick = s.h.get_by_role_and_label(Role::CheckBox, &ticked);
    assert_eq!(
        tick.accesskit_node().toggled(),
        Some(eframe::egui::accesskit::Toggled::True)
    );
    let title = fx::window_title(&fx::output_title(&patch, "Cue output 1"), "Reverb");
    assert!(
        s.drawn().iter().any(|(words, _)| *words == title),
        "{title}"
    );

    // Both cues go through it, GO pressed with the effect's window in front; a value typed while
    // they play is taken and stops neither.
    for row in [0, 1] {
        s.key(NONE, Key::Space);
        s.advance(1.0);
        assert_eq!(run_of(&s, row), WireCueState::Running);
    }
    type_value(&mut s, "Decay", "8", Key::Enter);
    type_value(&mut s, "Mix", "60", Key::Enter);
    assert_eq!(
        chain_of(&s, CUE_OUT_1).effects[0].param("decay"),
        Some(ParamValue::Number(8.0))
    );
    assert!(
        [0, 1]
            .iter()
            .all(|r| run_of(&s, *r) == WireCueState::Running)
    );
    assert!(heard(&mut s) > 0.01);

    // Both stopped: it rings on, and no cue is marked as ringing.
    let doc = s.window().key;
    let stop = openlab_core::protocol::TransportAction::StopAll;
    s.h.state_mut().client.transport(doc, stop);
    s.settle();
    s.advance(0.2);
    assert!([0, 1].iter().all(|r| run_of(&s, *r) == WireCueState::Idle));
    assert!(heard(&mut s) > 0.001, "it rings on");
    assert!(!s.store().any_tail());

    // Muted on the Routing tab: silent, though it would still ring.
    close_effects(&mut s);
    s.click(patch_words::TAB_ROUTING);
    s.settle();
    let mute = format!("{} {}", patch_words::MUTE, patch_words::device_output(0));
    s.click(&mute);
    s.settle();
    assert_eq!(heard(&mut s), 0.0);
    s.click(patch_words::UNMUTE_ALL);
    s.settle();
    assert!(heard(&mut s) > 0.0001, "the effect itself went on");
}

#[test]
fn flow_14_two_outputs_set_to_2_channels_go_together_and_the_last_cannot() {
    for (tab, first, second) in [
        (patch_words::TAB_CUE_OUTPUTS, CUE_OUT_1, CUE_OUT_2),
        (
            patch_words::TAB_DEVICE_OUTPUTS,
            PatchPlace::DeviceOutput { device_output: 0 },
            PatchPlace::DeviceOutput { device_output: 1 },
        ),
    ] {
        let mut s = outputs_of_patch(&["a"], tab);
        add_to_output(&mut s, first, EffectKind::Reverb);
        close_effects(&mut s);
        add_to_output(&mut s, second, EffectKind::Eq);
        close_effects(&mut s);
        s.click("GO");
        s.advance(0.5);

        // The menu says what a pair does to the second output's own effects.
        let channels = fx::channels_of(&fx::place(first));
        s.click(&channels);
        s.settle();
        assert!(s.shows(&fx::pairing_keeps(2)));
        s.click(&fx::two_channels_with(2));
        s.settle();
        assert_eq!(chain_of(&s, first).channels, 2);
        assert_eq!(kinds_on(&s, second), [Some(EffectKind::Eq)], "kept");
        // Its row says so and takes nothing; the window of its own effect says it too.
        let eq = named_on(EffectKind::Eq, second);
        let off = |s: &Screen, name: &str| {
            s.h.query_all_by_label(name)
                .all(|n| n.accesskit_node().is_disabled())
        };
        assert!(s.shows(&fx::own_unused_whole(1)));
        for control in [
            fx::row_on(&eq),
            fx::row_remove(&eq),
            fx::add_to(&fx::place(second)),
            fx::channels_of(&fx::place(second)),
        ] {
            assert!(off(&s, &control), "{control}");
        }
        s.click(&fx::row_edit(&eq));
        s.settle();
        assert!(off(&s, "Band 1 gain"));
        assert!(s.shows(&fx::own_unused(1)));
        close_effects(&mut s);
        // The first's window names both.
        s.click(&fx::row_edit(&named_on(EffectKind::Reverb, first)));
        s.settle();
        let pair = fx::pair(first);
        assert!(s.drawn().iter().any(|(words, _)| words.contains(&pair)));
        close_effects(&mut s);
        assert_eq!(run_of(&s, 0), WireCueState::Running);

        // One undo ends the pair, a redo makes it again; then by the menu.
        s.key(CTRL, Key::Z);
        s.until("alone again", |s| chain_of(s, first).channels == 1);
        s.settle();
        assert!(!off(&s, &fx::row_remove(&eq)));
        pick(&mut s, &channels, &fx::two_channels_with(2));
        s.click(&channels);
        s.settle();
        assert!(s.shows(&fx::unpairing_returns(2)));
        s.click(fx::ONE_CHANNEL);
        s.settle();
        assert_eq!(chain_of(&s, first).channels, 1);

        // The last has no next one.
        s.click(&fx::channels_of(&fx::place(second)));
        s.settle();
        assert!(s.shows(fx::LAST_ALONE));
        assert!(
            s.h.query_all_by_label(fx::TWO_CHANNELS)
                .any(|n| n.accesskit_node().is_disabled())
        );
    }
}

/// Order by drag, tick and removal, each one undo step; the count of outputs made smaller takes
/// the effects of those that go and closes their windows, and an undo brings them back.
#[test]
fn an_outputs_effects_are_ordered_ticked_and_removed_and_go_with_their_output() {
    let mut s = outputs_of_patch(&[], patch_words::TAB_CUE_OUTPUTS);
    for kind in [EffectKind::Eq, EffectKind::Delay] {
        add_to_output(&mut s, CUE_OUT_2, kind);
        close_effects(&mut s);
    }
    let (eq, delay) = (
        named_on(EffectKind::Eq, CUE_OUT_2),
        named_on(EffectKind::Delay, CUE_OUT_2),
    );
    s.click(&fx::row_on(&eq));
    s.settle();
    assert!(!chain_of(&s, CUE_OUT_2).effects[0].on);
    // The second tile dragged before the first, by its name.
    let from = s.h.get_by_role_and_label(Role::ListItem, &delay).rect();
    let to = s.h.get_by_role_and_label(Role::ListItem, &eq).rect();
    assert!(
        from.left() > to.right() && from.top() == to.top(),
        "{from:?} {to:?}"
    );
    s.drag(
        pos2(from.center().x, from.bottom() - 8.0),
        pos2(to.left() + 4.0, to.bottom() - 8.0),
    );
    s.settle();
    let both = [Some(EffectKind::Delay), Some(EffectKind::Eq)];
    assert_eq!(kinds_on(&s, CUE_OUT_2), both);
    s.click(&fx::row_remove(&eq));
    s.settle();
    assert_eq!(kinds_on(&s, CUE_OUT_2), both[..1]);
    s.key(CTRL, Key::Z);
    s.until("back", |s| kinds_on(s, CUE_OUT_2) == both);
    assert!(!chain_of(&s, CUE_OUT_2).effects[1].on);

    s.click(&fx::row_edit(&delay));
    s.settle();
    assert_eq!(s.window().effect_windows.windows().len(), 1);
    let count = patch_words::OUTPUT_COUNT;
    let at = s.h.get_by_role_and_label(Role::TextInput, count).rect();
    s.click_at(at.center(), NONE);
    s.key(CTRL, Key::A);
    s.type_text("1");
    s.key(NONE, Key::Enter);
    s.until("one output", |s| {
        s.store().workspace().patches[0].outputs.len() == 1
    });
    s.settle();
    assert!(s.window().effect_windows.windows().is_empty());
    s.key(CTRL, Key::Z);
    s.until("two again", |s| {
        s.store().workspace().patches[0].outputs.len() == 2
    });
    assert_eq!(kinds_on(&s, CUE_OUT_2), both);
}

/// Types over the name of cue output `n` (from 1) and leaves the caret there.
fn begin_name(s: &mut Screen, n: usize, text: &str) {
    let name = patch_words::output_name(n - 1);
    let at = s.h.get_by_role_and_label(Role::TextInput, &name).rect();
    s.click_at(at.center(), NONE);
    s.key(CTRL, Key::A);
    s.type_text(text);
}

fn output_names(s: &Screen) -> Vec<String> {
    let outputs = &s.store().workspace().patches[0].outputs;
    outputs.iter().map(|o| o.name.clone()).collect()
}

/// A cue outputs page of `count` rows.
fn many_outputs(count: usize) -> Screen {
    let mut s = outputs_of_patch(&[], patch_words::TAB_CUE_OUTPUTS);
    let id = s.store().workspace().patches[0].id;
    s.edit(openlab_core::Command::SetPatchProperty {
        id,
        property: openlab_core::PatchProperty::ChannelCount { value: count },
    });
    s.settle();
    s
}

/// Turns the wheel over the patch editor by `down` points.
fn wheel_over_rows(s: &mut Screen, down: f32) {
    let at = s.h.get_by_label(patch_words::TAB_ROUTING).rect();
    s.h.hover_at(pos2(at.center().x, at.bottom() + 150.0));
    for (y, phase) in [
        (-down, eframe::egui::TouchPhase::Move),
        (0.0, eframe::egui::TouchPhase::End),
    ] {
        s.h.event(Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: eframe::egui::vec2(0.0, y),
            modifiers: NONE,
            phase,
            source: eframe::egui::MouseWheelSource::Wheel,
        });
        s.frame();
    }
    for _ in 0..30 {
        s.frame();
    }
    s.settle();
}

/// A name typed in a row that is then scrolled far out of view is kept however the typing ends.
#[test]
fn a_name_typed_in_an_outputs_row_is_kept_when_the_row_is_scrolled_away() {
    for (what, count) in [("done", 8), ("enter", 128), ("tab", 128)] {
        let mut s = many_outputs(count);
        begin_name(&mut s, 1, "Sub");
        for _ in 0..3 {
            wheel_over_rows(&mut s, 600.0);
        }
        let name = patch_words::output_name(0);
        let first = s.h.get_by_role_and_label(Role::TextInput, &name);
        let page = s.at(patch_words::TAB_ROUTING).bottom();
        assert!(first.rect().bottom() < page, "{what}: it is out of view");
        match what {
            "enter" => s.key(NONE, Key::Enter),
            "tab" => s.click(patch_words::TAB_ROUTING),
            _ => {
                // The settings window beside it has a Done of its own.
                let frame = editor_frame(&s);
                let all = s.h.query_all_by_label(patch_words::DONE).map(|n| n.rect());
                let own: Vec<_> = all.filter(|r| frame.contains_rect(*r)).collect();
                assert_eq!(own.len(), 1);
                s.click_at(own[0].center(), NONE);
            }
        }
        s.settle();
        assert_eq!(
            s.window().settings.patch.is_none(),
            what == "done",
            "{what}"
        );
        assert_eq!(output_names(&s)[0], "Sub", "{what}");
    }
}

/// What is typed at an output and not entered is taken before what comes next: GO, Save,
/// Close, Quit.
#[test]
fn what_is_typed_at_an_output_is_taken_before_go_save_close_and_quit() {
    let mut s = outputs_of_patch(&["a"], patch_words::TAB_CUE_OUTPUTS);
    let threshold = |chain: openlab_core::OutputChain| chain.effects[0].param("threshold");
    begin_name(&mut s, 1, "Sub");
    s.click("GO");
    s.advance(0.5);
    assert_eq!(output_names(&s)[0], "Sub");
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    // A playing cue would be asked about first.
    s.key(NONE, Key::Escape);
    s.advance(5.0);
    assert_eq!(run_of(&s, 0), WireCueState::Idle);

    add_to_output(&mut s, CUE_OUT_1, EffectKind::Compressor);
    leave_typed(&mut s, "Threshold", "-40");
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| {
        file.exists() && !s.store().document.dirty
    });
    let taken = threshold(chain_of(&s, CUE_OUT_1));
    assert_eq!(taken, Some(openlab_core::ParamValue::Number(-40.0)));
    assert!(std::fs::read_to_string(&file).unwrap().contains("-40"));

    leave_typed(&mut s, "Threshold", "-30");
    close_effects(&mut s);
    assert!(s.window().effect_windows.windows().is_empty());
    let taken = threshold(chain_of(&s, CUE_OUT_1));
    assert_eq!(taken, Some(openlab_core::ParamValue::Number(-30.0)));
    begin_name(&mut s, 2, "Balcony");
    s.key(CTRL, Key::Q);
    s.until("asked about the change", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::SAVE);
    s.until("the app has ended", |s| s.h.state().has_ended());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("-30") && saved.contains("Balcony"));
}

/// Tab goes from output to output past the last row in view, which scrolls along.
#[test]
fn tab_goes_down_the_outputs_past_the_rows_in_view() {
    let mut s = many_outputs(24);
    begin_name(&mut s, 1, "First");
    let caret = |s: &Screen| {
        let page = s.at(patch_words::TAB_ROUTING).bottom()..s.at(patch_words::COPY_ROUTING).top();
        let mut focused =
            s.h.query_all_by_role(Role::TextInput)
                .filter(|n| n.accesskit_node().is_focused());
        let node = focused.next()?;
        let centre = node.rect().center().y;
        assert!(page.contains(&centre), "{centre} in {page:?}");
        node.accesskit_node().label()
    };
    let last = patch_words::output_name(23);
    // A row has its name and two menus.
    for _ in 0..24 * 3 {
        if caret(&s).as_ref() == Some(&last) {
            break;
        }
        s.key(NONE, Key::Tab);
        s.settle();
    }
    assert_eq!(caret(&s), Some(last));
    assert_eq!(output_names(&s)[0], "First");
}

/// The patch deleted with its editor and an effect's window open: both close. The undo brings the
/// patch back with its effects.
#[test]
fn a_deleted_patch_closes_its_editor_and_effect_windows_and_undo_brings_its_effects_back() {
    let mut s = outputs_of_patch(&[], patch_words::TAB_DEVICE_OUTPUTS);
    let at = PatchPlace::DeviceOutput { device_output: 1 };
    add_to_output(&mut s, at, EffectKind::Compressor);
    let id = s.store().workspace().patches[0].id;
    assert!(s.window().settings.patch.is_some());
    s.edit(openlab_core::Command::RemovePatch {
        id,
        even_if_used: false,
    });
    s.settle();
    assert!(s.store().workspace().patches.is_empty());
    assert!(s.window().settings.patch.is_none());
    assert!(s.window().effect_windows.windows().is_empty());
    s.key(CTRL, Key::Z);
    s.until("the patch", |s| !s.store().workspace().patches.is_empty());
    assert_eq!(kinds_on(&s, at), [Some(EffectKind::Compressor)]);
    s.settle();
    assert!(s.window().settings.patch.is_none());
}

/// Show Mode: an output's effects can be read, window included, and not changed.
#[test]
fn show_mode_locks_the_effects_of_a_patchs_outputs() {
    let mut s = outputs_of_patch(&[], patch_words::TAB_CUE_OUTPUTS);
    add_to_output(&mut s, CUE_OUT_1, EffectKind::Eq);
    close_effects(&mut s);
    let before = chain_of(&s, CUE_OUT_1);
    let toggle = eframe::egui::Modifiers {
        shift: true,
        ..CTRL
    };
    s.key(toggle, Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    let eq = named_on(EffectKind::Eq, CUE_OUT_1);
    s.click(&fx::row_edit(&eq));
    s.settle();
    assert_eq!(box_shows(&s, "Band 1 gain"), "0.0");
    for name in [
        fx::row_on(&eq),
        fx::row_remove(&eq),
        fx::add_to("Cue output 1"),
        fx::channels_of("Cue output 1"),
        "Band 1 gain".to_owned(),
    ] {
        let node = s.h.query_all_by_label(&name).next().unwrap();
        assert!(node.accesskit_node().is_disabled(), "{name}");
        let at = node.rect().center();
        s.click_at(at, NONE);
        s.settle();
    }
    assert_eq!(chain_of(&s, CUE_OUT_1), before);
}

/// More effects than there is room for: one row for each output that goes without, which names
/// the patch and the output and says what to do, and goes with the effects.
#[test]
fn effects_on_outputs_there_is_no_room_for_are_told_with_their_patch_and_output() {
    let mut s = Screen::workspace();
    let patch = s.store().workspace().patches[0].clone();
    let output = |n: u128| {
        let mut output = patch.outputs[0].clone();
        let list = (0..4).map(|i| {
            let id = openlab_core::EffectId(uuid::Uuid::from_u128(n * 8 + i));
            Effect::new(id, EffectKind::Reverb)
        });
        output.chain.effects = list.collect::<Vec<_>>().into();
        output
    };
    let set = |s: &mut Screen, value: Vec<openlab_core::PatchOutput>| {
        s.edit(openlab_core::Command::SetPatchProperty {
            id: patch.id,
            property: openlab_core::PatchProperty::Outputs { value },
        });
    };
    set(&mut s, (1..=128).map(output).collect());
    s.until("the notices", |s| !s.store().warnings.is_empty());
    s.settle();
    let rows = openlab_app::ui::warnings::rows(s.store());
    let row = rows.last().unwrap();
    for part in [&*patch.name, "Take some effects off"] {
        assert!(row.title.contains(part), "{part}: {row:?}");
    }
    let named = |r: &openlab_app::ui::warnings::Row| {
        r.detail.contains("cue output ") && r.detail.contains(&patch.name)
    };
    assert!(rows.iter().all(named), "{rows:?}");
    let same = rows.iter().filter(|r| r.detail == row.detail).count();
    assert_eq!(same, 1, "told once");
    set(&mut s, patch.outputs.clone());
    s.until("they go", |s| s.store().warnings.is_empty());
    s.settle();
    let left = openlab_app::ui::warnings::rows(s.store());
    assert!(left.is_empty(), "{left:?}");
}

/// Paste Properties puts a copied cue's effects on another in place of its own, and a copied cue
/// with none clears them.
#[test]
fn pasted_effects_replace_a_cues_own_and_none_clears_them() {
    let mut s = with_effects(&["a", "b"], 60.0);
    add_effect(&mut s, "Delay");
    close_effect(&mut s, "Delay");
    let paste = |s: &mut Screen, from: usize, to: usize| {
        choose(s, from);
        s.copy();
        choose(s, to);
        s.menu(
            strings::menu::EDIT,
            strings::action(openlab_app::ui::actions::Action::PasteProperties),
        );
        s.paste();
        // The last category of an Audio cue's sheet is below the list's foot.
        let basics = s.h.get_by_role_and_label(Role::CheckBox, "Basics").rect();
        s.h.hover_at(basics.center());
        s.h.event(eframe::egui::Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: eframe::egui::vec2(0.0, -2000.0),
            modifiers: NONE,
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Wheel,
        });
        s.settle();
        let tick =
            s.h.get_by_role_and_label(Role::CheckBox, "Audio effects")
                .rect();
        s.click_at(tick.center(), NONE);
        s.click(strings::PASTE_APPLY);
        s.settle();
    };
    paste(&mut s, 0, 1);
    assert_eq!(kinds_of(&s, 1), [Some(EffectKind::Delay)]);
    paste(&mut s, 1, 0);
    assert_eq!(kinds_of(&s, 0), [Some(EffectKind::Delay)]);

    choose(&mut s, 1);
    audio_fx(&mut s);
    s.click("Take Delay off");
    s.settle();
    assert!(kinds_of(&s, 1).is_empty());
    paste(&mut s, 1, 0);
    assert!(kinds_of(&s, 0).is_empty());
}

/// An effect window takes no key for itself until a box is clicked: GO and Esc work as it opens,
/// after a typed value and after a drag.
#[test]
fn go_and_panic_work_with_an_effect_window_open() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Equaliser");
    assert!(window_open(&s, "Equaliser"));
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.advance(6.0);
    assert_eq!(run_of(&s, 0), WireCueState::Idle);

    type_value(&mut s, "Band 1 gain", "-3", Key::Enter);
    choose(&mut s, 0);
    s.right_click_at(s.row(&s.row_names()[0].clone()).center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, 0), WireCueState::Running);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -3.0);

    // A value typed and not yet entered is taken as the window closes.
    let at =
        s.h.get_by_role_and_label(Role::TextInput, "Band 1 gain")
            .rect();
    s.click_at(at.center(), NONE);
    s.type_text("-5");
    close_effect(&mut s, "Equaliser");
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -5.0);
}

// The order of GO, the hotkeys and the stops (`press.rs`).

/// `start`, then `stop`, before the engine has read either, and behind `edits` edits: nothing plays, now or
/// later. The app sends the two on connections of their own, so which the engine carries out first is
/// chance, and differs with what is before them: past 64 messages unanswered it reads no more of one.
fn stopped_unread(
    s: &mut Screen,
    edits: usize,
    start: (Modifiers, Key),
    stop: impl FnOnce(&mut Screen),
) {
    let paused = s.pause_engine();
    let (key, id) = (s.window().key, s.window().rows.all()[0].cue);
    for n in 0..edits {
        let property = openlab_core::CueProperty::Notes {
            value: format!("{n}"),
            runs: Vec::new(),
        };
        let command = Command::SetCueProperty { id, property };
        s.h.state_mut().client.edit(key, command, None);
    }
    s.key_unanswered(start.0, start.1);
    stop(s);
    drop(paused);
    s.settle();
    s.advance(6.0);
    assert!(!s.store().is_playing(), "{start:?} behind {edits} edits");
}

/// Esc once and twice, with nothing before the start and behind many edits, as often as chance needs.
fn esc_stops_what_was_started_before_it(s: &mut Screen, start: (Modifiers, Key)) {
    for escs in [1, 2] {
        for edits in [0, 0, 0, 0, 0, 0, 100] {
            stopped_unread(s, edits, start, |s| {
                for _ in 0..escs {
                    s.key_unanswered(NONE, Key::Escape);
                }
            });
        }
    }
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn esc_right_after_go_leaves_nothing_playing_whichever_the_engine_reads_first() {
    let mut s = Screen::workspace();
    s.add_waits(&[60.0; 20]);
    let names = s.row_names();
    esc_stops_what_was_started_before_it(&mut s, (NONE, Key::Space));
    assert_eq!(s.standby().as_ref(), names.get(14), "every GO was made");
    // The show is not left dead: the next GO plays.
    s.key(NONE, Key::Space);
    s.advance(0.1);
    assert!(playing(&s, cue_id(15)));
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_stop_right_after_a_hotkey_leaves_nothing_playing_whichever_the_engine_reads_first() {
    let mut s = Screen::workspace();
    s.add_waits(&[60.0, 60.0]);
    choose(&mut s, 0);
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F5);
    esc_stops_what_was_started_before_it(&mut s, (NONE, Key::F5));
    for edits in [0, 100] {
        stopped_unread(&mut s, edits, (NONE, Key::F5), |s| {
            let key = s.window().key;
            let stop = openlab_core::protocol::TransportAction::StopAll;
            s.h.state_mut().client.transport(key, stop);
        });
    }
}

/// The audition keys and Preview start cues as GO does: pressed before Esc, they do not play on after it.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn esc_right_after_an_audition_or_a_preview_leaves_nothing_playing() {
    let mut s = with_effects(&["a", "b"], 60.0);
    for start in [
        (Modifiers::ALT, Key::Space),
        (Modifiers::ALT, Key::V),
        (NONE, Key::V),
    ] {
        for (escs, edits) in [(1, 0), (2, 0), (1, 0), (2, 0), (1, 100), (2, 100)] {
            choose(&mut s, 0);
            stopped_unread(&mut s, edits, start, |s| {
                for _ in 0..escs {
                    s.key_unanswered(NONE, Key::Escape);
                }
            });
        }
        // It does start one when nothing stops it.
        choose(&mut s, 0);
        s.key(start.0, start.1);
        s.advance(0.1);
        assert!(s.store().is_playing(), "{start:?}");
        s.key(NONE, Key::Escape);
        s.advance(6.0);
    }
}

/// Esc waits behind what the app asked of the engine before it, and the GO pressed after it has a connection
/// of its own with nothing on it: read first, it would be stopped.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn go_pressed_right_after_esc_plays() {
    let mut s = Screen::workspace();
    s.add_waits(&[60.0, 60.0]);
    s.key(NONE, Key::Space);
    s.advance(0.1);
    assert!(playing(&s, cue_id(1)));
    let paused = s.pause_engine();
    for _ in 0..100 {
        s.h.state_mut().client.app_request(Request::Preferences);
    }
    s.key_unanswered(NONE, Key::Escape);
    s.key_unanswered(NONE, Key::Space);
    drop(paused);
    s.settle();
    s.advance(6.0);
    assert!(!playing(&s, cue_id(1)), "Esc stopped it");
    assert!(playing(&s, cue_id(2)), "and the GO after it plays");
}

// Typing ends as the main button goes down outside its field, whatever is pressed (every window).

/// Puts the main button down at `at`, or lets it go there.
fn main_button(s: &mut Screen, at: eframe::egui::Pos2, pressed: bool) {
    s.h.event(Event::PointerButton {
        pos: at,
        button: eframe::egui::PointerButton::Primary,
        pressed,
        modifiers: NONE,
    });
    s.frame();
    s.frame();
    s.frame();
}

fn move_to(s: &mut Screen, at: eframe::egui::Pos2) {
    s.h.event(Event::PointerMoved(at));
    s.frame();
}

fn typing(s: &Screen) -> bool {
    s.h.ctx.text_edit_focused()
}

/// Types `text` in the box named `name` and leaves the caret there.
fn leave_typed(s: &mut Screen, name: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
    s.click_at(at.center(), NONE);
    assert!(typing(s), "{name}");
    s.key(CTRL, Key::A);
    s.type_text(text);
}

/// Space is GO at once: nothing is typed in.
fn space_is_go(s: &mut Screen) {
    assert!(!typing(s));
    assert_eq!(run_of(s, 0), WireCueState::Idle);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(s, 0), WireCueState::Running);
}

/// A saved workspace with a changed Delay on a cue, or on cue output 1, its window open.
fn saved_with_a_delay(output: bool) -> Screen {
    let mut s = if output {
        outputs_of_patch(&["a"], patch_words::TAB_CUE_OUTPUTS)
    } else {
        with_effects(&["a"], 60.0)
    };
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.settle();
    if output {
        add_to_output(&mut s, CUE_OUT_1, EffectKind::Delay);
    } else {
        add_effect(&mut s, "Delay");
    }
    assert!(window_open(&s, "Delay"));
    assert!(s.store().document.dirty);
    s
}

/// Save and Quit by their keys, Close by the workspace window's button, not waited for.
fn ask(s: &mut Screen, action: Action) {
    match action {
        Action::Save => s.key_unanswered(CTRL, Key::S),
        Action::Quit => s.key_unanswered(CTRL, Key::Q),
        _ => {
            let root = eframe::egui::ViewportId::ROOT;
            let info = s.h.input_mut().viewports.get_mut(&root).unwrap();
            info.events.push(eframe::egui::ViewportEvent::Close);
            s.frame();
        }
    }
}

/// Nothing was saved, closed or quit, and no question asks about it.
fn held(s: &Screen) -> bool {
    s.h.state().windows().len() == 1
        && !s.h.state().has_ended()
        && s.store().document.dirty
        && !s.shows(strings::UNSAVED_TEXT)
}

/// A value that is no number holds Save, Close and Quit back once and is said, typed in a cue's
/// effect window or an output's.
#[test]
fn a_value_refused_in_an_effects_window_holds_back_save_close_and_quit() {
    for output in [false, true] {
        let mut s = saved_with_a_delay(output);
        for action in [Action::Save, Action::Close, Action::Quit] {
            leave_typed(&mut s, "Mix", "loud");
            ask(&mut s, action);
            s.settle();
            s.settle();
            assert!(held(&s), "{action:?}, output {output}");
            let why = fx::not_a_number("Mix");
            assert_eq!(all_at(&s, &why).len(), 2, "in the window and the footer");
        }
        ask(&mut s, Action::Save);
        s.until("nothing typed holds it", |s| !s.store().document.dirty);
    }
}

/// A value the engine refuses, as another computer has taken the effect away meanwhile, holds
/// them back too: the effect's window is gone, and the footer says it.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_value_the_engine_refuses_in_an_effects_window_holds_back_save_close_and_quit() {
    for (output, action) in [
        (false, Action::Save),
        (false, Action::Close),
        (true, Action::Save),
        (true, Action::Quit),
    ] {
        let mut s = saved_with_a_delay(output);
        let of = if output {
            openlab_app::effects::Holder::Output(s.store().workspace().patches[0].id, CUE_OUT_1)
        } else {
            openlab_app::effects::Holder::Cue(cue_at(&s, 0), openlab_core::Medium::Sound)
        };
        let id = if output {
            chain_of(&s, CUE_OUT_1).effects[0].id
        } else {
            effects_of(&s, 0)[0].id
        };
        leave_typed(&mut s, "Mix", "31");
        let paused = s.pause_engine();
        let key = s.window().key;
        let gone = of.edit(openlab_core::EffectEdit::Remove { id });
        s.h.state_mut().client.edit(key, gone, None);
        ask(&mut s, action);
        s.frame();
        assert!(held(&s), "it waits for the engine");
        drop(paused);
        s.settle();
        s.settle();
        assert!(held(&s), "{action:?}, output {output}");
        assert!(s.window().effect_windows.windows().is_empty());
        assert!(s.shows("That change was not made"), "it is said");
        ask(&mut s, Action::Save);
        s.until("nothing typed holds it", |s| !s.store().document.dirty);
    }
}

/// With the engine gone after a value was typed, a Quit is held back once at the most and never
/// waits for an answer that cannot come.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_quit_with_a_value_typed_and_the_engine_ended_is_not_left_waiting() {
    let mut s = saved_with_a_delay(false);
    leave_typed(&mut s, "Mix", "31");
    let info = common::launch(s.dir.path()).info_path();
    let pid = read_info(&info).unwrap().pid;
    let paused = s.pause_engine();
    ask(&mut s, Action::Quit);
    s.frame();
    SystemProcesses::new(common::launch(s.dir.path())).end(pid);
    drop(paused);
    s.until("the wait is over", |s| s.h.state().client.waiting() == 0);
    ask(&mut s, Action::Quit);
    s.until("it goes on", |s| {
        s.shows(strings::UNSAVED_TEXT) || s.h.state().has_ended()
    });
}

#[test]
fn a_value_typed_is_taken_before_its_effect_slider_moves_and_never_comes_back() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Compressor and Limiter");
    let was = number_of(&s, 0, 0, "threshold");
    leave_typed(&mut s, "Threshold", "-40");
    let slider = s.h.get_by_label("Threshold, slider").rect();
    s.drag(
        pos2(slider.left() + 20.0, slider.center().y),
        pos2(slider.right() - 20.0, slider.center().y),
    );
    let dragged = number_of(&s, 0, 0, "threshold");
    assert!(dragged > -20.0, "{dragged}");
    space_is_go(&mut s);
    s.click("Level out for level in");
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "threshold"), dragged);
    // Two steps of undo: the drag, then what was typed before it.
    s.key(CTRL, Key::Z);
    assert_eq!(number_of(&s, 0, 0, "threshold"), -40.0);
    s.key(CTRL, Key::Z);
    assert_eq!(number_of(&s, 0, 0, "threshold"), was);
}

/// A field that refuses its text goes back to its value, and the drag goes on.
#[test]
fn a_value_refused_as_a_slider_is_dragged_is_dropped() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Compressor and Limiter");
    let (was, ratio) = (
        number_of(&s, 0, 0, "threshold"),
        number_of(&s, 0, 0, "ratio"),
    );
    leave_typed(&mut s, "Threshold", "loud");
    let slider = s.h.get_by_label("Ratio, slider").rect();
    s.drag(
        slider.center(),
        pos2(slider.right() - 10.0, slider.center().y),
    );
    assert_eq!(number_of(&s, 0, 0, "threshold"), was);
    assert!(number_of(&s, 0, 0, "ratio") > ratio);
    space_is_go(&mut s);
    assert_eq!(number_of(&s, 0, 0, "threshold"), was);
}

#[test]
fn a_value_typed_is_taken_as_a_graph_handle_is_dragged() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Equaliser");
    leave_typed(&mut s, "Band 1 gain", "-7");
    let from = handle(&s, "band_2");
    s.drag(from, from + eframe::egui::vec2(0.0, -30.0));
    assert!(number_of(&s, 0, 0, "band_2.gain") > 5.0);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -7.0);
    space_is_go(&mut s);
    assert_eq!(number_of(&s, 0, 0, "band_1.gain"), -7.0);
}

#[test]
fn a_level_typed_is_taken_before_a_fader_or_a_crosspoint_is_dragged() {
    let level = |s: &Screen, input: Option<u32>| {
        let cue = s.store().cue(cue_at(s, 0)).unwrap();
        let levels = cue.kind.levels().unwrap();
        input.map_or(levels.master_db, |i| {
            let mut cross = levels.crosspoints.iter();
            cross
                .find(|c| c.input == i && c.output == i)
                .map_or(0.0, |c| c.db)
        })
    };
    let open = |s: &mut Screen, name: &str, text: &str| {
        let at = s.h.get_by_role_and_label(Role::SpinButton, name).rect();
        s.double_click_at(at.center());
        assert!(typing(s), "{name}");
        s.type_text(text);
        at.center()
    };
    let route = strings::level_route(1, 1);

    let mut s = with_effects(&["a"], 60.0);
    tab(&mut s, "Levels");
    // The level typed, then its own fader.
    open(&mut s, "Main level", "-20");
    let fader =
        s.h.get_by_role_and_label(Role::Slider, &strings::fader("Main level"))
            .rect();
    s.drag(
        fader.center(),
        fader.center() + eframe::egui::vec2(0.0, 30.0),
    );
    let dragged = level(&s, None);
    assert!(dragged < -20.0, "{dragged}");
    space_is_go(&mut s);
    choose(&mut s, 0);
    assert_eq!(level(&s, None), dragged);
    // Two steps of undo: the drag, then what was typed before it.
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(level(&s, None), -20.0);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(level(&s, None), 0.0);
    s.key(NONE, Key::Escape);
    s.advance(6.0);
    s.settle();

    // A crosspoint typed, then the fader; the level typed, then the crosspoint's box.
    let cross = open(&mut s, &route, "-9");
    s.drag(
        fader.center(),
        fader.center() + eframe::egui::vec2(0.0, 30.0),
    );
    assert_eq!(level(&s, Some(0)), -9.0);
    assert!(!typing(&s));
    open(&mut s, "Main level", "-12");
    s.drag(cross, cross + eframe::egui::vec2(0.0, 20.0));
    assert_eq!(level(&s, None), -12.0);
    assert_ne!(level(&s, Some(0)), -9.0);
    assert!(!typing(&s));
}

/// The levels go to the engine whole: the fader's hold the crosspoint typed before the drag,
/// though the engine has answered neither.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn levels_typed_then_a_fader_dragged_before_a_slow_engine_answers_are_both_kept() {
    let mut s = with_effects(&["a"], 60.0);
    tab(&mut s, "Levels");
    let paused = s.pause_engine();
    for (name, text) in [
        (strings::level_route(1, 1).as_str(), "-9"),
        ("Main level", "-20"),
    ] {
        let at = s.h.get_by_role_and_label(Role::SpinButton, name).rect();
        s.double_click_at(at.center());
        assert!(typing(&s), "{name}");
        s.type_text(text);
    }
    let fader =
        s.h.get_by_role_and_label(Role::Slider, &strings::fader("Main level"))
            .rect();
    main_button(&mut s, fader.center(), true);
    for down in [10.0, 20.0, 30.0] {
        move_to(&mut s, fader.center() + eframe::egui::vec2(0.0, down));
    }
    main_button(
        &mut s,
        fader.center() + eframe::egui::vec2(0.0, 30.0),
        false,
    );
    drop(paused);
    s.settle();
    let cue = s.store().cue(cue_at(&s, 0)).unwrap();
    let levels = cue.kind.levels().unwrap();
    assert!(levels.master_db < -20.0, "{}", levels.master_db);
    let mut cross = levels.crosspoints.iter();
    let cross = cross.find(|c| c.input == 0 && c.output == 0).unwrap();
    assert_eq!(cross.db, -9.0);
}

/// The slices go whole too: a marker dragged before the engine has answered is drawn where it was
/// let go, and is dragged on from there.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_slice_marker_dragged_twice_before_a_slow_engine_answers_ends_where_it_was_let_go() {
    let mut s = with_effects(&["a"], 4.0);
    tab(&mut s, "Timing & Loops");
    let wave = s.h.get_by_role_and_label(Role::Image, "Waveform").rect();
    let at = |t: f32| pos2(wave.left() + t / 4.0 * wave.width(), wave.center().y + 20.0);
    s.click_at(at(1.0), NONE);
    s.settle();
    s.click("New Slice");
    s.settle();
    let paused = s.pause_engine();
    for (from, to) in [(1.0, 1.5), (1.5, 2.5)] {
        move_to(&mut s, at(from));
        main_button(&mut s, at(from), true);
        for part in [0.3, 0.6, 1.0] {
            move_to(&mut s, at(from + (to - from) * part));
        }
        main_button(&mut s, at(to), false);
    }
    drop(paused);
    s.settle();
    let cue = s.store().cue(cue_at(&s, 0)).unwrap();
    let slices = openlab_app::slices::seen(&cue.kind).unwrap().slices;
    let times: Vec<f64> = slices.iter().map(|m| m.time).collect();
    assert_eq!(times.len(), 1, "{times:?}");
    assert!((times[0] - 2.5).abs() < 0.02, "{times:?}");
}

#[test]
fn a_time_typed_is_taken_as_a_waveform_handle_is_dragged() {
    let mut s = with_effects(&["a"], 4.0);
    tab(&mut s, "Timing & Loops");
    leave_typed(&mut s, "Start time", "1");
    let wave = s.h.get_by_role_and_label(Role::Image, "Waveform").rect();
    let at = |t: f32| pos2(wave.left() + t / 4.0 * wave.width(), wave.center().y + 20.0);
    // The end's handle, at the end of the file.
    s.drag(at(4.0) - eframe::egui::vec2(1.0, 0.0), at(3.0));
    let shown = |s: &Screen, name: &str| {
        let node = s.h.get_by_role_and_label(Role::TextInput, name);
        node.accesskit_node().value().unwrap_or_default()
    };
    assert_eq!(shown(&s, "Start time"), "00:01.000");
    assert!(
        shown(&s, "End time").starts_with("00:0") && shown(&s, "End time") != "00:04.000",
        "{}",
        shown(&s, "End time")
    );
    space_is_go(&mut s);
    choose(&mut s, 0);
    assert_eq!(shown(&s, "Start time"), "00:01.000");
}

/// Presses that end nothing: in the field itself, and of the right button anywhere, whose menu
/// has the keys while it is open.
#[test]
fn a_press_in_the_field_and_the_right_button_keep_the_typing() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Compressor and Limiter");
    let was = number_of(&s, 0, 0, "threshold");
    leave_typed(&mut s, "Threshold", "-40");
    let field =
        s.h.get_by_role_and_label(Role::TextInput, "Threshold")
            .rect();
    // A drag over the text selects in it: what is typed next replaces it.
    s.drag(
        pos2(field.right() - 5.0, field.center().y),
        pos2(field.left() + 2.0, field.center().y),
    );
    assert!(typing(&s));
    s.type_text("-30");
    assert_eq!(box_shows(&s, "Threshold"), "-30");
    let row = s.row(&s.row_names()[0].clone()).center();
    s.right_click_at(row);
    assert!(s.shows(strings::ROW_MOVE_PLAYHEAD));
    assert!(typing(&s));
    s.type_text("9");
    s.key(NONE, Key::Escape);
    assert!(!s.shows(strings::ROW_MOVE_PLAYHEAD));
    assert!(typing(&s), "Esc closed the menu alone");
    assert_eq!(box_shows(&s, "Threshold"), "-30");
    assert_eq!(number_of(&s, 0, 0, "threshold"), was);
    s.key(NONE, Key::Enter);
    assert_eq!(number_of(&s, 0, 0, "threshold"), -30.0);
}

/// The hint in the empty notes beside GO says that notes can be typed there: none in Show Mode
/// nor with no cue standing by, as on the Mac.
#[test]
fn the_notes_beside_go_have_a_hint_only_where_they_can_be_typed() {
    let mut s = Screen::workspace();
    let hinted = |s: &Screen| {
        let go = s.at("GO");
        let beside = |r: &eframe::egui::Rect| r.left() > go.right() && r.bottom() < go.bottom();
        let mut drawn = s.drawn().into_iter();
        drawn.any(|(text, rect)| text == "Notes" && beside(&rect))
    };
    assert!(!hinted(&s), "no cue stands by");
    s.add_waits(&[30.0]);
    assert!(hinted(&s));
    s.click(strings::action(Action::ShowMode));
    s.settle();
    assert!(!hinted(&s), "Show Mode");
    s.click(strings::action(Action::EditMode));
    s.settle();
    assert!(hinted(&s));
}

/// The notes of cue `n` as they are stored.
fn styled_notes(s: &Screen, n: u128) -> (String, Vec<TextRun>) {
    let cue = s.store().cue(cue_id(n)).unwrap();
    (cue.notes.clone(), cue.notes_runs.clone())
}

fn red(start: u32, length: u32) -> TextRun {
    TextRun {
        start,
        length,
        colour: Some("#ff0000".to_owned()),
        ..TextRun::default()
    }
}

/// Gives cue 1 these notes and puts the caret in them, in the box beside GO.
fn notes_to_edit(s: &mut Screen, text: &str, runs: Vec<TextRun>) {
    s.add_waits(&[30.0]);
    s.edit(Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Notes {
            value: text.to_owned(),
            runs,
        },
    });
    s.settle();
    let at =
        s.h.get_by_role_and_label(Role::TextInput, NOTES_BESIDE_GO)
            .rect();
    s.click_at(at.left_top() + egui::vec2(8.0, 8.0), NONE);
}

/// The last of three alike letters is red. With the middle one deleted a comparison of the text
/// before and after cannot say which went, and the red one lost its style.
#[test]
fn deleting_one_of_repeated_letters_in_styled_notes_keeps_the_styles_of_the_others() {
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "aaa b", vec![red(2, 1)]);
    s.key(NONE, Key::Home);
    s.key(NONE, Key::ArrowRight);
    s.key(NONE, Key::Delete);
    s.key(NONE, Key::Enter);
    assert_eq!(styled_notes(&s, 1), ("aa b".to_owned(), vec![red(1, 1)]));
}

/// Undo while notes are typed in brings back the words and their styles.
#[test]
fn undo_in_styled_notes_brings_back_a_styled_word_deleted() {
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "red b", vec![red(0, 3)]);
    s.key(NONE, Key::Home);
    for _ in 0..3 {
        s.key(NONE, Key::Delete);
    }
    s.key(CTRL, Key::Z);
    s.type_text("!");
    s.key(NONE, Key::Enter);
    assert_eq!(styled_notes(&s, 1), ("red! b".to_owned(), vec![red(0, 4)]));
}

const NOTES_BESIDE_GO: &str = "Notes of the cue standing by";

/// Chooses the last `n` characters of what is typed in.
fn select_back(s: &mut Screen, n: usize) {
    for _ in 0..n {
        s.key(SHIFT, Key::ArrowLeft);
    }
}

fn format(s: &mut Screen, submenu: &str, item: &str) {
    use strings::{format as f, menu as m};
    s.click(m::EDIT);
    s.choose_in_menu(&[f::FORMAT, submenu]);
    s.click_at(s.menu_row(item).row.center(), NONE);
    s.settle();
}

/// Edit > Format on a word selected in the notes, each item: the menu gives the notes their
/// selection back, so one follows another; what is typed next goes on in the word's style; the
/// styles are in the file and there when it is opened again; and all of it is one undo step.
#[test]
fn a_word_of_the_notes_is_styled_from_the_menu_saved_and_opened_again() {
    use strings::format as f;
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "", Vec::new());
    s.type_text("mind the gap");
    select_back(&mut s, 3);
    for item in [f::BOLD, f::ITALIC, f::UNDERLINE, f::BIGGER] {
        format(&mut s, f::FONT, item);
    }
    s.key(NONE, Key::ArrowRight);
    s.type_text("s");
    s.key(NONE, Key::Enter);
    let styled = TextRun {
        start: 9,
        length: 4,
        font_size: Some(14.0),
        bold: true,
        italic: true,
        underline: true,
        ..TextRun::default()
    };
    let want = ("mind the gaps".to_owned(), vec![styled]);
    assert_eq!(styled_notes(&s, 1), want);
    let file = s.dir.path().join("Styled.openlab");
    s.picks.borrow_mut().push_back(file);
    saved_and_opened(&mut s, "Styled");
    assert_eq!(styled_notes(&s, 1), want);
    s.click_at(
        s.h.get_by_role_and_label(Role::TextInput, NOTES_BESIDE_GO)
            .rect()
            .left_center(),
        NONE,
    );
    s.key(CTRL, Key::A);
    format(&mut s, f::FONT, f::BOLD);
    s.type_text("x");
    s.key(NONE, Key::Enter);
    assert_eq!(styled_notes(&s, 1).0, "x");
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(styled_notes(&s, 1), want, "one visit is one step");
}

/// The menu's items are on for styled words being typed in, and only what those can take: no
/// alignment in notes, no Paste Style with none copied; none where a name is typed, none in
/// Show Mode.
#[test]
fn the_format_menu_is_on_for_styled_words_only() {
    use strings::{format as f, menu as m};
    // The items that are on, of all the menu has, with the field of this name typed in.
    let on = |s: &mut Screen, field: Option<&str>| {
        let mut on = Vec::new();
        for (submenu, items) in [
            (
                f::FONT,
                &[
                    f::SHOW_FONTS,
                    f::BOLD,
                    f::ITALIC,
                    f::UNDERLINE,
                    f::BIGGER,
                    f::SMALLER,
                    f::SHOW_COLOURS,
                    f::COPY_STYLE,
                    f::PASTE_STYLE,
                ][..],
            ),
            (f::TEXT, &[f::ALIGN_LEFT, f::ALIGN_CENTRE, f::ALIGN_RIGHT]),
        ] {
            if let Some(field) = field {
                let at = s.h.get_by_role_and_label(Role::TextInput, field).rect();
                s.click_at(at.left_top() + egui::vec2(8.0, 8.0), NONE);
            }
            s.click(m::EDIT);
            s.choose_in_menu(&[f::FORMAT, submenu]);
            let mut last = 0.0;
            for item in items {
                let all = s.h.query_all_by_label_contains(item);
                let item_at = all.last().expect("the item");
                assert!(item_at.rect().top() > last, "{item} is out of order");
                last = item_at.rect().top();
                if !item_at.accesskit_node().is_disabled() {
                    on.push(*item);
                }
            }
            for _ in 0..3 {
                s.key(NONE, Key::Escape);
            }
            s.settle();
        }
        on
    };
    let notes = [
        f::SHOW_FONTS,
        f::BOLD,
        f::ITALIC,
        f::UNDERLINE,
        f::BIGGER,
        f::SMALLER,
        f::SHOW_COLOURS,
        f::COPY_STYLE,
    ];
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "one two", Vec::new());
    assert_eq!(on(&mut s, Some(NOTES_BESIDE_GO)), notes);
    let at =
        s.h.get_by_role_and_label(Role::TextInput, NOTES_BESIDE_GO)
            .rect();
    s.click_at(at.left_top() + egui::vec2(8.0, 8.0), NONE);
    format(&mut s, f::FONT, f::COPY_STYLE);
    let with_paste: Vec<&str> = notes.into_iter().chain([f::PASTE_STYLE]).collect();
    assert_eq!(on(&mut s, Some(NOTES_BESIDE_GO)), with_paste);
    assert!(on(&mut s, None).is_empty(), "nothing is typed in");
    assert!(on(&mut s, Some("Name")).is_empty(), "a name has no styles");
}

/// Edit > Format from the menu bar acts on the words selected and leaves them selected: what is
/// typed next takes their place. Edit's Copy and Paste carry the style
/// too, and Paste and Match Style does not. With no such field typed in Format is greyed.
#[test]
fn format_from_the_menu_bar_acts_on_the_selection_and_leaves_it_selected() {
    use strings::{format as f, menu as m};
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "one two", Vec::new());
    s.key(NONE, Key::End);
    select_back(&mut s, 3);
    format(&mut s, f::FONT, f::BOLD);
    format(&mut s, f::FONT, f::UNDERLINE);
    s.type_text("2");
    select_back(&mut s, 1);
    let edit = |s: &mut Screen, item: &str, keys: &str| {
        let item = format!("{item} {keys}");
        s.click(m::EDIT);
        s.until("the engine has the notes", |s| {
            !s.menu_item(&item).accesskit_node().is_disabled()
        });
        s.click_at(s.menu_item(&item).rect().center(), NONE);
        s.settle();
    };
    edit(&mut s, m::COPY, "Ctrl+C");
    assert_eq!(s.clipboard, "2");
    s.key(NONE, Key::Home);
    edit(&mut s, m::PASTE_MATCH_STYLE, "Ctrl+Alt+Shift+V");
    s.paste();
    edit(&mut s, m::PASTE, "Ctrl+V");
    s.paste();
    s.key(NONE, Key::Enter);
    let (text, runs) = styled_notes(&s, 1);
    let bold = |start, length| TextRun {
        start,
        length,
        bold: true,
        underline: true,
        ..TextRun::default()
    };
    assert_eq!(text, "22one 2");
    assert_eq!(runs, vec![bold(1, 1), bold(6, 1)]);

    let greyed = |s: &mut Screen| {
        s.click(m::EDIT);
        s.choose_in_menu(&[f::FORMAT, f::FONT]);
        let off = [f::BOLD, f::ITALIC, f::UNDERLINE]
            .map(|item| s.menu_item(item).accesskit_node().is_disabled());
        s.key(NONE, Key::Escape);
        s.key(NONE, Key::Escape);
        s.key(NONE, Key::Escape);
        off == [true; 3]
    };
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    assert!(greyed(&mut s), "no caret");
    let name = s.h.get_by_role_and_label(Role::TextInput, "Name").rect();
    s.click_at(name.center(), NONE);
    assert!(greyed(&mut s), "a field of plain text");
}

/// The keys: Bigger and Smaller, Copy and Paste Style. Paste of words copied here brings their
/// styles; Paste and Match Style, and words from elsewhere, take those where they go.
#[test]
fn styles_are_copied_and_pasted_by_their_keys_and_a_plain_paste_brings_none() {
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "red b", vec![red(0, 3)]);
    s.key(NONE, Key::Home);
    for _ in 0..3 {
        s.key(SHIFT, Key::ArrowRight);
    }
    s.key(CTRL | Modifiers::ALT, Key::C);
    s.copy();
    assert_eq!(s.clipboard, "red");
    s.key(NONE, Key::End);
    s.paste();
    s.key(CTRL | SHIFT | Modifiers::ALT, Key::V);
    s.paste();
    s.clipboard = " new".to_owned();
    s.key(NONE, Key::Home);
    s.key(NONE, Key::End);
    s.paste();
    select_back(&mut s, 1);
    s.key(CTRL | Modifiers::ALT, Key::V);
    s.key(CTRL, Key::Minus);
    s.key(CTRL, Key::Minus);
    s.key(CTRL, Key::Plus);
    s.key(NONE, Key::Enter);
    let last = TextRun {
        font_size: Some(12.0),
        ..red(14, 1)
    };
    let (text, runs) = styled_notes(&s, 1);
    assert_eq!(text, "red bredred new");
    assert_eq!(runs, vec![red(0, 3), red(5, 9), last]);
}

/// A note styled on the Mac (the shared fixture), edited here: what is not touched is as it was.
#[test]
fn a_note_styled_on_the_mac_keeps_its_styles_when_edited_here() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("styled.openlab");
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/show/v9-example.openlab"
    );
    std::fs::copy(fixture, &file).unwrap();
    let mut s = Screen::new();
    s.hand_over(vec![file]);
    s.until("the show is open", |s| {
        !s.h.state().windows().is_empty() && !s.row_names().is_empty()
    });
    s.settle();
    let music = |s: &Screen| {
        let store = s.store();
        let mut cues = store.workspace().cues();
        cues.find(|c| c.name == "Preshow music").cloned().unwrap()
    };
    let before = music(&s);
    assert_eq!(before.notes_runs.len(), 2);
    let title = s
        .row_names()
        .into_iter()
        .find(|r| r.contains("Preshow music"))
        .unwrap();
    s.click_at(s.row(&title).center(), NONE);
    s.settle();
    let at =
        s.h.get_by_role_and_label(Role::TextInput, NOTES_BESIDE_GO)
            .rect();
    s.click_at(at.left_top() + egui::vec2(8.0, 8.0), NONE);
    s.key(NONE, Key::Home);
    s.type_text("It ");
    s.key(NONE, Key::Enter);
    let after = music(&s);
    assert_eq!(after.notes, format!("It {}", before.notes));
    // Words at the start take the style of what they stand before, as the Mac's.
    let mut moved = before.notes_runs.clone();
    moved[0].length += 3;
    moved[1].start += 3;
    assert_eq!(after.notes_runs, moved);
}

/// The windows of fonts and colours change the words selected, and give what is typed next back
/// to them.
#[test]
fn the_font_and_colour_windows_style_the_words_selected() {
    use strings::format as f;
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "one two", Vec::new());
    s.key(NONE, Key::End);
    select_back(&mut s, 3);
    format(&mut s, f::FONT, f::SHOW_FONTS);
    s.until("the sizes are listed", |s| {
        s.h.query_by_role_and_label(Role::ListItem, "18").is_some()
    });
    let size = s.h.get_by_role_and_label(Role::ListItem, "18").rect();
    s.click_at(size.center(), NONE);
    s.settle();
    s.type_text("2");
    s.key(NONE, Key::Enter);
    let (text, runs) = styled_notes(&s, 1);
    assert_eq!(text, "one 2");
    assert_eq!(
        runs.first().and_then(|r| r.font_size),
        Some(18.0),
        "{runs:?}"
    );
    assert_eq!((runs[0].start, runs[0].length), (4, 1));
}

/// Show Colours, then a press in the corner of the picker where red is: the word selected is red
/// and the others keep their colour. The window alone, opened, colours nothing.
#[test]
fn a_colour_picked_in_its_window_colours_the_words_selected() {
    use strings::format as f;
    let mut s = Screen::workspace();
    // As in the app: the picker has a glyph the fonts here lack.
    s.h.ctx
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    notes_to_edit(&mut s, "one two", Vec::new());
    s.key(NONE, Key::End);
    select_back(&mut s, 3);
    format(&mut s, f::FONT, f::SHOW_COLOURS);
    s.settle();
    s.key(NONE, Key::Enter);
    let opened = styled_notes(&s, 1).1;
    assert!(opened.is_empty(), "opening it styles nothing: {opened:?}");
    notes_to_edit(&mut s, "one two", Vec::new());
    s.key(NONE, Key::End);
    select_back(&mut s, 3);
    let first = s.h.get_by_label("U8").rect();
    s.click_at(first.left_bottom() + egui::vec2(228.0, 38.0), NONE);
    s.settle();
    s.key(NONE, Key::Enter);
    let (text, runs) = styled_notes(&s, 1);
    assert_eq!((text.as_str(), runs.len()), ("one two", 1), "{runs:?}");
    assert_eq!((runs[0].start, runs[0].length), (4, 3));
    let colour = runs[0].colour.as_deref().expect("a colour");
    let [r, g, b] = openlab_core::parse_text_colour(colour).expect("one that is read");
    assert!(r > 200 && g < 40 && b < 40, "{colour}");
}

/// Notes another program may have written: about as long and in as many styles as they can be, in fonts
/// that do not exist and sizes from the least to the most, with control characters and words that
/// run both ways. They are drawn, styled whole and typed in.
#[test]
fn hostile_styled_notes_are_drawn_styled_and_typed_in() {
    use strings::format as f;
    let mut s = Screen::workspace();
    // As in the app, which draws a box for a glyph no font has.
    s.h.ctx
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let odd = "a\u{202e}\u{5d0}\u{1f469}\u{200d}\u{1f680}e\u{301}\u{7}\n";
    let text = odd.repeat(65_000 / odd.len());
    let each = 2 * u32::try_from(odd.encode_utf16().count()).unwrap();
    let runs: Vec<TextRun> = (0..1000)
        .map(|n| TextRun {
            start: n * each,
            length: each,
            font: (n % 3 == 0).then(|| format!("No Such Font {n}")),
            font_size: Some(if n % 2 == 0 { 1.0 } else { 1000.0 }),
            ..TextRun::default()
        })
        .collect();
    notes_to_edit(&mut s, &text, runs);
    assert_eq!(styled_notes(&s, 1).0.len(), text.len());
    s.key(CTRL, Key::A);
    format(&mut s, f::FONT, f::UNDERLINE);
    s.key(CTRL, Key::Minus);
    s.key(NONE, Key::ArrowRight);
    s.type_text("z");
    s.key(NONE, Key::Enter);
    let (now, runs) = styled_notes(&s, 1);
    assert_eq!(now.len(), text.len() + 1);
    assert!(now.ends_with('z'));
    assert!(runs.iter().all(|r| r.underline), "each part is underlined");
    let sizes: Vec<f64> = runs.iter().filter_map(|r| r.font_size).collect();
    assert!(sizes.contains(&1.0) && sizes.contains(&800.0));
}

/// Notes typed as a GO comes from elsewhere are all there, in their styles.
#[test]
fn styled_notes_typed_as_a_go_arrives_are_not_lost() {
    let mut s = Screen::workspace();
    notes_to_edit(&mut s, "red", vec![red(0, 3)]);
    s.key(NONE, Key::End);
    s.type_text("d");
    let list = s.window().list;
    let key = key_of(&s);
    let go = openlab_core::protocol::TransportAction::Go {
        list,
        audition: false,
    };
    s.h.state_mut().client.transport(key, go);
    s.until("the cue runs", |s| s.store().is_playing());
    s.type_text("er");
    s.key(NONE, Key::Enter);
    assert_eq!(styled_notes(&s, 1), ("redder".to_owned(), vec![red(0, 6)]));
}

/// Long notes are scrolled by their bar with the caret still in them, as a Mac text view's.
#[test]
fn the_scroll_bar_of_notes_typed_in_keeps_the_typing() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let notes = |s: &Screen| {
        let name = "Notes of the cue standing by";
        s.h.get_by_role_and_label(Role::TextInput, name).rect()
    };
    s.click("Notes of the cue standing by");
    for _ in 0..30 {
        s.key(Modifiers::SHIFT, Key::Enter);
    }
    let at = notes(&s);
    let bar = pos2(at.right() - 4.0, s.at("GO").center().y);
    s.drag(bar, bar - eframe::egui::vec2(0.0, 25.0));
    assert!(notes(&s).top() > at.top(), "scrolled");
    assert!(typing(&s));
}

/// A click, the text of another box, all in one late frame, go where they would have
/// gone one after the other.
#[test]
fn a_press_and_the_keys_after_it_in_one_frame_keep_their_order() {
    let mut s = with_effects(&["a"], 60.0);
    add_effect(&mut s, "Compressor and Limiter");
    leave_typed(&mut s, "Threshold", "-4");
    let ratio =
        s.h.get_by_role_and_label(Role::TextInput, "Ratio")
            .rect()
            .center();
    let mut late = vec![Event::Text("0".to_owned()), Event::PointerMoved(ratio)];
    late.extend([true, false].map(|pressed| Event::PointerButton {
        pos: ratio,
        button: eframe::egui::PointerButton::Primary,
        pressed,
        modifiers: NONE,
    }));
    late.push(Event::Text("7".to_owned()));
    s.h.input_mut().events.extend(late);
    for _ in 0..6 {
        s.frame();
    }
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "threshold"), -40.0);
    assert!(typing(&s));
    assert_eq!(box_shows(&s, "Ratio"), "7");
}

/// Where a filter's handle is drawn in the equaliser's graph.
fn handle(s: &Screen, filter: &str) -> eframe::egui::Pos2 {
    let graph =
        s.h.get_by_label("What the equaliser does to each frequency")
            .rect();
    let place = openlab_app::effects::place(number_of(s, 0, 0, &format!("{filter}.freq")));
    let gain = number_of(s, 0, 0, &format!("{filter}.gain"));
    pos2(
        graph.left() + graph.width() * place as f32,
        graph.center().y - graph.height() * (gain / 54.0) as f32,
    )
}

#[test]
fn an_equaliser_handle_keeps_its_grip_and_held_still_changes_nothing() {
    let mut s = with_effects(&["a"], 5.0);
    add_effect(&mut s, "Equaliser");
    let on = |s: &Screen| effects_of(s, 0)[0].param("band_2.on");
    // A filter that is off: a press alone does not switch it on.
    let off = on(&s);
    assert_eq!(off, Some(ParamValue::Switch(false)));
    let from = handle(&s, "band_2") + eframe::egui::vec2(5.0, 7.0);
    let freq = number_of(&s, 0, 0, "band_2.freq");
    move_to(&mut s, from);
    main_button(&mut s, from, true);
    for _ in 0..80 {
        s.frame();
    }
    s.settle();
    assert_eq!(on(&s), off);
    assert_eq!(number_of(&s, 0, 0, "band_2.freq"), freq);
    // Sideways: only its frequency moves, by as much as the pointer did.
    let wide =
        s.h.get_by_label("What the equaliser does to each frequency")
            .rect()
            .width();
    move_to(&mut s, from + eframe::egui::vec2(12.0, 0.0));
    s.settle();
    assert_eq!(on(&s), Some(ParamValue::Switch(true)));
    assert_eq!(number_of(&s, 0, 0, "band_2.gain"), 0.0);
    let place = |f: f64| openlab_app::effects::place(f) * f64::from(wide);
    let moved = place(number_of(&s, 0, 0, "band_2.freq")) - place(freq);
    assert!((moved - 12.0).abs() < 1.0, "{moved}");
    // Undone while it is held, it stays undone until the pointer moves again.
    s.key(CTRL, Key::Z);
    for _ in 0..5 {
        s.frame();
    }
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "band_2.freq"), freq);
    main_button(&mut s, from, false);
    s.settle();
}

#[test]
fn an_undo_while_a_slider_is_held_stays_until_the_pointer_moves() {
    let mut s = with_effects(&["a"], 5.0);
    add_effect(&mut s, "Reverb");
    let was = number_of(&s, 0, 0, "mix");
    let from = s.h.get_by_label("Mix, slider").rect().center();
    move_to(&mut s, from);
    main_button(&mut s, from, true);
    move_to(&mut s, from + eframe::egui::vec2(40.0, 0.0));
    s.settle();
    let held = number_of(&s, 0, 0, "mix");
    assert_ne!(held, was);
    s.key(CTRL, Key::Z);
    for _ in 0..5 {
        s.frame();
    }
    s.settle();
    assert_eq!(number_of(&s, 0, 0, "mix"), was);
    move_to(&mut s, from + eframe::egui::vec2(41.0, 0.0));
    s.settle();
    assert!(number_of(&s, 0, 0, "mix") >= held);
    main_button(&mut s, from, false);
}

#[test]
fn a_fades_effect_window_closes_when_its_target_loses_the_effect() {
    let mut s = with_effects(&["a"], 60.0);
    s.click("Fade");
    s.settle();
    choose(&mut s, 0);
    add_effect(&mut s, "Equaliser");
    close_effect(&mut s, "Equaliser");
    choose(&mut s, 1);
    audio_fx(&mut s);
    let tick = s.h.get_by_role_and_label(Role::CheckBox, "Equaliser on");
    let tick = tick.rect().center();
    s.click_at(tick, NONE);
    s.settle();
    s.click("Open Equaliser");
    s.settle();
    assert!(window_open(&s, "Equaliser"));
    let id = effects_of(&s, 0)[0].id;
    s.edit(openlab_app::cues::set(
        cue_at(&s, 0),
        openlab_core::CueProperty::EditEffects {
            list: openlab_core::Medium::Sound,
            edit: openlab_core::EffectEdit::Remove { id },
        },
    ));
    s.settle();
    assert!(effects_of(&s, 0).is_empty());
    assert!(!window_open(&s, "Equaliser"));
}

/// Only an Audio or a Video cue plays at a rate, so a Fade aimed at none has no rate to set.
#[test]
fn a_fade_with_no_target_has_no_rate_box() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, "Fade");
    s.settle();
    audio_fx(&mut s);
    assert!(s.shows(openlab_app::strings::effects::TAKE));
    assert!(!s.shows(strings::FADE_RATE));
}

/// Esc in the notes beside GO panics and keeps what was typed there, as the macOS app's does.
#[test]
fn escape_in_the_notes_beside_go_keeps_them_and_panics() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.key(NONE, Key::Space);
    s.until("it plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    s.click("Notes of the cue standing by");
    s.type_text("lights first");
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    s.settle();
    assert_eq!(s.store().cue(cue_id(2)).unwrap().notes, "lights first");
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Idle);
}

// Network cues' fades

/// A workspace with a destination that sends to the returned socket, and a Network cue on it
/// with its Settings tab open.
fn network_cue() -> (Screen, std::net::UdpSocket) {
    let mut s = Screen::workspace();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_millis(20)))
        .unwrap();
    let patch = openlab_core::NetworkPatch {
        id: openlab_core::NetworkPatchId(cue_id(900).0),
        name: "Rig".into(),
        host: "127.0.0.1".into(),
        port: socket.local_addr().unwrap().port(),
        protocol: openlab_core::NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    };
    s.edit(Command::AddNetworkPatch { index: 0, patch });
    s.menu(strings::menu::CUES, "Network");
    tab(&mut s, "Settings");
    choose_in(&mut s, strings::DESTINATION, &["Rig"]);
    (s, socket)
}

/// Gives the cue `message`, `seconds` and the fade `title`, sent ten times a second.
fn make_fade(s: &mut Screen, message: &str, title: &str, seconds: &str) {
    type_in(s, strings::MESSAGE, message);
    type_in(s, strings::DURATION, seconds);
    choose_in(s, strings::NET_RATE, &["10 fps"]);
    choose_in(s, strings::NET_FADE, &[title]);
}

fn network(s: &Screen) -> &openlab_core::NetworkSend {
    let id = s.window().selection.one().expect("one cue is selected");
    match &s.store().cue(id).unwrap().kind {
        CueKind::Network { send, .. } => send,
        _ => panic!("not a network cue"),
    }
}

fn selected_broken(s: &Screen) -> bool {
    let id = s.window().selection.one().unwrap();
    s.store().state(id).state == WireCueState::Broken
}

/// The numbers of one OSC message, as floats and whole numbers were sent.
fn arguments(packet: &[u8]) -> Vec<String> {
    let text_end = |from: usize| from + packet[from..].iter().position(|b| *b == 0).unwrap();
    let past = |end: usize| (end / 4 + 1) * 4;
    let tags_at = past(text_end(0));
    let tags_end = text_end(tags_at);
    let address = String::from_utf8_lossy(&packet[..text_end(0)]).into_owned();
    let mut at = past(tags_end);
    let mut out = vec![address];
    for tag in &packet[tags_at + 1..tags_end] {
        let four: [u8; 4] = packet[at..at + 4].try_into().unwrap();
        out.push(match tag {
            b'f' => format!("f:{:.3}", f32::from_be_bytes(four)),
            b'i' => format!("i:{}", i32::from_be_bytes(four)),
            other => panic!("an argument of type {other}"),
        });
        at += 4;
    }
    out
}

fn received(socket: &std::net::UdpSocket) -> Vec<String> {
    let mut got = Vec::new();
    let mut buffer = [0; 1024];
    while let Ok(n) = socket.recv(&mut buffer) {
        got.push(arguments(&buffer[..n]).join(" "));
    }
    got
}

/// Fires the standing-by cue (the selected one) and gives back all it sends over its second.
fn fire(s: &mut Screen, socket: &std::net::UdpSocket) -> Vec<String> {
    let id = s.window().selection.one().unwrap();
    received(socket);
    let list = s.window().list;
    let key = s.window().key;
    let action = openlab_core::protocol::TransportAction::SetPlayhead {
        list,
        cue: Some(id),
    };
    s.h.state_mut().client.transport(key, action);
    s.settle();
    s.key(NONE, Key::Space);
    let mut got = Vec::new();
    for _ in 0..15 {
        s.advance(0.1);
        got.extend(received(socket));
    }
    let title = s.row_names()[0].clone();
    s.click_at(s.row(&title).center(), NONE);
    s.settle();
    got
}

fn graph(s: &Screen) -> Rect {
    s.h.get_by_role_and_label(Role::Image, strings::NET_GRAPH)
        .rect()
}

fn graph_at(s: &Screen, t: f32, v: f32) -> egui::Pos2 {
    let g = graph(s);
    pos2(g.left() + g.width() * t, g.bottom() - g.height() * v)
}

fn says(s: &Screen, words: &str) -> bool {
    s.drawn().iter().any(|(w, _)| w == words)
}

/// A 1D fade From 0 To 1 sends floats that rise evenly to To; whole numbers sends whole ones.
#[test]
fn a_1d_network_fade_sends_evenly_rising_values_and_whole_numbers_when_chosen() {
    let (mut s, socket) = network_cue();
    assert_eq!(
        numbers_offered(&mut s, strings::NET_RATE),
        Vec::<u16>::new()
    );
    make_fade(&mut s, "/x #v#", "1D fade", "1");
    assert_eq!(field_text(&s, strings::NET_FROM), "0");
    assert_eq!(field_text(&s, strings::NET_TO), "1");
    let sent = fire(&mut s, &socket);
    let want: Vec<String> = (0..=10)
        .map(|i| format!("/x f:{:.3}", f64::from(i) / 10.0))
        .collect();
    assert_eq!(sent, want);
    choose_in(&mut s, strings::NET_NUMBERS, &["whole numbers"]);
    type_in(&mut s, strings::NET_TO, "5");
    let sent = fire(&mut s, &socket);
    assert_eq!(sent.first().map(String::as_str), Some("/x i:0"));
    assert_eq!(sent.last().map(String::as_str), Some("/x i:5"));
}

/// A custom curve takes a dragged point as one undo step, says the value at its time, Delete
/// removes the point (not the cue), and Straight line and Remove points take them away.
#[test]
fn a_network_fades_curve_is_drawn_with_undo_steps_of_its_own() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "10");
    let at = graph_at(&s, 0.3, 0.9);
    s.click_at(at, NONE);
    s.settle();
    assert!(network(&s).fade_curve.points.is_empty(), "a straight line");
    choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
    let (from, to) = (graph_at(&s, 0.5, 0.5), graph_at(&s, 0.5, 0.75));
    s.drag(from, to);
    let points = network(&s).fade_curve.points.clone();
    assert_eq!(points.len(), 1);
    assert!((points[0].v - 0.75).abs() < 0.02, "{points:?}");
    assert!(
        s.drawn().iter().any(|(w, _)| w.ends_with(" at 00:05.00")),
        "{:?}",
        s.drawn_words()
    );
    let at = graph_at(&s, 0.8, 0.2);
    s.click_at(at, NONE);
    s.settle();
    assert_eq!(network(&s).fade_curve.points.len(), 2);
    let rows = s.row_names().len();
    s.key(NONE, Key::Delete);
    assert_eq!(network(&s).fade_curve.points.len(), 1);
    assert_eq!(s.row_names().len(), rows, "the cue stays");
    for count in [2, 1, 0] {
        s.key(CTRL, Key::Z);
        assert_eq!(network(&s).fade_curve.points.len(), count);
    }
    s.key(CTRL, Key::Y);
    assert_eq!(network(&s).fade_curve.points.len(), 1);
    choose_in(&mut s, strings::NET_SHAPE, &["Remove points"]);
    assert!(network(&s).fade_curve.points.is_empty());
    s.key(CTRL, Key::Z);
    type_in(&mut s, strings::NET_TO, "100");
    assert!(network(&s).fade_curve.points.is_empty(), "a new end");
    choose_in(&mut s, strings::NET_SHAPE, &["Straight line"]);
    assert_eq!(network(&s).fade_curve.kind, openlab_core::CurveType::Linear);
}

/// A message with no place for the value is said at the foot and the cue is broken; a From or To
/// that is no number is refused and said; a billion is shown whole.
#[test]
fn a_network_fade_with_no_place_for_its_value_or_a_bad_number_says_so() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x 1", "1D fade", "1");
    assert!(selected_broken(&s));
    assert!(says(&s, strings::NET_HINT_1D));
    for (text, why) in [
        ("ten", strings::NET_BAD_VALUE),
        ("", strings::NET_BAD_VALUE),
        ("2e9", strings::NET_BAD_VALUE),
        ("0,5", strings::NET_DECIMAL_COMMA),
    ] {
        for name in [strings::NET_FROM, strings::NET_TO] {
            let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
            s.click_at(at.center(), NONE);
            s.key(CTRL, Key::A);
            if text.is_empty() {
                s.key(NONE, Key::Backspace);
            } else {
                s.type_text(text);
            }
            s.key(NONE, Key::Enter);
            assert!(s.shows(why), "{text:?}");
        }
    }
    assert_eq!((network(&s).fade_from, network(&s).fade_to), (0.0, 1.0));
    type_in(&mut s, strings::NET_TO, "1000000000");
    assert!(says(&s, "1000000000"), "{:?}", s.drawn_words());
    type_in(&mut s, strings::MESSAGE, "/x #v#");
    assert!(!selected_broken(&s));
}

/// A path drawn on the tab is what GO sends, both values together; until then the cue is broken.
#[test]
fn a_2d_network_fade_is_drawn_on_its_canvas_and_sent() {
    let (mut s, socket) = network_cue();
    make_fade(&mut s, "/x #x# #y#", "2D fade", "1");
    assert!(selected_broken(&s));
    assert!(says(&s, strings::NET_HINT_2D));
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, strings::PATH_MERGE)
            .is_none()
    );
    s.click(strings::PATH_DRAW);
    let canvas =
        s.h.get_by_role_and_label(Role::Image, strings::PATH_CANVAS)
            .rect();
    for (x, y) in [(0.4, 0.6), (0.5, 0.3)] {
        s.click_at(canvas.min + canvas.size() * egui::vec2(x, y), NONE);
        s.settle();
    }
    let end = canvas.min + canvas.size() * egui::vec2(0.6, 0.6);
    s.double_click_at(end);
    s.settle();
    let points = network(&s).path.points.clone();
    assert_eq!(points.len(), 3);
    assert!(!selected_broken(&s));
    let sent = fire(&mut s, &socket);
    assert_eq!(sent.len(), 11, "{sent:?}");
    let ends = [(0, points[0]), (10, points[2])];
    for (i, p) in ends {
        let want = format!("/x f:{:.3} f:{:.3}", p.x, p.y);
        assert_eq!(sent[i], want);
    }
    s.key(CTRL, Key::Z);
    assert_eq!(network(&s).path.points.len(), 2, "a point is a step");

    // With the preview off a point moved is not sent; on, it is sent as it moves.
    assert!(!s.store().document.live_fade_preview);
    received(&socket);
    s.click(strings::PATH_SELECT);
    s.click_at(canvas.min + canvas.size() * egui::vec2(0.4, 0.6), NONE);
    s.key(NONE, Key::ArrowUp);
    s.advance(0.2);
    assert_eq!(received(&socket), Vec::<String>::new());
    s.click(strings::PREVIEW);
    s.until("preview on", |s| s.store().document.live_fade_preview);
    s.click_at(canvas.min + canvas.size() * egui::vec2(0.5, 0.3), NONE);
    s.key(NONE, Key::ArrowUp);
    s.advance(0.2);
    assert!(!received(&socket).is_empty());
}

/// A value typed in a path's box and not left is kept by Show Mode; a refused one is said and
/// Show Mode stays off.
#[test]
fn a_typed_path_box_of_a_network_fade_is_kept_or_refused_before_show_mode() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #x# #y#", "2D fade", "1");
    let type_only = |s: &mut Screen, text: &str| {
        let at =
            s.h.get_by_role_and_label(Role::TextInput, strings::PATH_WIDTH);
        let at = at.rect().center();
        s.click_at(at, NONE);
        s.key(CTRL, Key::A);
        s.type_text(text);
    };
    let show_mode = |s: &mut Screen| {
        let chord = Modifiers {
            shift: true,
            ..CTRL
        };
        s.key(chord, Key::CloseBracket);
    };
    type_only(&mut s, "wide");
    show_mode(&mut s);
    assert!(!s.store().document.show_mode, "it stays in Edit Mode");
    assert!(s.shows(strings::PATH_BAD_SIZE));
    type_only(&mut s, "250");
    show_mode(&mut s);
    s.until("Show Mode", |s| s.store().document.show_mode);
    assert_eq!(network(&s).path.width, 250.0);
}

/// A drag of a curve point cut off by Show Mode, by another tab or by GO moving the selection
/// writes into no other cue and leaves nothing held.
#[test]
fn a_cut_off_curve_drag_never_writes_into_another_cue() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "1");
    choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
    let first = s.window().selection.one().unwrap();
    s.menu(strings::menu::CUES, "Network");
    tab(&mut s, "Settings");
    make_fade(&mut s, "/y #v#", "1D fade", "1");
    choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
    let second = s.window().selection.one().unwrap();
    let points = |s: &Screen, id: CueId| match &s.store().cue(id).unwrap().kind {
        CueKind::Network { send, .. } => send.fade_curve.points.clone(),
        _ => panic!("not a network cue"),
    };
    let rows = s.row_names();
    let row = |s: &Screen, at: usize| s.row(&rows[at]).center();
    let to_first = row(&s, 0);
    s.click_at(to_first, NONE);
    s.settle();
    assert_eq!(s.window().selection.one(), Some(first));
    tab(&mut s, "Settings");

    // GO while a point is held: the selection stays for the drag, which stays with its cue.
    let from = graph_at(&s, 0.4, 0.5);
    s.h.drag_at(from);
    s.frame();
    s.h.hover_at(graph_at(&s, 0.4, 0.7));
    s.frame();
    s.key(NONE, Key::Space);
    assert_eq!(s.window().selection.one(), Some(first));
    s.h.hover_at(graph_at(&s, 0.4, 0.9));
    s.frame();
    s.h.drop_at(graph_at(&s, 0.4, 0.9));
    s.frame();
    s.settle();
    assert_eq!(points(&s, second), vec![], "the other cue is untouched");
    assert_eq!(points(&s, first).len(), 1);
    assert!((points(&s, first)[0].v - 0.9).abs() < 0.02);
    s.click_at(row(&s, 1), NONE);
    s.settle();
    tab(&mut s, "Settings");

    // Show Mode comes on mid-drag and the release never comes.
    let at = graph_at(&s, 0.6, 0.5);
    s.h.drag_at(at);
    s.frame();
    let key = s.window().key;
    s.h.state_mut()
        .client
        .tell(key, Request::SetShowMode { on: true });
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.h.state_mut()
        .client
        .tell(key, Request::SetShowMode { on: false });
    s.until("Edit Mode", |s| !s.store().document.show_mode);
    s.h.drop_at(at);
    s.frame();
    s.settle();
    let held = points(&s, second);
    s.h.hover_at(graph_at(&s, 0.9, 0.1));
    s.frame();
    s.settle();
    assert_eq!(points(&s, second), held);

    // Another tab mid-drag: back on the tab the graph shows the cue's own curve.
    s.click_at(to_first, NONE);
    s.settle();
    tab(&mut s, "Settings");
    let before = points(&s, first);
    let at = graph_at(&s, 0.8, 0.3);
    s.h.drag_at(at);
    s.frame();
    s.click_at(row(&s, 1), NONE);
    s.settle();
    tab(&mut s, "Settings");
    let others = points(&s, second);
    s.click_at(graph_at(&s, 0.2, 0.2), NONE);
    s.settle();
    assert_eq!(points(&s, second).len(), others.len() + 1);
    assert!(points(&s, first).len() <= before.len() + 1);
}

/// Several cues: where their curves or paths differ a line says so, and an edit goes to each in
/// one undo step.
#[test]
fn several_network_fades_are_edited_together_or_say_they_differ() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "1");
    choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
    s.click_at(graph_at(&s, 0.5, 0.8), NONE);
    s.settle();
    s.menu(strings::menu::CUES, "Network");
    tab(&mut s, "Settings");
    make_fade(&mut s, "/x #v#", "1D fade", "1");
    let first = s.row_names()[0].clone();
    let at = s.row(&first).center();
    s.click_at(at, CTRL);
    s.settle();
    tab(&mut s, "Settings");
    assert!(
        says(&s, strings::NET_CURVES_DIFFER),
        "{:?}",
        s.drawn_words()
    );
    choose_in(&mut s, strings::NET_SHAPE, &["Straight line"]);
    assert!(!says(&s, strings::NET_CURVES_DIFFER));
    s.key(CTRL, Key::Z);
    assert!(says(&s, strings::NET_CURVES_DIFFER), "one step");
    choose_in(&mut s, strings::NET_FADE, &["2D fade"]);
    assert!(
        s.h.query_by_role_and_label(Role::Image, strings::PATH_CANVAS)
            .is_some()
    );
    s.click(strings::PATH_CIRCLE);
    let canvas =
        s.h.get_by_role_and_label(Role::Image, strings::PATH_CANVAS)
            .rect();
    s.drag(canvas.center(), canvas.center() + egui::vec2(40.0, 0.0));
    let paths: Vec<usize> = s.store().workspace().cue_lists[0]
        .cues
        .iter()
        .filter_map(|c| match &c.kind {
            CueKind::Network { send, .. } => Some(send.path.points.len()),
            _ => None,
        })
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(paths[0] > 2 && paths[0] == paths[1], "{paths:?}");
}

/// The tab's pieces stay inside the least window, whatever the fade.
#[test]
fn the_network_fade_tab_fits_the_least_window() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "1");
    s.h.set_size(egui::vec2(800.0, 545.0));
    s.settle();
    for (title, drawn) in [
        ("1D fade", vec![(Role::TextInput, strings::NET_TO)]),
        (
            "2D fade",
            vec![
                (Role::TextInput, strings::PATH_WIDTH),
                (Role::Button, strings::PREVIEW),
            ],
        ),
    ] {
        choose_in(&mut s, strings::NET_FADE, &[title]);
        let send =
            s.h.get_by_role_and_label(Role::Button, strings::SEND)
                .rect();
        assert!(send.right() <= 800.0, "{send:?}");
        let row = [
            strings::DESTINATION,
            strings::NET_FADE,
            strings::NET_RATE,
            strings::NET_NUMBERS,
        ]
        .map(|n| s.h.get_by_role_and_label(Role::ComboBox, n).rect());
        let duration =
            s.h.get_by_role_and_label(Role::TextInput, strings::DURATION)
                .rect();
        for pair in row.windows(2) {
            assert!(pair[0].right() <= pair[1].left(), "{pair:?}");
        }
        assert!(row[3].right() < duration.left(), "{row:?} {duration:?}");
        for (role, name) in drawn {
            let at = s.h.get_by_role_and_label(role, name).rect();
            assert!(at.right() <= 800.0 && at.left() > 500.0, "{name}: {at:?}");
        }
    }
}

/// Where the path box's corner is written, which shows how far the canvas is zoomed and panned.
fn corner(s: &Screen) -> egui::Pos2 {
    let drawn = s.drawn();
    let found = drawn.iter().find(|(w, _)| w == "(50.0, 50.0)");
    found
        .unwrap_or_else(|| panic!("no corner: {:?}", s.drawn_words()))
        .1
        .min
}

fn path_canvas(s: &Screen) -> Rect {
    s.h.get_by_role_and_label(Role::Image, strings::PATH_CANVAS)
        .rect()
}

/// Draws a path of two points on a new 2D fade cue and leaves the draw tool.
fn draw_two(s: &mut Screen) {
    make_fade(s, "/x #x# #y#", "2D fade", "1");
    s.click(strings::PATH_DRAW);
    let canvas = path_canvas(s);
    s.click_at(canvas.min + canvas.size() * egui::vec2(0.45, 0.5), NONE);
    s.settle();
    s.double_click_at(canvas.min + canvas.size() * egui::vec2(0.55, 0.5));
    s.settle();
    s.click(strings::PATH_SELECT);
}

fn choose_all_points(s: &mut Screen) {
    s.click_at(path_canvas(s).center(), NONE);
    s.settle();
    // The harness's typing leaves its Ctrl+A down, so the first here may only let it go.
    s.key(CTRL, Key::A);
    s.key(CTRL, Key::A);
    s.settle();
}

/// Chooses the first cue again, which GO left.
fn reselect(s: &mut Screen) {
    let first = s.row_names()[0].clone();
    s.click_at(s.row(&first).center(), NONE);
    s.settle();
    tab(s, "Settings");
}

/// Return in a path's box keeps the number and gives the keys back: Space is GO.
#[test]
fn return_in_a_path_box_keeps_the_number_and_gives_the_keys_back() {
    let (mut s, socket) = network_cue();
    draw_two(&mut s);
    for name in [strings::PATH_WIDTH, strings::PATH_HEIGHT] {
        type_in(&mut s, name, "250");
        received(&socket);
        s.key(NONE, Key::Space);
        s.advance(0.3);
        assert!(!received(&socket).is_empty(), "{name}: GO fired");
        s.advance(2.0);
        reselect(&mut s);
        assert_eq!(field_text(&s, name), "250", "{name}");
    }
    choose_all_points(&mut s);
    for name in [strings::PATH_POINT_X, strings::PATH_POINT_Y] {
        choose_all_points(&mut s);
        type_in(&mut s, name, "7");
        received(&socket);
        s.key(NONE, Key::Space);
        s.advance(0.3);
        assert!(!received(&socket).is_empty(), "{name}: GO fired");
        s.advance(2.0);
        reselect(&mut s);
    }
}

/// A pinch and Ctrl with the wheel zoom the canvas; the zoom stays for the cue and is not carried
/// to another, which opens showing its whole path.
#[test]
fn a_path_canvas_zooms_by_pinch_and_opens_showing_its_own_whole_path() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #x# #y#", "2D fade", "1");
    let fitted = corner(&s);
    let at = path_canvas(&s).center();
    s.h.hover_at(at);
    s.frame();
    s.h.event(Event::Zoom(1.5));
    s.frame();
    s.settle();
    let pinched = corner(&s);
    assert!(pinched.x > fitted.x + 5.0, "{pinched:?} {fitted:?}");
    s.h.event_modifiers(
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, -3.0),
            phase: egui::TouchPhase::Move,
            modifiers: CTRL,
        },
        CTRL,
    );
    for _ in 0..30 {
        s.frame();
    }
    let wheeled = corner(&s);
    assert!(wheeled.x < pinched.x - 1.0, "{wheeled:?} {pinched:?}");
    tab(&mut s, "Basics");
    tab(&mut s, "Settings");
    assert_eq!(corner(&s), wheeled, "the same cue keeps its view");

    s.menu(strings::menu::CUES, "Network");
    tab(&mut s, "Settings");
    draw_two(&mut s);
    assert!((corner(&s).x - fitted.x).abs() < 1.0, "not carried over");
    // A point far outside the box.
    let canvas = path_canvas(&s);
    s.click_at(canvas.min + canvas.size() * egui::vec2(0.55, 0.5), NONE);
    s.settle();
    type_in(&mut s, strings::PATH_POINT_X, "600");
    let rows = s.row_names();
    for title in [&rows[0], &rows[1]] {
        s.click_at(s.row(title).center(), NONE);
        s.settle();
    }
    let middle = path_canvas(&s).center().x;
    assert!(
        corner(&s).x - middle < (fitted.x - middle) / 2.0,
        "zoomed out to show the far point"
    );
}

/// The pointer's coordinates stand clear of the chosen points' X and Y boxes.
#[test]
fn the_pointers_coordinates_never_cover_the_point_boxes() {
    let (mut s, _socket) = network_cue();
    draw_two(&mut s);
    choose_all_points(&mut s);
    let boxes = [strings::PATH_POINT_X, strings::PATH_POINT_Y]
        .map(|n| s.h.get_by_role_and_label(Role::TextInput, n).rect());
    let over = boxes[0].union(boxes[1]);
    for at in [over.center(), over.left_top() + egui::vec2(-10.0, 4.0)] {
        s.h.hover_at(at);
        s.frame();
        s.frame();
        let mut told = 0;
        for (words, label) in s.drawn() {
            if words.starts_with('(') && words.contains(", ") {
                told += 1;
                assert!(!label.intersects(over), "{words} {label:?} {over:?}");
            }
        }
        assert!(told > 0);
    }
}

/// The 1D graph's ruler gives no times without a duration, or when the cues' durations differ.
#[test]
fn a_network_curves_ruler_has_no_times_without_one_duration() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "10");
    assert!(says(&s, "5.0"), "{:?}", s.drawn_words());
    type_in(&mut s, strings::DURATION, "0");
    assert!(!says(&s, "0.0"), "{:?}", s.drawn_words());
    type_in(&mut s, strings::DURATION, "10");
    s.menu(strings::menu::CUES, "Network");
    tab(&mut s, "Settings");
    make_fade(&mut s, "/x #v#", "1D fade", "4");
    let first = s.row_names()[0].clone();
    let at = s.row(&first).center();
    s.click_at(at, CTRL);
    s.settle();
    tab(&mut s, "Settings");
    assert!(
        s.h.query_by_role_and_label(Role::Image, strings::NET_GRAPH)
            .is_some()
    );
    assert!(!says(&s, "0.0"), "{:?}", s.drawn_words());
}

/// Opens the pop-up named `name` and closes it with Escape.
fn open_and_close(s: &mut Screen, name: &str) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, name).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    s.key(NONE, Key::Escape);
    s.settle();
}

/// A point of a Network fade's curve or path keeps the keys over a menu opened and closed:
/// Delete takes the point, not the cue. A press in the list takes the choice away with the keys.
#[test]
fn a_chosen_point_keeps_delete_over_a_menu_on_a_network_fade() {
    let (mut s, _socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "10");
    choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
    s.click_at(graph_at(&s, 0.5, 0.8), NONE);
    s.settle();
    let rows = s.row_names().len();
    open_and_close(&mut s, strings::NET_SHAPE);
    s.key(NONE, Key::Delete);
    assert_eq!(s.row_names().len(), rows, "the cue stays");
    assert!(network(&s).fade_curve.points.is_empty());

    make_fade(&mut s, "/x #x# #y#", "2D fade", "1");
    draw_two(&mut s);
    choose_all_points(&mut s);
    open_and_close(&mut s, strings::NET_RATE);
    s.key(NONE, Key::Delete);
    assert_eq!(s.row_names().len(), rows, "the cue stays");
    assert!(network(&s).path.points.is_empty());
}

/// The continue cell opens the three modes at a click, the cue's ticked, and the one chosen is
/// its mode, in one undo step; in Show Mode the cell opens nothing.
#[test]
fn the_continue_cell_opens_a_menu_of_the_modes() {
    use openlab_core::ContinueMode;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let title = "1 \u{b7} cue 1";
    let mode = |s: &Screen| s.store().cue(cue_id(1)).unwrap().continue_mode;
    let cell = |s: &Screen| {
        let row = s.row(title);
        pos2(row.right() - 27.0, row.center().y)
    };
    let follow = strings::continue_mode(ContinueMode::AutoFollow);
    let offered = |s: &Screen| s.h.query_by_label(follow).is_some();
    s.click_at(cell(&s), NONE);
    s.settle();
    assert_eq!(mode(&s), ContinueMode::DoNotContinue, "nothing chosen yet");
    let still = strings::continue_mode(ContinueMode::DoNotContinue);
    let ticked = s.h.get_by_label(still).accesskit_node().toggled();
    assert_eq!(ticked, Some(eframe::egui::accesskit::Toggled::True));
    s.click(follow);
    s.settle();
    assert_eq!(mode(&s), ContinueMode::AutoFollow);
    assert!(!offered(&s), "the menu closes");
    s.key(CTRL, Key::Z);
    assert_eq!(mode(&s), ContinueMode::DoNotContinue);
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.settle();
    s.click_at(cell(&s), NONE);
    s.settle();
    assert!(!offered(&s));
}

/// Where the toolbar's button of a type is.
fn button(s: &Screen, kind: &str) -> eframe::egui::Pos2 {
    all_at(s, strings::kind(kind))[0].center()
}

/// The names of the shown list's cues' types and their depths, top to bottom.
fn kinds_shown(s: &Screen) -> Vec<(&'static str, u16)> {
    let rows = s.window().rows.all().iter();
    rows.map(|r| {
        let cue = s.store().cue(r.cue).unwrap();
        let kind = match cue.kind {
            openlab_core::CueKind::Memo => "memo",
            openlab_core::CueKind::Wait { .. } => "wait",
            openlab_core::CueKind::Group { .. } => "group",
            openlab_core::CueKind::Audio { .. } => "audio",
            _ => "other",
        };
        (kind, r.depth)
    })
    .collect()
}

/// A cue type dragged from the toolbar lands between the rows where it is let go, after the last
/// below them, and in a group dropped on it; one undo takes it back. A click still adds one.
#[test]
fn a_cue_type_is_dragged_from_the_toolbar_into_the_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let row = |n: usize| format!("{n} \u{b7} cue {n}");
    let above = s.row(&row(2)).center_top() + eframe::egui::vec2(0.0, 2.0);
    s.drag(button(&s, "memo"), above);
    s.until("the memo", |s| s.window().rows.all().len() == 3);
    assert_eq!(kinds_shown(&s), [("wait", 0), ("memo", 0), ("wait", 0)]);
    assert_eq!(s.selected().len(), 1, "the new cue is chosen");
    s.key(CTRL, Key::Z);
    assert_eq!(kinds_shown(&s), [("wait", 0), ("wait", 0)]);

    // Below the last row: at the end.
    let below = s.row(&row(2)).center_bottom() + eframe::egui::vec2(0.0, 60.0);
    s.drag(button(&s, "memo"), below);
    s.until("the memo", |s| s.window().rows.all().len() == 3);
    assert_eq!(kinds_shown(&s)[2], ("memo", 0));
    s.key(CTRL, Key::Z);

    // Into a group, dropped on its row.
    s.drag(button(&s, "group"), below);
    s.until("the group", |s| s.window().rows.all().len() == 3);
    let group = s.selected()[0].clone();
    let into = s.row(&group).center();
    s.drag(button(&s, "memo"), into);
    s.until("the memo", |s| s.window().rows.all().len() == 4);
    assert_eq!(kinds_shown(&s)[3], ("memo", 1));

    // A click that does not move is still a click.
    let bar = button(&s, "memo").y;
    let wait = all_at(&s, strings::kind("wait"));
    let wait = wait.iter().map(|r| r.center()).find(|p| p.y == bar);
    s.click_at(wait.unwrap(), NONE);
    s.until("the wait", |s| s.window().rows.all().len() == 5);
}

/// A drag ends with nothing made: with Esc, let go outside the list, and in Show Mode none
/// begins.
#[test]
fn a_dragged_cue_type_is_dropped_nowhere() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let row = s.row("1 \u{b7} cue 1").center();
    let from = button(&s, "memo");
    s.drag(from, from + eframe::egui::vec2(0.0, -40.0));
    assert_eq!(kinds_shown(&s), [("wait", 0)]);
    // Esc, the button still held.
    s.h.event(eframe::egui::Event::PointerMoved(from));
    s.h.drag_at(from);
    s.frame();
    s.h.hover_at(row);
    s.frame();
    assert_eq!(
        s.window().new_drag,
        Some(openlab_app::ui::carry::Cargo::Kind("memo"))
    );
    s.key(NONE, Key::Escape);
    assert_eq!(s.window().new_drag, None);
    s.h.drop_at(row);
    s.frame();
    s.settle();
    assert_eq!(kinds_shown(&s), [("wait", 0)]);
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.drag(from, row);
    assert_eq!(kinds_shown(&s), [("wait", 0)]);
}

const ALT: Modifiers = Modifiers::ALT;

fn carry(s: &mut Screen, from: egui::Pos2, to: egui::Pos2, held: bool) {
    s.carry(from, to, if held { ALT } else { NONE });
}

fn let_go(s: &mut Screen, at: egui::Pos2, held: bool) {
    s.let_go(at, if held { ALT } else { NONE });
}

fn alt_drag(s: &mut Screen, from: egui::Pos2, to: egui::Pos2) {
    carry(s, from, to, true);
    let_go(s, to, true);
}

/// Alt goes down or comes up while the button is held.
fn alt(s: &mut Screen, held: bool) {
    s.hold_keys(if held { ALT } else { NONE });
}

fn copy_badge(s: &Screen) -> bool {
    s.h.output().platform_output.cursor_icon == egui::CursorIcon::Copy
}

/// The names of the rows with their depths, top to bottom.
fn names_shown(s: &Screen) -> Vec<(String, u16)> {
    let rows = s.window().rows.all().iter();
    rows.map(|r| (s.store().cue(r.cue).unwrap().name.clone(), r.depth))
        .collect()
}

fn named(want: &[(&str, u16)]) -> Vec<(String, u16)> {
    want.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect()
}

fn numbered(n: usize) -> String {
    format!("{n} \u{b7} cue {n}")
}

/// Picks up what is at `from` with Alt held and holds it near the list's lower edge, over the last
/// rows in view, until the list has scrolled to its end.
fn carry_to_the_end(s: &mut Screen, from: egui::Pos2) {
    let lowest = s.window().rows.all().iter().rev();
    let lowest = lowest
        .filter_map(|r| {
            let cue = s.store().cue(r.cue).unwrap();
            s.row_drawn(&openlab_app::cues::title(s.store(), cue))
        })
        .next()
        .expect("a row in view");
    carry(s, from, lowest.center_top(), true);
    let (mut edge, scrolled) = (lowest.center_top(), s.window().scrolled);
    while s.window().scrolled == scrolled {
        edge.y -= 8.0;
        assert!(edge.y > from.y, "the list scrolls near its edge");
        for _ in 0..5 {
            s.point(edge);
        }
    }
    let mut was = -1.0;
    while s.window().scrolled > was {
        was = s.window().scrolled;
        for _ in 0..20 {
            s.point(edge);
        }
    }
}

/// Just above the lower edge of a row, and just below its upper one.
fn below(s: &Screen, title: &str) -> egui::Pos2 {
    s.row(title).center_bottom() - egui::vec2(0.0, 2.0)
}

fn above(s: &Screen, title: &str) -> egui::Pos2 {
    s.row(title).center_top() + egui::vec2(0.0, 2.0)
}

/// C1: a playing cue dropped with Alt held stays and plays on; its copy, idle and with no number,
/// is where it was let go and is chosen. One undo takes it out, and it is saved with the show.
#[test]
fn option_drop_leaves_a_copy() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0; 5]);
    s.click_at(s.row(&numbered(2)).center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    let second = cue_id(2);
    s.until("cue 2 plays", |s| {
        s.store().state(second).state == WireCueState::Running
    });
    s.click_at(s.row(&numbered(2)).center(), NONE);
    s.settle();
    s.clipboard = "kept".into();
    let to = below(&s, &numbered(4));
    let from = s.row(&numbered(2)).center();
    carry(&mut s, from, to, true);
    assert!(copy_badge(&s));
    let_go(&mut s, to, true);
    s.until("the copy", |s| s.window().rows.all().len() == 6);
    s.settle();
    let made = s.window().rows.all()[4].cue;
    let with_copy = named(&[
        ("cue 1", 0),
        ("cue 2", 0),
        ("cue 3", 0),
        ("cue 4", 0),
        ("cue 2", 0),
        ("cue 5", 0),
    ]);
    assert_eq!(names_shown(&s), with_copy);
    assert_eq!(s.store().cue(made).unwrap().number, None);
    assert_eq!(s.window().selection.one(), Some(made), "the copy is chosen");
    assert_eq!(s.store().state(made).state, WireCueState::Idle);
    assert_eq!(s.store().state(second).state, WireCueState::Running);
    assert_eq!(s.clipboard, "kept");
    assert!(!copy_badge(&s));

    s.key(CTRL, Key::Z);
    s.until("undone", |s| s.window().rows.all().len() == 5);
    assert_eq!(s.store().state(second).state, WireCueState::Running);
    s.key(CTRL | SHIFT, Key::Z);
    s.until("redone", |s| names_shown(s) == with_copy);

    s.key(NONE, Key::Escape);
    s.advance(5.0);
    let file = s.dir.path().join("copied.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::O);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    assert_eq!(names_shown(&s), with_copy);
}

/// C2: the key as the button comes up decides, whatever it was before; over a Target cell it turns
/// the target into a copy between the rows.
#[test]
fn the_key_decides_at_the_drop() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    // Alt pressed on the way and let go again: a move.
    let (from, to) = (s.row(&numbered(1)).center(), below(&s, &numbered(3)));
    carry(&mut s, from, to, false);
    assert!(!copy_badge(&s));
    alt(&mut s, true);
    s.frame();
    assert!(copy_badge(&s), "the badge comes with the key");
    alt(&mut s, false);
    s.frame();
    assert!(!copy_badge(&s), "and goes with it");
    let_go(&mut s, to, false);
    let moved = named(&[("cue 2", 0), ("cue 3", 0), ("cue 1", 0)]);
    assert_eq!(names_shown(&s), moved);
    // Held from the start: a copy.
    let (from, to) = (s.row(&numbered(2)).center(), below(&s, &numbered(3)));
    alt_drag(&mut s, from, to);
    let copied = named(&[("cue 2", 0), ("cue 3", 0), ("cue 2", 0), ("cue 1", 0)]);
    s.until("the copy", |s| names_shown(s) == copied);

    // A Stop cue over a Target cell: a target without the key, a copy with it.
    let list = s.window().list;
    let mut stop = common::cue(9, CueKind::Memo);
    stop.kind = CueKind::Stop { target: None };
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index: 4,
        },
        cue: stop,
        auto_number: false,
    });
    let row = |s: &Screen| s.row("cue 9").center();
    let onto = s.cell(&numbered(3), Field::Target);
    let aimed = |s: &Screen| s.store().cue(cue_id(9)).unwrap().kind.target();
    let (from, before) = (row(&s), names_shown(&s));
    carry(&mut s, from, onto, true);
    let_go(&mut s, onto, true);
    s.until("the copy", |s| names_shown(s).len() == before.len() + 1);
    assert_eq!(aimed(&s), None, "no target was set");
    s.key(CTRL, Key::Z);
    s.until("undone", |s| names_shown(s) == before);
    let from = row(&s);
    carry(&mut s, from, onto, false);
    let_go(&mut s, onto, false);
    s.until("the target", |s| aimed(s) == Some(cue_id(3)));
    assert_eq!(names_shown(&s), before, "nothing moved or was copied");
}

/// C3: a sound, a Fade of it and a group, dragged past the lower edge so that the list scrolls, are
/// copied together in list order; the copied Fade acts on the copied sound. Copied alone, a Fade
/// keeps its target.
#[test]
fn a_group_and_what_acts_on_it() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0; 60]);
    let list = s.window().list;
    let add = |s: &mut Screen, n: u128, kind, parent, index| {
        s.edit(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent,
                index,
            },
            cue: common::cue(n, kind),
            auto_number: false,
        });
    };
    let file = s.dir.path().join("tone.wav");
    wav(&file, 5.0);
    s.drop_files(&[file]);
    s.until("the sound", |s| s.window().rows.all().len() == 61);
    let made = &s.store().list(list).unwrap().cues;
    let made = made
        .iter()
        .find(|c| matches!(c.kind, CueKind::Audio { .. }));
    let sound = made.unwrap().id;
    let to = |parent, index| openlab_core::Position {
        list,
        parent,
        index,
    };
    s.edit(Command::ReparentCue {
        id: sound,
        to: to(None, 30),
    });
    let workspace = s.store().workspace().clone();
    let mut fade = openlab_app::cues::new_cue("fade", &workspace, None).unwrap();
    fade.name = "down".into();
    let fade_id = fade.id;
    s.edit(Command::AddCue {
        at: to(None, 31),
        cue: fade,
        auto_number: false,
    });
    s.edit(Command::SetCueProperty {
        id: fade_id,
        property: CueProperty::Target { value: Some(sound) },
    });
    let mut group = openlab_app::cues::new_cue("group", &workspace, None).unwrap();
    group.name = "act".into();
    let group_id = group.id;
    s.edit(Command::AddCue {
        at: to(None, 32),
        cue: group,
        auto_number: false,
    });
    add(&mut s, 100, CueKind::Memo, Some(group_id), 0);
    add(&mut s, 101, CueKind::Memo, Some(group_id), 1);
    s.until("the children", |s| s.store().cue(cue_id(101)).is_some());

    let middle = s.row(&numbered(1)).center();
    while s.row_drawn("act").is_none() {
        s.point(middle);
        wheel_down(&mut s, middle, 200.0);
    }
    let title = title_at(&s, 30);
    let sound_row = s.row(&title).center();
    s.click_at(sound_row, NONE);
    s.click_at(s.row("down").center(), CTRL);
    s.click_at(s.row("act").center(), CTRL);
    s.settle();
    assert_eq!(s.selected().len(), 3);

    carry_to_the_end(&mut s, sound_row);
    let end = below(&s, &numbered(60));
    for _ in 0..3 {
        s.point(end);
    }
    let_go(&mut s, end, true);
    s.until("the copies", |s| {
        s.store().list(list).unwrap().cues.len() == 66
    });
    let cues = &s.store().list(list).unwrap().cues;
    let made: Vec<_> = cues[63..].to_vec();
    let names: Vec<&str> = cues.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(made[1].name, "down", "{names:?}");
    assert_eq!(made[2].name, "act");
    assert_eq!(made[2].children().len(), 2);
    assert_eq!(made[1].kind.target(), Some(made[0].id));
    let kept = |s: &Screen| s.store().cue(fade_id).unwrap().kind.target();
    assert_eq!(kept(&s), Some(sound));
    let chosen = s.window().selection.in_order(s.store());
    assert_eq!(chosen, [made[0].id, made[1].id, made[2].id]);

    // The Fade alone, copied again: still of the first sound.
    s.edit(Command::SetCueProperty {
        id: made[1].id,
        property: CueProperty::Name {
            value: "last".into(),
        },
    });
    let (from, to) = (s.row("last").center(), below(&s, &numbered(60)));
    s.click_at(from, NONE);
    s.settle();
    alt_drag(&mut s, from, to);
    s.until("the lone copy", |s| {
        s.store().list(list).unwrap().cues.len() == 67
    });
    let cues = &s.store().list(list).unwrap().cues;
    let lone = &cues[63];
    assert_eq!(lone.name, "last");
    assert_ne!(lone.id, made[1].id);
    assert_eq!(lone.kind.target(), Some(made[0].id));
}

/// C4: a copy goes in between the children of an open group, last in a closed one, and a group's
/// copy into that group, as it was.
#[test]
fn into_a_group() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let list = s.window().list;
    let workspace = s.store().workspace().clone();
    for (index, (name, children)) in [("open", [10, 11]), ("shut", [20, 21])]
        .into_iter()
        .enumerate()
    {
        let mut group = openlab_app::cues::new_cue("group", &workspace, None).unwrap();
        group.name = name.into();
        let parent = Some(group.id);
        let at = |parent, index| openlab_core::Position {
            list,
            parent,
            index,
        };
        s.edit(Command::AddCue {
            at: at(None, index + 1),
            cue: group,
            auto_number: false,
        });
        for (i, n) in children.into_iter().enumerate() {
            s.edit(Command::AddCue {
                at: at(parent, i),
                cue: common::cue(n, CueKind::Memo),
                auto_number: false,
            });
        }
    }
    s.click_at(s.row("shut").center(), NONE);
    s.settle();
    if s.row_drawn("cue 20").is_some() {
        s.key(NONE, Key::ArrowLeft);
    }
    assert!(s.row_drawn("cue 20").is_none(), "closed");
    assert!(s.row_drawn("cue 10").is_some(), "open");
    let count = |s: &Screen| {
        let index = s.store().index();
        index.list_order(list).len()
    };
    let children = |s: &Screen, name: &str| -> Vec<String> {
        let cues = &s.store().list(list).unwrap().cues;
        let group = cues.iter().find(|c| c.name == name).unwrap();
        let inside = group.children();
        inside.iter().map(|c| c.name.clone()).collect()
    };
    let one = numbered(1);
    let (from, to) = (s.row(&one).center(), above(&s, "cue 11"));
    alt_drag(&mut s, from, to);
    s.until("between the children", |s| {
        children(s, "open") == ["cue 10", "cue 1", "cue 11"]
    });
    let (from, to) = (s.row(&one).center(), s.row("shut").center());
    alt_drag(&mut s, from, to);
    s.until("last in the closed one", |s| {
        children(s, "shut") == ["cue 20", "cue 21", "cue 1"]
    });
    // Into itself: refused as a move, a copy as it was with the key.
    let before = count(&s);
    let (from, to) = (s.row("open").center(), above(&s, "cue 11"));
    s.click_at(from, NONE);
    s.settle();
    carry(&mut s, from, to, false);
    let_go(&mut s, to, false);
    assert_eq!(count(&s), before);
    alt_drag(&mut s, from, to);
    s.until("the group in itself", |s| {
        children(s, "open") == ["cue 10", "cue 1", "open", "cue 11"]
    });
    let cues = &s.store().list(list).unwrap().cues;
    let inside = cues[1].children()[2].children();
    let inside: Vec<&str> = inside.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(inside, ["cue 10", "cue 1", "cue 11"]);
}

/// C5: with Alt held nothing is made on a cart's tile, outside the list, after Esc or in Show
/// Mode, whether it is on as the drag starts or comes on during it.
#[test]
fn refused_places() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let list = s.window().list;
    let before = s.store().revision();
    let count = |s: &Screen| s.store().list(list).unwrap().cues.len();
    let from = s.row(&numbered(1)).center();
    let to = below(&s, &numbered(2));
    let outside = button(&s, "memo");
    carry(&mut s, from, outside, true);
    assert!(!copy_badge(&s));
    let_go(&mut s, outside, true);
    assert_eq!(count(&s), 2, "outside the list");
    carry(&mut s, from, to, true);
    s.key(NONE, Key::Escape);
    let_go(&mut s, to, true);
    assert_eq!(count(&s), 2, "Esc");
    // Somebody deleted it meanwhile.
    s.add_waits(&[3.0]);
    let third = s.row(&numbered(3)).center();
    carry(&mut s, third, to, true);
    s.edit(Command::RemoveCue { id: cue_id(3) });
    assert!(!copy_badge(&s));
    let_go(&mut s, to, true);
    assert_eq!(count(&s), 2, "the cue is gone");
    let revision = s.store().revision();
    assert_ne!(revision, before);
    // Show Mode comes on during the drag, then is on as one starts.
    let key = s.window().key;
    carry(&mut s, from, to, true);
    for on in [true, false] {
        let set = Request::SetShowMode { on };
        s.h.state_mut().client.request(key, set);
        s.until("Show Mode", |s| s.store().document.show_mode == on);
    }
    s.point(to);
    let_go(&mut s, to, true);
    assert_eq!(count(&s), 2, "Show Mode came on");
    s.h.state_mut()
        .client
        .request(key, Request::SetShowMode { on: true });
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    let from = s.row(&numbered(1)).center();
    let to = below(&s, &numbered(2));
    carry(&mut s, from, to, true);
    assert_eq!(s.window().drag, None);
    let_go(&mut s, to, true);
    assert_eq!(count(&s), 2, "Show Mode");
    assert_eq!(s.store().revision(), revision, "no edit");

    // A cart's tile, on another one.
    let mut s = with_cart();
    memo_at(&mut s, 1, 1);
    let id = tile_cue(&s, 1, 1).unwrap().id;
    let revision = s.store().revision();
    let (from, to) = (tile(&s, 1, 1).center(), tile(&s, 2, 2).center());
    alt_drag(&mut s, from, to);
    assert_eq!(tile_of(&s, id), Some(at_tile(1, 1)));
    assert!(tile_cue(&s, 2, 2).is_none());
    assert_eq!(s.store().revision(), revision);
}

/// A type dragged out of the toolbox into the list makes a cue there and leaves the toolbox's
/// order alone.
#[test]
fn a_cue_type_is_dragged_from_the_toolbox_into_the_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    s.key(CTRL, Key::K);
    s.settle();
    let memo = all_at(&s, strings::kind("audio"));
    let from = memo.iter().map(|r| r.center()).find(|p| p.x < 164.0);
    let above = s.row("2 \u{b7} cue 2").center_top() + eframe::egui::vec2(0.0, 2.0);
    s.drag(from.unwrap(), above);
    s.until("the cue", |s| s.window().rows.all().len() == 3);
    assert_eq!(kinds_shown(&s), [("wait", 0), ("audio", 0), ("wait", 0)]);
    let order = &s.store().workspace().settings.toolbox_order;
    assert!(order.is_empty(), "{order:?}");
}

/// A cue type dragged onto an empty tile makes a cue on it; a tile that holds a cue takes
/// nothing, and a cart takes no Group.
#[test]
fn a_cue_type_is_dragged_onto_a_cart_tile() {
    let mut s = with_cart();
    let to = tile(&s, 2, 3).center();
    s.drag(button(&s, "memo"), to);
    s.until("the tile's cue", |s| tile_cue(s, 2, 3).is_some());
    assert!(matches!(
        tile_cue(&s, 2, 3).unwrap().kind,
        openlab_core::CueKind::Memo
    ));
    let to = tile(&s, 2, 3).center();
    s.drag(button(&s, "wait"), to);
    assert_eq!(s.store().list(s.window().list).unwrap().cues.len(), 1);
    s.key(CTRL, Key::Z);
    s.until("undone", |s| tile_cue(s, 2, 3).is_none());

    // The toolbox's Group, which the toolbar offers no button for here.
    s.key(CTRL, Key::K);
    s.settle();
    let bar = button(&s, "group").y;
    let group = all_at(&s, strings::kind("group"));
    let from = group.iter().map(|r| r.center()).find(|p| p.y > bar + 20.0);
    let to = tile(&s, 1, 2).center();
    s.drag(from.unwrap(), to);
    assert!(s.store().list(s.window().list).unwrap().cues.is_empty());
    assert!(s.shows(strings::GROUP_IN_CART));
}

/// The empty tile's menu holds Paste and the help item, which says there is no help yet.
#[test]
fn an_empty_tiles_menu_holds_help() {
    let mut s = with_cart();
    s.right_click_at(tile(&s, 1, 2).center());
    s.click(strings::HELP_ITEM);
    s.settle();
    assert!(s.shows(strings::NO_HELP));
}

/// The Rate field of Time & Loops dragged up and down changes the rate as it goes, the whole
/// drag one undo step; a press that does not move types in it.
#[test]
fn the_rate_is_dragged_up_and_down() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 10.0);
    s.drop_files(&files);
    s.until("the length", |s| s.store().durations.len() == 1);
    tab(
        &mut s,
        strings::tab(openlab_app::ui::inspector::Tab::TimeLoops),
    );
    let rate = |s: &Screen| {
        let cue = &s.store().list(s.window().list).unwrap().cues[0];
        openlab_app::slices::seen(&cue.kind).unwrap().rate
    };
    let field = |s: &Screen| {
        s.h.get_by_role_and_label(Role::TextInput, strings::PLAYBACK_RATE)
            .rect()
            .center()
    };
    let from = field(&s);
    s.drag(from, from + eframe::egui::vec2(0.0, -50.0));
    s.until("faster", |s| (rate(s) - 1.5).abs() < 1e-9);
    s.drag(from, from + eframe::egui::vec2(0.0, 30.0));
    s.until("slower", |s| (rate(s) - 1.2).abs() < 1e-9);
    s.key(CTRL, Key::Z);
    s.until("undone", |s| (rate(s) - 1.5).abs() < 1e-9);
    type_in(&mut s, strings::PLAYBACK_RATE, "2");
    s.until("typed", |s| (rate(s) - 2.0).abs() < 1e-9);
}

/// Picks a cue type up from the toolbar and holds it.
fn pick_up(s: &mut Screen, kind: &str) -> eframe::egui::Pos2 {
    let from = button(s, kind);
    s.h.event(Event::PointerMoved(from));
    s.h.drag_at(from);
    s.frame();
    s.h.hover_at(from + eframe::egui::vec2(12.0, 0.0));
    s.frame();
    from
}

/// While a menu is open its keys are its own, as on the Mac: the arrows move in it and leave the
/// standby cue, Return chooses and closes it, the GO key starts nothing, and Esc closes it
/// without a panic.
#[test]
fn an_open_menu_has_the_keys_to_itself() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0, 30.0]);
    let row = s.row("1 \u{b7} cue 1");
    let cell = pos2(row.right() - 27.0, row.center().y);
    let standby = s.standby();
    let selected = s.selected();
    let follow = strings::continue_mode(ContinueMode::AutoFollow);
    s.click_at(cell, NONE);
    s.settle();
    assert!(s.shows(follow), "the continue menu is open");
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::ArrowDown);
    assert_eq!((s.standby(), s.selected()), (standby.clone(), selected));
    s.key(NONE, Key::Enter);
    let mode = s.store().cue(cue_id(1)).unwrap().continue_mode;
    assert_eq!(mode, ContinueMode::AutoContinue);
    assert!(!s.shows(follow), "Return closes the menu");

    // The row's menu over a playing cue.
    s.key(NONE, Key::Space);
    s.until("cue 1 plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    let standby = s.standby();
    s.right_click_at(s.row("3 \u{b7} cue 3").center());
    s.settle();
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::Space);
    assert_eq!(s.standby(), standby, "the GO key is the menu's");
    s.right_click_at(s.row("3 \u{b7} cue 3").center());
    s.settle();
    s.key(NONE, Key::Escape);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    assert_eq!(s.store().state(cue_id(2)).state, WireCueState::Idle);
    // With the menu gone Esc is the panic again.
    s.key(NONE, Key::Escape);
    s.until("the panic", |s| {
        s.store().state(cue_id(1)).state != WireCueState::Running
    });
}

/// A menu left open while another program comes to the front is closed on the way back, as on the
/// Mac, so the GO key starts the show.
#[test]
fn a_menu_closes_when_its_window_is_left_and_go_works_on_the_way_back() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let row = s.row("1 \u{b7} cue 1");
    let follow = strings::continue_mode(ContinueMode::AutoFollow);
    s.click_at(pos2(row.right() - 27.0, row.center().y), NONE);
    s.settle();
    assert!(s.shows(follow), "the continue menu is open");
    for front in [false, true] {
        s.h.input_mut().focused = front;
        s.h.event(Event::WindowFocused(front));
        s.settle();
        assert!(!s.shows(follow), "the menu is gone");
    }
    s.key(NONE, Key::Space);
    s.until("cue 1 plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });

    // A slow frame brings the menu's Esc and the leaving together: the Esc is no panic.
    s.click_at(pos2(row.right() - 27.0, row.center().y), NONE);
    s.settle();
    assert!(s.shows(follow), "the menu is open again");
    // Pushed as one frame's input: the harness gives each `event` a frame of its own.
    s.h.input_mut().events.extend([
        Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: NONE,
        },
        Event::WindowFocused(false),
    ]);
    s.h.input_mut().focused = false;
    s.settle();
    assert!(!s.shows(follow));
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
}

/// A GO while cues are dragged moves the playhead, but the drop is still at the row under the
/// pointer: the list goes after the playhead only once they are let go.
#[test]
fn a_go_during_a_drag_leaves_the_drop_where_it_is_shown() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0; 60]);
    let first = s.row(&numbered(1)).center();
    s.click_at(first, NONE);
    s.settle();
    carry_to_the_end(&mut s, first);
    let end = below(&s, &numbered(60));
    s.point(end);
    s.key(NONE, Key::Space);
    s.until("the playhead moved on", |s| {
        s.store().playhead(s.window().list) == Some(cue_id(2))
    });
    let_go(&mut s, end, false);
    s.until("the drop", |s| names_shown(s)[0].0 != "cue 1");
    assert_eq!(names_shown(&s)[59].0, "cue 1");
}

/// A GO given while the button is down on one of several chosen cues, with no drag: letting go does not
/// put the standby back on that cue, or the next GO would play it again.
#[test]
fn a_go_during_a_click_keeps_the_standby_it_moved_to() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0; 8]);
    s.click_at(s.row(&numbered(3)).center(), NONE);
    s.settle();
    s.click_at(s.row(&numbered(5)).center(), SHIFT);
    s.settle();
    let at = s.row(&numbered(4)).center();
    s.h.event(Event::PointerMoved(at));
    s.h.drag_at(at);
    s.frame();
    s.key(NONE, Key::Space);
    s.until("the GO moved the standby on", |s| {
        s.standby() == Some(numbered(6))
    });
    let_go(&mut s, at, false);
    assert_eq!(s.standby(), Some(numbered(6)));
}

/// A drag scrolls the list only from inside it, near an edge: one begun at the toolbar above it
/// leaves it where it is.
#[test]
fn a_drag_scrolls_the_list_only_near_an_edge_inside_it() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0; 60]);
    for _ in 0..40 {
        s.key(NONE, Key::ArrowDown);
    }
    let before = s.window().scrolled;
    assert!(before > 0.0, "scrolled down");
    pick_up(&mut s, "memo");
    for _ in 0..30 {
        s.frame();
    }
    assert_eq!(s.window().scrolled, before, "held at the toolbar");
    let toolbar = button(&s, "memo").y;
    s.h.hover_at(pos2(500.0, toolbar + 52.0));
    for _ in 0..10 {
        s.frame();
    }
    assert!(s.window().scrolled < before, "held at its top edge");
    s.key(NONE, Key::Escape);
}

/// A right click while a cue type is carried drops nothing: only letting the button that
/// carries it go does.
#[test]
fn only_the_carrying_button_drops_a_dragged_type() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    pick_up(&mut s, "memo");
    let at = s.row("2 \u{b7} cue 2").center_top() + eframe::egui::vec2(0.0, 2.0);
    s.h.hover_at(at);
    s.frame();
    for pressed in [true, false] {
        s.h.event(Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Secondary,
            pressed,
            modifiers: NONE,
        });
        s.frame();
    }
    s.settle();
    assert_eq!(kinds_shown(&s), [("wait", 0), ("wait", 0)]);
    s.h.drop_at(at);
    s.frame();
    s.settle();
    assert_eq!(kinds_shown(&s), [("wait", 0), ("memo", 0), ("wait", 0)]);
}

/// A cue type dragged onto a list window makes the cue in that window's list, not in the list
/// the workspace window shows under it.
#[test]
fn a_cue_type_is_dragged_into_a_list_window() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    let first = s.window().list;
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    s.click(strings::NEW_LIST);
    s.until("the new list", |s| s.window().list != first);
    s.click(strings::action(Action::ToggleSidebar));
    s.settle();
    let at = all_at(&s, "2 \u{b7} cue 2")[0].center_top() + eframe::egui::vec2(0.0, 2.0);
    s.drag(button(&s, "memo"), at);
    let cues = |s: &Screen, list| s.store().list(list).unwrap().cues.len();
    s.until("the memo", |s| cues(s, first) == 3);
    assert_eq!(cues(&s, s.window().list), 0);
    let theirs = s.window().list_windows[0].selection();
    let made = theirs.one().expect("chosen there");
    let cue = s.store().cue(made).unwrap();
    assert!(matches!(cue.kind, CueKind::Memo));
}

/// A drop on the Timecode Status window lands nowhere, not in the list under it.
#[test]
fn a_drop_on_a_window_over_the_list_lands_nowhere() {
    use openlab_app::strings::timecode as tc;
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[1.0; 8]);
    s.menu(
        openlab_app::strings::menu::WINDOW,
        strings::action(Action::TimecodeStatus),
    );
    let float = s.h.get_by_role_and_label(Role::CheckBox, tc::FLOAT).rect();
    let over = float.center() + eframe::egui::vec2(0.0, 120.0);
    s.drag(button(&s, "memo"), over);
    s.settle();
    assert_eq!(s.window().rows.all().len(), 8);
}

/// The Help menu has openLab's help, the crash reports and the licences, and each says so where
/// there is nothing to show.
#[test]
fn the_help_menu_says_what_it_has_nothing_to_show_for() {
    use openlab_app::strings::menu as m;
    let mut s = Screen::workspace();
    for (item, says) in [
        (strings::HELP_ITEM, strings::NO_HELP),
        (m::CRASH_REPORTS, strings::NO_CRASH_REPORTS),
        (m::LICENCES, strings::NO_LICENCES),
    ] {
        s.menu(m::HELP, item);
        s.until(says, |s| s.shows(says));
        s.click(strings::OK);
        s.settle();
        assert!(!s.shows(says));
    }
}

/// How a Network cue's 1D graph and 2D canvas are left with a point chosen, and the points they
/// hold.
type Chosen = (fn() -> Screen, fn(&Screen) -> usize);

fn chosen_on_network() -> [(&'static str, Chosen); 2] {
    fn graph() -> Screen {
        let (mut s, _socket) = network_cue();
        make_fade(&mut s, "/x #v#", "1D fade", "10");
        choose_in(&mut s, strings::NET_SHAPE, &["Custom shape"]);
        s.click_at(graph_at(&s, 0.5, 0.8), NONE);
        s.settle();
        s
    }
    fn canvas() -> Screen {
        let (mut s, _socket) = network_cue();
        draw_two(&mut s);
        choose_all_points(&mut s);
        s
    }
    [
        ("1D", (graph, |s| network(s).fade_curve.points.len())),
        ("2D", (canvas, |s| network(s).path.points.len())),
    ]
}

/// Delete removes the point drawn chosen, whatever key or menu came before, and a second one
/// never the cue.
#[test]
fn delete_takes_the_chosen_point_and_never_the_cue_on_a_network_fade() {
    let keys = [
        Key::ArrowUp,
        Key::ArrowDown,
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::Tab,
        Key::Delete,
        Key::Backspace,
    ];
    for (name, (chosen, points)) in chosen_on_network() {
        for (key, menu) in keys.iter().flat_map(|k| [(*k, false), (*k, true)]) {
            let told = format!("{name} {key:?} menu={menu}");
            let mut s = chosen();
            let rows = s.row_names().len();
            if menu {
                open_and_close(&mut s, strings::NET_RATE);
            }
            let mut had = points(&s);
            s.key(NONE, key);
            if !matches!(key, Key::Delete | Key::Backspace) {
                had = points(&s);
                s.key(NONE, Key::Delete);
            }
            assert_eq!(s.row_names().len(), rows, "{told}: the cue stays");
            assert!(points(&s) < had, "{told}: a point goes");
            if matches!(key, Key::Delete | Key::Backspace) {
                s.key(NONE, Key::Delete);
                assert_eq!(s.row_names().len(), rows, "{told}: the cue stays again");
            }
        }
    }
}

/// No key acts on a chosen point while a menu is open over it.
#[test]
fn an_open_menu_keeps_the_keys_from_a_network_fades_chosen_points() {
    for (name, (chosen, points)) in chosen_on_network() {
        for key in [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Tab,
            Key::Delete,
            Key::Backspace,
        ] {
            let mut s = chosen();
            let rows = s.row_names().len();
            let before = (points(&s), network(&s).clone());
            let at =
                s.h.get_by_role_and_label(Role::ComboBox, strings::NET_RATE)
                    .rect();
            s.click_at(at.center(), NONE);
            s.settle();
            s.key(NONE, key);
            assert_eq!(s.row_names().len(), rows, "{name} {key:?}: the cue stays");
            assert_eq!((points(&s), network(&s).clone()), before, "{name} {key:?}");
        }
    }
}

/// Once an undo took the chosen point, Delete still never removes the cue.
#[test]
fn delete_leaves_the_cue_once_undo_took_the_chosen_point() {
    for (name, (chosen, points)) in chosen_on_network() {
        let mut s = chosen();
        let rows = s.row_names().len();
        while points(&s) > 0 {
            s.key(CTRL, Key::Z);
        }
        s.key(NONE, Key::Delete);
        assert_eq!(s.row_names().len(), rows, "{name}");
    }
}

/// A button acts when it is let go inside it, however long it was held and however far the pointer
/// slid there, as on the Mac; let go outside it, it does nothing.
#[test]
fn a_firm_or_sliding_press_on_panic_all_panics_and_one_let_go_outside_does_not() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[60.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let panic = s.at(strings::PANIC_ALL);
    let (left, middle) = (panic.left_center() + egui::vec2(8.0, 0.0), panic.center());
    let start = |s: &mut Screen| {
        select_row(s, cue_id(1));
        s.key(NONE, Key::Space);
        s.until("it plays", |s| playing(s, cue_id(1)));
    };

    start(&mut s);
    s.button(middle, true);
    // Off the button, then let go: nothing.
    s.point(panic.center_top() - egui::vec2(0.0, 30.0));
    s.button(panic.center_top() - egui::vec2(0.0, 30.0), false);
    s.advance(10.0);
    assert!(playing(&s, cue_id(1)), "let go outside the button");

    // Held for a second and a half: a frame is a sixtieth.
    s.button(middle, true);
    for _ in 0..90 {
        s.frame();
    }
    s.button(middle, false);
    s.advance(10.0);
    assert!(!playing(&s, cue_id(1)), "a press held 1.5 seconds");

    start(&mut s);
    s.button(left, true);
    s.point(left + egui::vec2(9.0, 0.0));
    s.button(left + egui::vec2(9.0, 0.0), false);
    s.advance(10.0);
    assert!(!playing(&s, cue_id(1)), "a press that slid 9 points");
}

/// Two clicks close in time are a double click only near each other: one on each of two recents
/// opens neither.
#[test]
fn a_quick_click_on_each_of_two_recents_opens_neither() {
    let mut s = Screen::new();
    saved_recents(&mut s, &["One", "Two"]);
    let [one, two] = ["One", "Two"].map(|n| s.at(n).center());
    for at in [one, two] {
        s.button(at, true);
        s.button(at, false);
    }
    s.settle();
    s.settle();
    assert!(s.h.state().windows().is_empty(), "a workspace was opened");
}

/// The panic button of a cue's Active Cues row is that cue's from the press on: a cue above it
/// that ends while the button is down moves the rows, and never makes it another's.
#[test]
fn an_active_cues_panic_stops_the_cue_it_was_pressed_on_though_the_rows_move() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[4.0, 60.0, 60.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let ids = [1, 2, 3].map(cue_id);
    for id in ids {
        select_row(&mut s, id);
        s.key(NONE, Key::Space);
        s.advance(0.1);
    }
    s.until("three play", |s| s.shows(&strings::active_count_tab(3)));
    s.click(&strings::active_count_tab(3));
    let panic = |s: &Screen, n: u8| {
        s.at(&format!("{}: {n} \u{b7} cue {n}", strings::PANIC_CUE))
            .center()
    };
    // On cue 1's: it ends, cue 2's row takes its place, and cue 2 plays on.
    s.advance(3.5);
    let at = panic(&s, 1);
    s.button(at, true);
    s.advance(0.4);
    s.until("cue 1 has ended", |s| !playing(s, ids[0]));
    s.button(at, false);
    s.advance(10.0);
    assert!(playing(&s, ids[1]), "cue 2 was stopped by a press on cue 1");
    assert!(playing(&s, ids[2]));
}

/// A press on a cue's file cell is that cue's, though a cue removed above it moves the rows
/// before the button comes up.
#[test]
fn a_press_on_a_cues_file_cell_is_that_cues_though_the_rows_move() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b", "c", "other"], 1.0);
    s.drop_files(&files[..3]);
    let ids: Vec<_> = list_cues(&s);
    let title = openlab_app::cues::title(s.store(), s.store().cue(ids[1]).unwrap());
    let at = s.cell(&title, Field::Target);
    s.picks.borrow_mut().push_back(files[3].clone());
    s.button(at, true);
    s.edit(Command::RemoveCue { id: ids[0] });
    s.button(at, false);
    s.settle();
    s.settle();
    let file = |s: &Screen, id| match &s.store().cue(id).unwrap().kind {
        CueKind::Audio { media, .. } => format!("{media:?}"),
        _ => panic!("not an Audio cue"),
    };
    assert!(file(&s, ids[1]).contains("other"), "{}", file(&s, ids[1]));
    assert!(!file(&s, ids[2]).contains("other"), "{}", file(&s, ids[2]));
}

/// A row chosen in Warnings, and a click on an Active Cues row, never change what GO fires next:
/// the warning's cue is shown and selected, the playhead stays.
#[test]
fn choosing_a_warning_or_clicking_an_active_cue_leaves_the_playhead() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[60.0, 60.0]);
    // A Fade with no target is broken.
    s.click_at(s.row("2 \u{b7} cue 2").center(), NONE);
    s.settle();
    s.menu(strings::menu::CUES, "Fade");
    let broken = s.window().selection.one().unwrap();
    select_row(&mut s, cue_id(2));
    s.key(NONE, Key::Space);
    select_row(&mut s, cue_id(1));
    s.click(strings::action(Action::ToggleSidebar));
    s.click(&strings::active_count_tab(1));
    let row = s.at(&format!("{}: 2 \u{b7} cue 2", strings::PANIC_CUE));
    s.click_at(row.left_center() - egui::vec2(60.0, 0.0), NONE);
    s.settle();
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"], "an active cue's row");
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));

    s.key(CTRL, Key::B);
    s.until("the status window", |s| s.window().warnings_open);
    let warning = (s.h.get_all_by_role(Role::Row).next())
        .expect("a warning")
        .rect()
        .center();
    s.click_at(warning, NONE);
    s.settle();
    assert_eq!(s.window().selection.one(), Some(broken));
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
}

/// Move Playhead to Cue and Select Cue take a cue's number in the shown list: never part of a
/// name, nor another list's cue.
#[test]
fn a_cue_asked_for_by_number_is_never_found_by_its_name_or_in_another_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0]);
    let named = openlab_core::CueProperty::Name {
        value: "Track 12 storm".into(),
    };
    s.edit(Command::SetCueProperty {
        id: cue_id(2),
        property: named,
    });
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    s.edit(Command::AddCueList {
        id: other,
        name: "Other".into(),
        index: 1,
    });
    let mut there = common::cue(9, CueKind::Wait { duration: 1.0 });
    there.number = Some("40".into());
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: other,
            parent: None,
            index: 0,
        },
        cue: there,
        auto_number: false,
    });
    select_row(&mut s, cue_id(1));
    let list = s.window().list;
    let both = Modifiers {
        shift: true,
        ..CTRL
    };
    for (keys, answer) in [(both, strings::PROMPT_MOVE), (CTRL, strings::PROMPT_SELECT)] {
        for number in ["12", "40"] {
            s.key(keys, Key::J);
            s.type_text(number);
            s.click(answer);
            s.settle();
            assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"), "{number}");
            assert_eq!(s.selected(), ["1 \u{b7} cue 1"], "{number}");
            assert_eq!(s.window().list, list, "{number}");
            assert!(s.shows(&strings::no_cue_numbered(number)));
        }
    }
}

/// A cell typed in keeps the keys while its row is scrolled out of view: a space is text there and
/// never GO, and Return keeps what was typed.
#[test]
fn a_cell_scrolled_out_of_view_while_it_is_typed_in_keeps_the_keys() {
    let mut s = Screen::workspace();
    s.add_waits(&[60.0; 80]);
    select_row(&mut s, cue_id(1));
    let over = s.row("5 \u{b7} cue 5").center();
    s.key(NONE, Key::Q);
    s.type_text("rain");
    s.point(over);
    for phase in [egui::TouchPhase::Move, egui::TouchPhase::End] {
        let far = if phase == egui::TouchPhase::Move {
            -1200.0
        } else {
            0.0
        };
        s.h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, far),
            phase,
            source: egui::MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        s.frame();
    }
    for _ in 0..60 {
        s.frame();
    }
    assert!(!s.shows("cue 5, "), "the rows at the top are out of view");
    // As the system sends it: the key, and the text it types.
    s.h.event(Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    });
    s.type_text(" on");
    s.settle();
    assert!(!s.store().is_playing(), "a space typed was GO");
    s.key(NONE, Key::Enter);
    let name = s.store().cue(cue_id(1)).unwrap().name.clone();
    assert_eq!(name, "rain on");
}

/// With the playhead not locked to the selection, a press in a row's status column moves it to that
/// cue; one elsewhere on the row does not.
#[test]
fn a_press_in_the_status_column_moves_an_unlocked_playhead() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 1.0, 1.0]);
    select_row(&mut s, cue_id(1));
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::LockPlayhead { value: false },
    });
    select_row(&mut s, cue_id(2));
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
    let status = s.row("3 \u{b7} cue 3").left_center() + egui::vec2(20.0, 0.0);
    s.click_at(status, NONE);
    s.settle();
    s.until("the cue standing by", |s| {
        s.standby().as_deref() == Some("3 \u{b7} cue 3")
    });
    assert_eq!(s.selected(), ["3 \u{b7} cue 3"]);
}

/// T on an Audio cue opens the file chooser, since its target is a file and not a number to type;
/// in Show Mode it opens nothing.
#[test]
fn t_on_an_audio_cue_opens_the_file_chooser() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "other"], 1.0);
    s.drop_files(&files[..1]);
    let id = list_cues(&s)[0];
    select_row(&mut s, id);
    s.picks.borrow_mut().push_back(files[1].clone());
    s.key(NONE, Key::T);
    s.settle();
    assert!(s.picks.borrow().is_empty(), "no file dialog came up");
    assert!(s.window().editing.is_none());
    let kind = format!("{:?}", s.store().cue(id).unwrap().kind);
    assert!(kind.contains("other"), "{kind}");
    s.key(CTRL.plus(SHIFT), Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.picks.borrow_mut().push_back(files[0].clone());
    s.key(NONE, Key::T);
    assert_eq!(s.picks.borrow().len(), 1, "a dialog in Show Mode");
}

/// Ctrl+D while a cell is typed in is not Delete Numbers, which is off then on the Mac.
#[test]
fn ctrl_d_while_typing_leaves_the_cues_number() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    select_row(&mut s, cue_id(1));
    s.key(NONE, Key::Q);
    s.type_text("rain");
    s.key(CTRL, Key::D);
    let number = |s: &Screen| s.store().cue(cue_id(1)).unwrap().number.clone();
    assert_eq!(number(&s).as_deref(), Some("1"));
    assert!(s.window().editing.is_some());
    s.key(NONE, Key::Enter);
    s.key(CTRL, Key::D);
    assert_eq!(number(&s), None);
}

/// An effect's remove button is that effect's from the press on, though the one above it goes
/// before the button comes up.
#[test]
fn a_press_on_an_effects_remove_button_is_that_ones_though_the_rows_move() {
    let mut s = with_effects(&["a"], 30.0);
    for kind in ["Equaliser", "Compressor and Limiter", "Reverb"] {
        add_effect(&mut s, kind);
        close_effect(&mut s, kind);
    }
    let ids = |s: &Screen| -> Vec<_> { effects_of(s, 0).iter().map(|e| e.id).collect() };
    let before = ids(&s);
    let at = s
        .at(&strings::effects::row_remove("Compressor and Limiter"))
        .center();
    s.button(at, true);
    s.edit(openlab_app::cues::set(
        cue_at(&s, 0),
        openlab_core::CueProperty::EditEffects {
            list: openlab_core::Medium::Sound,
            edit: openlab_core::EffectEdit::Remove { id: before[0] },
        },
    ));
    s.button(at, false);
    s.settle();
    assert_eq!(ids(&s), before[2..]);
}

/// The words of a row's title.
fn title_at(s: &Screen, at: usize) -> String {
    let id = s.window().rows.all()[at].cue;
    openlab_app::cues::title(s.store(), s.store().cue(id).unwrap())
}

/// The kind of the row's cue as the show file writes it.
fn kind_at(s: &Screen, at: usize) -> serde_json::Value {
    let id = s.window().rows.all()[at].cue;
    serde_json::to_value(&s.store().cue(id).unwrap().kind).unwrap()
}

/// Sets one field of the levels of the row's cue.
fn set_level(s: &mut Screen, at: usize, field: &str, to: serde_json::Value) {
    let id = s.window().rows.all()[at].cue;
    let mut levels = kind_at(s, at)["levels"].clone();
    levels[field] = to;
    let mut value = serde_json::Map::new();
    value.insert("levels".into(), levels);
    let property = openlab_core::CueProperty::KindFields { value };
    s.edit(openlab_app::cues::set(id, property));
}

/// Copies a row's cue and pastes its levels alone onto another's, by the sheet's own key for them.
fn paste_levels(s: &mut Screen, from: usize, to: usize) {
    let at = s.row(&title_at(s, from)).center();
    s.click_at(at, NONE);
    s.copy();
    let at = s.row(&title_at(s, to)).center();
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

/// Trims stay outside every change to the levels, a paste of them too.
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
    assert_eq!(kind_at(&s, 1)["levels"]["trim_db"], -20.0);
    paste_levels(&mut s, 0, 1);
    assert_eq!(kind_at(&s, 1)["levels"]["master_db"], -3.0, "pasted");
    assert_eq!(kind_at(&s, 1)["levels"]["trim_db"], -20.0, "its own trim");
}

#[test]
fn an_audio_cues_levels_are_pasted_on_a_fade_as_what_it_fades_to() {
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
    assert_eq!(kind_at(&s, 1)["levels"]["master_db"], -3.0);
}

/// The notes of the cue shown are typed, and the typing is not ended.
fn notes_being_typed(s: &mut Screen, text: &str) {
    let first = s.row(&title_at(s, 0)).center();
    s.click_at(first, NONE);
    s.settle();
    s.key(NONE, Key::O);
    s.settle();
    s.type_text(text);
    s.frame();
}

fn kept_notes(s: &Screen) -> String {
    let file = s.dir.path().join("openLab").join("unsaved-notes.txt");
    std::fs::read_to_string(file).unwrap_or_default()
}

/// Notes whose cue goes as they are typed cannot be stored: their text goes in a file, and a notice
/// that holds up nothing says so and copies it (Q79).
#[test]
fn typed_notes_whose_cue_is_gone_are_kept_and_said() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0]);
    let id = s.window().rows.all()[0].cue;
    notes_being_typed(&mut s, "Wait for the soprano");
    s.edit(openlab_core::Command::RemoveCue { id });
    s.settle();
    assert!(s.store().cue(id).is_none());
    assert!(kept_notes(&s).contains("Wait for the soprano"));
    assert!(s.shows(strings::NOTES_NOT_SAVED), "it is said");
    // GO works under it.
    s.key(NONE, Key::Space);
    s.settle();
    s.until("it plays", |s| s.store().is_playing());
    s.click(strings::NOTES_COPY);
    s.frame();
    assert!(!s.shows(strings::NOTES_NOT_SAVED), "put away");
    assert_eq!(s.clipboard, "Wait for the soprano");
}

/// The notice never lies over a question: it waits until that is answered, and is there after.
#[test]
fn the_notice_of_lost_notes_waits_under_the_save_question() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0]);
    let id = s.window().rows.all()[0].cue;
    notes_being_typed(&mut s, "Wait for the soprano");
    s.edit(openlab_core::Command::RemoveCue { id });
    s.settle();
    assert!(s.shows(strings::NOTES_NOT_SAVED));
    s.key(CTRL, Key::W);
    assert!(s.shows(strings::UNSAVED_TEXT));
    assert!(!s.shows(strings::NOTES_NOT_SAVED), "over the question");
    s.click(strings::CANCEL);
    s.frame();
    assert!(!s.shows(strings::UNSAVED_TEXT));
    assert!(s.shows(strings::NOTES_NOT_SAVED), "gone with the question");
}

/// Notes refused as Show Mode comes on, whose file cannot be written, are held: the footer says so, the file is tried
/// again until it takes them, and out of Show Mode they have their notice.
#[test]
fn notes_no_file_takes_in_show_mode_are_held_said_and_written_once_it_can_be() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    // A folder in the file's place.
    let file = s.dir.path().join("openLab").join("unsaved-notes.txt");
    std::fs::create_dir_all(&file).unwrap();
    // More than a cue holds, so the engine refuses them.
    let text = format!("Wait for the soprano{}", "x".repeat(64 * 1024));
    notes_being_typed(&mut s, "");
    s.h.event(egui::Event::Text(text));
    s.frame();
    let key = s.window().key;
    let show_mode = |s: &mut Screen, on: bool| {
        let client = &mut s.h.state_mut().client;
        client.tell(key, Request::SetShowMode { on });
        s.until("the mode", |s| s.store().document.show_mode == on);
        s.settle();
    };
    show_mode(&mut s, true);
    assert!(s.shows("openLab holds them"), "{:?}", s.drawn());
    assert!(!s.shows(strings::NOTES_COPY), "no notice in Show Mode");
    let later = |s: &mut Screen| {
        let now = s.h.ctx.input(|i| i.time);
        s.h.input_mut().time = Some(now + 6.0);
        s.frame();
        s.h.input_mut().time = None;
        s.frame();
    };
    later(&mut s);
    assert!(file.is_dir());
    show_mode(&mut s, false);
    assert!(
        s.shows(strings::NOTES_COPY),
        "the notice, once no show runs"
    );
    show_mode(&mut s, true);
    std::fs::remove_dir(&file).unwrap();
    later(&mut s);
    assert_eq!(kept_notes(&s).matches("Wait for the soprano").count(), 1);
    assert!(s.shows("their text is in"));
    later(&mut s);
    assert_eq!(kept_notes(&s).matches("Wait for the soprano").count(), 1);
}

/// Notes ended while the engine is away are kept and said too.
#[test]
fn notes_typed_while_the_engine_is_gone_are_kept_and_said() {
    use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    notes_being_typed(&mut s, "blackout late");
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    let key = s.window().key;
    s.until("the engine is gone", |s| !s.h.state().client.is_bound(key));
    s.key(NONE, Key::Tab);
    s.until("it is said", |s| s.shows(strings::NOTES_NOT_SAVED));
    assert!(kept_notes(&s).contains("blackout late"));
}

/// The rows of a cue in every list drawn, the list windows' last.
fn rows_at(s: &Screen, title: &str) -> Vec<Rect> {
    s.h.query_all_by_label_contains(title)
        .filter(|n| n.accesskit_node().role() == eframe::egui::accesskit::Role::ListItem)
        .map(|n| n.rect())
        .collect()
}

/// Which row stands by.
fn stands_by(s: &Screen) -> Option<usize> {
    let head = s.store().playhead(s.window().list)?;
    s.window().rows.all().iter().position(|r| r.cue == head)
}

fn open_list_window(s: &mut Screen) {
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
}

/// A list window opens on the cue standing by, as the Mac's: its first Down goes on from there.
#[test]
fn down_in_a_new_list_window_goes_on_from_the_cue_standing_by() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0, 5.0, 5.0]);
    let third = s.row(&title_at(&s, 2)).center();
    s.click_at(third, NONE);
    s.until("it stands by", |s| stands_by(s) == Some(2));
    open_list_window(&mut s);
    // The keys go to it as its foot, which chooses nothing, is pressed.
    let last = rows_at(&s, &title_at(&s, 3))[1];
    let foot =
        s.h.query_all_by_label_contains(&s.store().workspace().cue_lists[0].name)
            .map(|n| n.rect())
            .rfind(|r| r.top() > last.bottom());
    let foot = foot.expect("the list window's foot");
    s.click_at(pos2(foot.right() + 120.0, foot.center().y), NONE);
    s.settle();
    assert!(s.window().keys_in.is_some(), "the list window has the keys");
    assert_eq!(stands_by(&s), Some(2));
    s.key(NONE, Key::ArrowDown);
    s.settle();
    assert_eq!(stands_by(&s), Some(3), "the cue after the one standing by");
}

/// Open in New Window on a list that has one brings that to the front.
#[test]
fn a_list_open_in_a_window_is_not_opened_in_a_second() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    open_list_window(&mut s);
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    assert_eq!(s.window().list_windows.len(), 1);
}

/// Return is the question's, not the list's under it.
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

/// Show Mode leaves no sheet up that could change the show.
#[test]
fn show_mode_puts_the_paste_sheet_away_and_space_is_go() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    let first = s.row(&title_at(&s, 0)).center();
    s.click_at(first, NONE);
    s.copy();
    s.key(CTRL | Modifiers::SHIFT, Key::V);
    s.paste();
    assert!(s.shows(strings::PASTE_APPLY), "the sheet is up");
    let key = s.window().key;
    let on = Request::SetShowMode { on: true };
    s.h.state_mut().client.request(key, on);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    s.key(NONE, Key::Space);
    s.settle();
    s.until("Space is GO in Show Mode", |s| s.store().is_playing());
    assert!(!s.shows(strings::PASTE_APPLY), "the sheet is gone");
}

/// Ctrl+Shift+V with nothing on the clipboard is over with: the next Ctrl+V pastes cues.
#[test]
fn a_paste_properties_with_an_empty_clipboard_is_not_kept_for_the_next_paste() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    let first = s.row(&title_at(&s, 0)).center();
    s.click_at(first, NONE);
    // The system sends no paste for an empty clipboard.
    s.key(CTRL | Modifiers::SHIFT, Key::V);
    s.settle();
    s.copy();
    s.paste();
    assert!(!s.shows(strings::PASTE_APPLY), "no sheet was asked for");
    assert_eq!(s.row_names().len(), 2, "the cue is pasted");
}

#[test]
fn files_dropped_on_a_list_window_go_into_its_list() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    let row = title_at(&s, 0);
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
    let over = rows_at(&s, &row);
    let over = over.last().expect("the row in the list window").center();
    let file = s.dir.path().join("a.wav");
    common::wav(&file, 1.0);
    s.drop_files_at(over, &[file]);
    let count = |s: &Screen, id| s.store().list(id).unwrap().cues.len();
    assert_eq!((count(&s, first), count(&s, other)), (2, 0));
}

/// A folder with these files in it, each folder on the way made; a sound is one that plays.
fn dropped_folder(s: &Screen, name: &str, files: &[&str]) -> std::path::PathBuf {
    let folder = s.dir.path().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    for file in files {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if file.ends_with(".wav") {
            wav(&path, 1.0);
        } else {
            std::fs::write(path, b"not a sound").unwrap();
        }
    }
    folder
}

/// The names of the cues of the list or cart shown, top to bottom.
fn listed(s: &Screen) -> Vec<String> {
    let list = s.store().list(s.window().list).unwrap();
    let name = |c: &openlab_core::Cue| c.display_name().into_owned();
    list.cues.iter().map(name).collect()
}

/// Two cues, the first of them chosen: what is dropped goes between them.
fn between_two(s: &mut Screen) {
    s.add_waits(&[30.0, 30.0]);
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
}

#[test]
fn a_folder_dropped_between_two_cues_makes_a_cue_of_each_file_that_plays() {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let files = [
        "10 rain.wav",
        "2 door.wav",
        "1 wind.wav",
        "poster.png",
        "notes.txt",
    ];
    let folder = dropped_folder(&s, "Sounds", &files);
    s.drop_files(&[folder]);
    let made = ["1 wind.wav", "2 door.wav", "10 rain.wav", "poster.png"];
    assert_eq!(listed(&s)[1..5], made);
    assert_eq!(listed(&s).len(), 6, "between the two cues");
    let chosen = s.selected();
    assert_eq!(chosen.len(), 4, "{chosen:?}");
    assert!(chosen.iter().zip(made).all(|(c, m)| c.ends_with(m)));
    assert!(s.shows(&strings::left_out(1)), "the text document");
    // Each is drawn, and a sound among them has its length.
    for name in &chosen {
        s.row(name);
    }
    s.until("the lengths", |s| s.store().durations.len() >= 3);
}

#[test]
fn one_undo_takes_a_dropped_folders_cues_away_and_one_redo_brings_them_back() {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let folder = dropped_folder(&s, "Sounds", &["a.wav", "b.wav", "c.wav"]);
    s.drop_files(&[folder]);
    let with = listed(&s);
    assert_eq!(with.len(), 5);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(listed(&s), ["cue 1", "cue 2"]);
    s.key(CTRL | SHIFT, Key::Z);
    s.settle();
    assert_eq!(listed(&s), with);
}

#[test]
fn a_folder_and_loose_files_dropped_together_are_one_sorted_run() {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let folder = dropped_folder(&s, "Bells", &["2.wav", "10.wav"]);
    let mut files = sounds(&s, &["wind", "applause"], 1.0);
    files.insert(1, folder);
    s.drop_files(&files);
    let made = ["applause.wav", "2.wav", "10.wav", "wind.wav"];
    assert_eq!(listed(&s)[1..5], made);
    assert_eq!(s.selected().len(), 4);
}

#[test]
fn the_files_of_folders_in_a_dropped_folder_come_too_and_links_and_hidden_files_do_not() {
    let mut s = Screen::workspace();
    let files = [
        "Act 2/a.wav",
        "Act 10/b.wav",
        "Act 2/Rain/c.wav",
        ".d.wav",
        "z.wav",
    ];
    let folder = dropped_folder(&s, "Show", &files);
    #[cfg(unix)]
    {
        let link = |to: &str, name: &str| {
            std::os::unix::fs::symlink(folder.join(to), folder.join(name)).unwrap();
        };
        link("Act 2", "linked");
        link("z.wav", "link.wav");
    }
    s.drop_files(&[folder]);
    assert_eq!(listed(&s), ["a.wav", "c.wav", "b.wav", "z.wav"]);
    assert_eq!(cfg!(unix), s.shows(&strings::left_out(2)), "the links");
}

#[test]
fn a_dropped_folder_with_nothing_playable_makes_no_cue_and_says_so() {
    let mut s = Screen::workspace();
    for (name, files) in [("Empty", &[][..]), ("Papers", &["notes.txt"][..])] {
        let folder = dropped_folder(&s, name, files);
        let said = s.store_notices();
        s.drop_files(&[folder]);
        assert_eq!(listed(&s), Vec::<String>::new());
        assert_eq!(s.store_notices(), said + 1);
        assert!(s.shows(strings::NOTHING_IN_FOLDER), "{name}");
    }
}

#[test]
fn a_folder_dropped_into_a_group_and_on_a_cart_is_as_loose_files_there() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, "Group");
    s.settle();
    let group = s.window().rows.all()[0].cue;
    let folder = dropped_folder(&s, "Sounds", &["b.wav", "a.wav"]);
    s.drop_files(std::slice::from_ref(&folder));
    let kids: Vec<String> = (s.store().cue(group).unwrap().children().iter())
        .map(|c| c.display_name().into_owned())
        .collect();
    assert_eq!(kids, ["a.wav", "b.wav"]);
    assert_eq!(listed(&s).len(), 1, "both in the group");

    let mut s = with_cart();
    let folder = dropped_folder(&s, "Sounds", &["b.wav", "a.wav"]);
    let at = tile(&s, 2, 2).center();
    s.drop_files_at(at, &[folder]);
    let on =
        |s: &Screen, row, column| tile_cue(s, row, column).map(|c| c.display_name().into_owned());
    assert_eq!(
        on(&s, 2, 2).as_deref(),
        Some("a.wav"),
        "the tile it was dropped on"
    );
    assert_eq!(on(&s, 1, 1).as_deref(), Some("b.wav"), "the first free one");
}

/// Holds the reading of drops until the sender is dropped, as a disk that does not answer.
fn hold_drops(s: &mut Screen) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let before = std::sync::Arc::new(move || {
        let _ = held.lock().unwrap().recv();
    });
    s.h.state_mut().set_before_drops(before);
    release
}

/// Drops files whose reading is held: nothing is waited for.
fn drop_held(s: &mut Screen, file: &std::path::Path) {
    let file = file.to_owned();
    s.drop_unread(&file);
    assert!(s.h.state().is_reading_drops());
}

#[test]
fn while_a_dropped_folder_is_read_the_window_works_a_go_plays_and_the_cues_land_in_their_place() {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let folder = dropped_folder(&s, "Sounds", &["a.wav", "b.wav"]);
    let release = hold_drops(&mut s);
    drop_held(&mut s, &folder);
    // A second drop meanwhile is one of its own.
    let loose = sounds(&s, &["c"], 1.0).remove(0);
    drop_held(&mut s, &loose);
    s.key(NONE, Key::Space);
    s.until("the first cue plays", |s| {
        s.store().state(cue_id(1)).state == WireCueState::Running
    });
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
    drop(release);
    s.drops_read();
    // Before the cue they were dropped before; the GO has moved on, and what is next stays next.
    let now = listed(&s);
    assert_eq!((now.len(), &*now[0], &*now[4]), (5, "cue 1", "cue 2"));
    assert!(now[1..4].contains(&"c.wav".to_owned()), "{now:?}");
    assert!(now[1..4].join(" ").contains("a.wav b.wav"), "{now:?}");
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
    assert_eq!(s.selected(), ["2 \u{b7} cue 2"]);

    // The group a drop was made in goes meanwhile: nothing is made, and it is said.
    s.menu(strings::menu::CUES, "Group");
    s.settle();
    let release = hold_drops(&mut s);
    drop_held(&mut s, &folder);
    s.key(CTRL, Key::Z);
    s.until("no group", |s| listed(s).len() == 5);
    drop(release);
    s.drops_read();
    assert_eq!(listed(&s).len(), 5);
    assert!(s.shows(strings::DROP_PLACE_GONE));

    // Show Mode comes on meanwhile: nothing is made.
    let release = hold_drops(&mut s);
    drop_held(&mut s, &folder);
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    drop(release);
    s.drops_read();
    assert_eq!(listed(&s).len(), 5);
}

/// A folder read while the operator does `begin`: its cues come, and nothing else has changed.
fn a_folder_comes_while(begin: impl FnOnce(&mut Screen)) -> Screen {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let folder = dropped_folder(&s, "Sounds", &["a.wav", "b.wav"]);
    let release = hold_drops(&mut s);
    drop_held(&mut s, &folder);
    begin(&mut s);
    drop(release);
    s.drops_read();
    assert_eq!(s.store().index().list_order(s.window().list).len(), 4);
    assert_eq!(s.selected(), ["1 \u{b7} cue 1"], "the choice stays");
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
    assert!(s.shows(&strings::folder_read(2)), "it is said");
    s
}

/// Types on in the field that has the keys: a space is one, and no GO.
fn types_on(s: &mut Screen) {
    s.key_down(NONE, Key::Space, false);
    s.type_text(" roll");
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(!s.store().is_playing(), "a typed space was GO");
    assert_eq!(listed(s), ["Thunder roll", "a.wav", "b.wav", "cue 2"]);
}

#[test]
fn a_dropped_folder_read_while_a_cell_is_typed_in_leaves_the_typing_and_the_playhead() {
    let mut s = a_folder_comes_while(|s| {
        s.key(NONE, Key::Q);
        s.type_text("Thunder");
    });
    types_on(&mut s);
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} Thunder roll"));
}

#[test]
fn a_dropped_folder_read_while_the_inspector_is_typed_in_leaves_the_typing_and_the_playhead() {
    let mut s = a_folder_comes_while(|s| {
        let at = s.h.get_by_role_and_label(Role::TextInput, "Name").rect();
        s.click_at(at.center(), NONE);
        s.key_down(CTRL, Key::A, false);
        s.type_text("Thunder");
    });
    types_on(&mut s);
}

#[test]
fn a_dropped_folder_read_while_a_menu_is_open_leaves_the_menu_and_the_playhead() {
    let mut s = a_folder_comes_while(|s| {
        s.right_click_at(s.row("1 \u{b7} cue 1").center());
    });
    assert!(eframe::egui::Popup::is_any_open(&s.h.ctx), "still open");
    s.key(NONE, Key::Escape);
    s.settle();
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
}

/// A disk that never answers: the names decide for loose files, and a folder is left out.
#[test]
fn a_drop_on_a_disk_that_does_not_answer_is_not_waited_for_for_ever() {
    let mut s = Screen::workspace();
    let file = sounds(&s, &["a"], 1.0).remove(0);
    let folder = dropped_folder(&s, "Sounds", &["b.wav"]);
    let _held = hold_drops(&mut s);
    drop_held(&mut s, &file);
    s.pass(5);
    s.drops_read();
    assert_eq!(listed(&s), ["a.wav"]);
    drop_held(&mut s, &folder);
    // A disk that sleeps takes a while: this may be a folder.
    s.pass(10);
    s.until("it is said", |s| s.shows(strings::READING_FOLDER));
    assert!(s.h.state().is_reading_drops());
    s.pass(25);
    s.drops_read();
    assert_eq!(listed(&s), ["a.wav"]);
    assert!(s.shows(strings::DROP_UNANSWERED));
    // The workspace closed meanwhile takes its drop with it.
    drop_held(&mut s, &folder);
    s.key(CTRL, Key::W);
    s.until("asked to save", |s| s.h.state().question().is_some());
    s.click(strings::DONT_SAVE);
    s.until("closed", |s| s.h.state().windows().is_empty());
    s.frame();
    assert!(!s.h.state().is_reading_drops());
}

#[test]
fn past_the_most_cues_of_one_drop_the_footer_says_how_many_were_left_out() {
    use openlab_app::folder_drop::MAX_DROPPED;
    let mut s = Screen::workspace();
    let folder = dropped_folder(&s, "Many", &[]);
    for n in 0..MAX_DROPPED + 3 {
        std::fs::write(folder.join(format!("{n}.wav")), b"").unwrap();
    }
    s.drop_files(&[folder]);
    assert_eq!(listed(&s).len(), MAX_DROPPED);
    assert_eq!(
        listed(&s).last().unwrap(),
        &format!("{}.wav", MAX_DROPPED - 1)
    );
    assert!(s.shows(&strings::dropped_over(3, MAX_DROPPED)));
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(listed(&s).len(), 0, "one undo");
}

/// One message to the engine holds so much, and the engine ends a connection that sends more: a
/// template with long notes makes each cue of the drop as long.
#[test]
fn a_drop_too_long_for_one_message_makes_the_cues_that_fit_and_says_how_many_were_left_out() {
    let mut s = Screen::workspace();
    let mut template = openlab_app::cues::new_cue("audio", s.store().workspace(), None).unwrap();
    template.notes = "n".repeat(60_000);
    s.edit(openlab_core::Command::SetCueTemplate {
        kind: "audio".into(),
        template: Some(Box::new(template)),
    });
    let folder = dropped_folder(&s, "Many", &[]);
    for n in 0..30 {
        std::fs::write(folder.join(format!("{n}.wav")), b"").unwrap();
    }
    s.drop_files(&[folder]);
    let made = listed(&s).len();
    assert!((10..30).contains(&made), "{made}");
    assert!(s.shows(&strings::dropped_over(30 - made, made)));
}

#[test]
fn in_show_mode_a_dropped_folder_makes_nothing() {
    let mut s = Screen::workspace();
    between_two(&mut s);
    let folder = dropped_folder(&s, "Sounds", &["a.wav"]);
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.drop_files(&[folder]);
    assert_eq!(listed(&s), ["cue 1", "cue 2"]);
}

#[test]
fn with_media_copied_on_add_each_file_of_a_dropped_folder_is_copied() {
    let mut s = Screen::workspace();
    let show = s.dir.path().join("show");
    std::fs::create_dir(&show).unwrap();
    s.picks.borrow_mut().push_back(show.join("s.openlab"));
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    assert!(s.store().workspace().settings.copy_media_on_add);
    let folder = dropped_folder(&s, "Sounds", &["a.wav", "in/b.wav"]);
    // Files alike share one copy.
    wav(&folder.join("in/b.wav"), 2.0);
    s.drop_files(&[folder]);
    let files = |s: &Screen| -> Vec<String> {
        let list = s.store().list(s.window().list).unwrap();
        let of =
            |c: &openlab_core::Cue| c.kind.media().map_or(String::new(), |m| m.as_str().into());
        list.cues.iter().map(of).collect()
    };
    s.until("each plays its copy", |s| {
        files(s) == ["audio/a.wav", "audio/b.wav"]
    });
    assert!(show.join("audio/a.wav").exists() && show.join("audio/b.wav").exists());
}

/// An open pop-up's menu has Return; the sheet's default button does not.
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

/// An engine that has stopped answering keeps no quit, as the Mac's.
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

/// Renumber puts a prefix and a suffix round the numbers, as the Mac's sheet does.
#[test]
fn cues_are_renumbered_with_a_prefix_and_a_suffix() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 5.0]);
    let (first, last) = (title_at(&s, 0), title_at(&s, 1));
    s.click_at(s.row(&first).center(), NONE);
    s.click_at(s.row(&last).center(), Modifiers::SHIFT);
    s.key(CTRL, Key::R);
    let typed = |s: &mut Screen, name: &str, text: &str| {
        let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
        s.click_at(at.center(), NONE);
        s.key_down(CTRL, Key::A, false);
        s.type_text(text);
    };
    typed(&mut s, strings::RENUMBER_START, "10");
    typed(&mut s, strings::RENUMBER_STEP, "5");
    typed(&mut s, strings::RENUMBER_PREFIX, "A");
    typed(&mut s, strings::RENUMBER_SUFFIX, "b");
    s.key(NONE, Key::Enter);
    s.settle();
    let numbers: Vec<_> = (s.window().rows.all().iter())
        .map(|r| s.store().cue(r.cue).unwrap().number.clone().unwrap())
        .collect();
    assert_eq!(numbers, ["A10b", "A15b"]);
}

/// A show asked for by another path to its file is the one open: its window comes forward.
#[cfg(unix)]
#[test]
fn an_open_show_asked_for_through_a_link_comes_forward() {
    let mut s = Screen::workspace();
    let show = s.dir.path().join("Tonight.openlab");
    s.picks.borrow_mut().push_back(show);
    s.key(CTRL | Modifiers::SHIFT, Key::S);
    s.until("the save", |s| s.store().document.path.is_some());
    let link = s.dir.path().join("link");
    std::os::unix::fs::symlink(s.dir.path(), &link).unwrap();
    s.commands.clear();
    s.hand_over(vec![link.join("Tonight.openlab")]);
    s.until("its window", |s| {
        s.commands.contains(&egui::ViewportCommand::Focus)
    });
    assert_eq!(s.h.state().windows().len(), 1);
}

// Video effects and blend modes (VID-10): the Video FX tabs, on the show the macOS app's tests open.

/// The cues of `mac/TestShows/VideoEffects`, by row.
const BACKDROP: usize = 0;
const GHOST: usize = 1;
const FADE_OF_GHOST: usize = 2;
const FADE_OF_BACKDROP: usize = 3;
const TITLE: usize = 4;
const ODD_FADE: usize = 5;
const RELATIVE_FADE: usize = 6;

fn pictures_show(size: eframe::egui::Vec2) -> Screen {
    let mut s = Screen::with(
        Look {
            size: size.into(),
            ..Look::default()
        },
        tempfile::tempdir().unwrap(),
    );
    let file = s.dir.path().join("VideoEffects.openlab");
    let saved = include_str!("../../../../mac/TestShows/VideoEffects/VideoEffects.openlab");
    std::fs::write(&file, saved).unwrap();
    s.hand_over(vec![file]);
    s.until("the show", |s| {
        !s.h.state().windows().is_empty() && s.row_names().len() == 7
    });
    s.settle();
    s
}

/// The show with the Video FX tab of the cue in `row`.
fn pictures(row: usize) -> Screen {
    let mut s = pictures_show(openlab_app::ui::window::DEFAULT_SIZE);
    video_fx(&mut s, row);
    s
}

fn video_fx(s: &mut Screen, row: usize) {
    choose(s, row);
    tab(s, "Video FX");
}

fn pictures_of(s: &Screen, row: usize) -> Vec<Effect> {
    let cue = s.store().cue(cue_at(s, row)).unwrap();
    cue.kind
        .picture_effects()
        .map_or_else(Vec::new, |e| e.to_vec())
}

fn picture_number(s: &Screen, row: usize, effect: usize, key: &str) -> f64 {
    openlab_app::effects::number(&pictures_of(s, row)[effect], key)
}

fn blend_of(s: &Screen, row: usize) -> openlab_core::BlendMode {
    let cue = s.store().cue(cue_at(s, row)).unwrap();
    cue.kind.picture_look().unwrap().blend_mode
}

/// Presses the row of the effect named `name`, away from its buttons.
fn choose_effect(s: &mut Screen, name: &str) {
    let row = s.h.get_by_role_and_label(Role::ListItem, name).rect();
    s.click_at(row.center(), NONE);
    s.settle();
}

fn is_chosen(s: &Screen, name: &str) -> bool {
    let row = s.h.get_by_role_and_label(Role::ListItem, name);
    row.accesskit_node().toggled() == Some(eframe::egui::accesskit::Toggled::True)
}

/// Whether some words drawn hold `part`.
fn shows_words(s: &Screen, part: &str) -> bool {
    s.drawn().iter().any(|(words, _)| words.contains(part))
}

/// Turns the wheel down over `at`.
fn wheel_down(s: &mut Screen, at: eframe::egui::Pos2, points: f32) {
    s.point(at);
    s.h.event(Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: eframe::egui::vec2(0.0, -points),
        phase: eframe::egui::TouchPhase::Move,
        modifiers: NONE,
        source: eframe::egui::MouseWheelSource::Wheel,
    });
    for _ in 0..20 {
        s.frame();
    }
}

/// Turns the wheel over a Fade's effects until the setting `name` is in view.
fn bring_up(s: &mut Screen, name: &str) {
    let foot = s.h.ctx.content_rect().height() - 36.0 - 30.0;
    for _ in 0..40 {
        let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
        if at.bottom() < foot {
            return;
        }
        wheel_down(s, pos2(at.center().x, foot - 60.0), 40.0);
    }
    panic!("{name} is not reached");
}

/// Chooses `item` in the pop-up a screen reader calls `popup`.
fn pick(s: &mut Screen, popup: &str, item: &str) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, popup).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    let at = s.h.get_by_role_and_label(Role::Button, item).rect();
    s.click_at(at.center(), NONE);
    s.settle();
}

fn is_ticked(s: &Screen, name: &str) -> bool {
    let tick = s.h.get_by_role_and_label(Role::CheckBox, name);
    tick.accesskit_node().toggled() == Some(eframe::egui::accesskit::Toggled::True)
}

/// Whether the box of the setting `name` is drawn in the colour of one a Fade moves.
fn stands_out(s: &Screen, name: &str) -> bool {
    use eframe::egui::Shape;
    let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
    s.h.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, Shape::Rect(drawn)
            if drawn.fill == openlab_app::ui::theme::TICKED && drawn.rect.contains(at.center()))
    })
}

fn click_tick(s: &mut Screen, name: &str) {
    let at = s.h.get_by_role_and_label(Role::CheckBox, name).rect();
    s.click_at(at.center(), NONE);
    s.settle();
}

fn problem_of(s: &Screen, row: usize) -> String {
    let problems = s.store().problems(cue_at(s, row));
    let words = problems
        .iter()
        .map(|p| strings::problem(p, "fade", &|_| String::new()));
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn video_flow_1_adding_the_colour_effect_shows_a_ticked_chosen_row_and_its_controls_and_undo_removes_it()
 {
    let mut s = pictures(BACKDROP);
    assert!(s.shows("This cue has no effects."));
    s.click("Add an Effect");
    s.settle();
    for kind in [
        "Exposure",
        "Gamma",
        "Tint",
        "Invert",
        "Temperature",
        "Shutter",
        "Blur",
        "Sharpen",
        "Bloom",
        "Drop Shadow",
    ] {
        assert!(s.shows(kind), "{kind}");
    }
    assert!(!s.shows("Reverb"), "a sound's effect is not a picture's");
    s.click("Colour");
    s.settle();
    let own = pictures_of(&s, BACKDROP);
    assert_eq!(
        own.iter().map(Effect::kind).collect::<Vec<_>>(),
        [Some(EffectKind::Colour)]
    );
    assert!(is_ticked(&s, "Colour on"));
    assert!(is_chosen(&s, "Colour"));
    assert!(!s.shows("Open Colour"), "no window: its controls are here");
    assert_eq!(box_shows(&s, "Saturation"), "1.00");
    let row = s.h.get_by_role_and_label(Role::ListItem, "Colour").rect();
    let value =
        s.h.get_by_role_and_label(Role::TextInput, "Saturation")
            .rect();
    assert!(row.right() < value.left(), "{row:?} {value:?}");

    s.key(CTRL, Key::Z);
    s.until("undone", |s| pictures_of(s, BACKDROP).is_empty());
    s.settle();
    assert!(s.shows("This cue has no effects."));
    assert!(!s.shows("Reset Colour"));
}

#[test]
fn video_flow_1_at_the_least_window_names_shorten_buttons_stay_and_the_controls_scroll() {
    let mut s = pictures_show(openlab_app::ui::window::MIN_SIZE);
    s.menu(strings::menu::VIEW, strings::menu::SIDEBAR);
    s.settle();
    // The list shows one row here: the second is chosen by its key.
    choose(&mut s, BACKDROP);
    s.key(NONE, Key::ArrowDown);
    tab(&mut s, "Video FX");
    // The divider dragged down as far as it goes: the least inspector.
    let edge = s.at("Basics").top() - 3.0;
    s.drag(pos2(300.0, edge), pos2(300.0, edge + 200.0));
    assert!(s.at("Basics").top() > edge + 40.0, "a short inspector");
    let long = "A plug-in with a long name from another computer";
    let first = s.h.get_by_role_and_label(Role::ListItem, "Colour").rect();
    wheel_down(&mut s, first.center(), 200.0);
    let row = s.h.get_by_role_and_label(Role::ListItem, long).rect();
    let remove = s.h.get_by_label(&format!("Take {long} off")).rect();
    assert!(row.contains_rect(remove), "{remove:?} in {row:?}");
    let reset = s.h.get_by_label("Reset Colour").rect();
    let value =
        s.h.get_by_role_and_label(Role::TextInput, "Brightness")
            .rect();
    let slider = s.h.get_by_label("Brightness, slider").rect();
    assert!(
        row.right() < value.left() && value.width() >= 60.0,
        "{value:?}"
    );
    assert!(
        value.right() < slider.left() && slider.width() >= 36.0,
        "{slider:?}"
    );
    assert!(
        slider.right() <= reset.right() + 1.0,
        "{slider:?} {reset:?}"
    );

    // The last setting is reached by the wheel.
    let was =
        s.h.get_by_role_and_label(Role::TextInput, "Saturation")
            .rect();
    wheel_down(&mut s, value.center(), 60.0);
    let now =
        s.h.get_by_role_and_label(Role::TextInput, "Saturation")
            .rect();
    assert!(now.top() < was.top(), "{was:?} {now:?}");
}

/// A Text cue is played, as it needs no file: the edits are the same ones.
#[test]
fn video_flow_2_saturation_dragged_to_nothing_while_the_cue_plays_is_live_and_one_undo_step() {
    let mut s = pictures(TITLE);
    s.click("Add an Effect");
    s.settle();
    s.click("Colour");
    s.settle();
    s.right_click_at(s.row(&s.row_names()[TITLE].clone()).center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, TITLE), WireCueState::Running);
    video_fx(&mut s, TITLE);

    let slider = s.h.get_by_label("Saturation, slider").rect();
    let from = pos2(
        slider.left() + 7.0 + (slider.width() - 14.0) / 4.0,
        slider.center().y,
    );
    s.point(from);
    s.button(from, true);
    s.point(pos2(from.x - 8.0, from.y));
    s.settle();
    let during = picture_number(&s, TITLE, 0, "saturation");
    assert!(
        during < 1.0 && during > 0.0,
        "sent before the release: {during}"
    );
    let end = pos2(slider.left() - 30.0, from.y);
    s.point(end);
    s.button(end, false);
    s.settle();
    assert_eq!(
        picture_number(&s, TITLE, 0, "saturation"),
        0.0,
        "the last value"
    );
    assert_eq!(box_shows(&s, "Saturation"), "0.00");
    assert_eq!(run_of(&s, TITLE), WireCueState::Running);
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| {
        picture_number(s, TITLE, 0, "saturation") == 1.0
    });

    type_value(&mut s, "Saturation", "9", Key::Enter);
    assert_eq!(picture_number(&s, TITLE, 0, "saturation"), 4.0);
    type_value(&mut s, "Saturation", "grey", Key::Enter);
    assert_eq!(box_shows(&s, "Saturation"), "4.00");
    assert!(s.shows("Saturation: that is not a number."));
}

#[test]
fn video_flow_3_an_effect_unticked_and_one_dragged_above_it_survive_save_and_reopen() {
    let mut s = pictures(GHOST);
    let was: Vec<_> = pictures_of(&s, GHOST).iter().map(|e| e.id).collect();
    click_tick(&mut s, "Colour on");
    assert!(!pictures_of(&s, GHOST)[0].on);
    let tint = s.h.get_by_role_and_label(Role::ListItem, "Tint").rect();
    let colour = s.h.get_by_role_and_label(Role::ListItem, "Colour").rect();
    s.drag(tint.center(), pos2(tint.center().x, colour.top() - 4.0));
    s.settle();
    let moved: Vec<_> = pictures_of(&s, GHOST).iter().map(|e| e.id).collect();
    assert_eq!(moved, [was[1], was[0], was[2], was[3]]);
    assert!(is_chosen(&s, "Tint"), "the one pressed, where it went");
    assert!(s.shows("Amount"));

    let held = pictures_of(&s, GHOST);
    s.key(CTRL, Key::S);
    s.until("saved", |s| !s.store().document.dirty);
    let file = s.dir.path().join("VideoEffects.openlab");
    s.key(CTRL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    s.hand_over(vec![file]);
    s.until("open again", |s| {
        !s.h.state().windows().is_empty() && s.row_names().len() == 7
    });
    assert_eq!(pictures_of(&s, GHOST), held);
    assert_eq!(blend_of(&s, GHOST), openlab_core::BlendMode::Screen);
}

#[test]
fn video_flow_4_reset_returns_only_the_chosen_effect_and_removing_it_chooses_the_next() {
    let mut s = pictures(GHOST);
    let before = pictures_of(&s, GHOST);
    s.click("Reset Colour");
    s.settle();
    let now = pictures_of(&s, GHOST);
    let fresh = Effect::new(before[0].id, EffectKind::Colour);
    assert_eq!(now[0], fresh);
    assert_eq!(now[1..], before[1..]);
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| pictures_of(s, GHOST) == before);
    s.settle();
    s.click("Take Colour off");
    s.settle();
    assert_eq!(pictures_of(&s, GHOST), before[1..]);
    assert!(is_chosen(&s, "Tint"));
    assert_eq!(box_shows(&s, "Amount"), "0.80");
}

#[test]
fn a_tints_colour_is_one_swatch_off_while_sepia_and_an_unknown_effect_has_no_controls() {
    let mut s = pictures(GHOST);
    choose_effect(&mut s, "Tint");
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, "Red")
            .is_none()
    );
    let swatch = |s: &Screen| {
        let well = s.h.get_by_role_and_label(Role::ColorWell, "Colour");
        !well.accesskit_node().is_disabled()
    };
    assert!(swatch(&s));
    pick(&mut s, "Tint with", "Sepia");
    assert_eq!(picture_number(&s, GHOST, 1, "mode"), 0.0);
    assert!(!swatch(&s));
    choose_effect(&mut s, "A plug-in with a long name from another computer");
    assert!(shows_words(&s, "no controls for this effect"));
    assert!(!s.shows("Reset Tint"));
}

#[test]
fn video_flow_5_the_blend_menu_sets_multiply_in_one_undo_step_while_the_cue_plays() {
    use openlab_core::BlendMode;
    let mut s = pictures(TITLE);
    s.right_click_at(s.row(&s.row_names()[TITLE].clone()).center());
    s.click(strings::ROW_MOVE_PLAYHEAD);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.5);
    video_fx(&mut s, TITLE);
    assert_eq!(shown_in(&s, "Blend:"), "Normal");
    pick(&mut s, "Blend:", "Multiply");
    assert_eq!(blend_of(&s, TITLE), BlendMode::Multiply);
    assert_eq!(shown_in(&s, "Blend:"), "Multiply");
    assert_eq!(run_of(&s, TITLE), WireCueState::Running);
    s.key(CTRL, Key::Z);
    s.until("undone", |s| blend_of(s, TITLE) == BlendMode::Normal);
    // Every mode has a name of its own and is one the engine takes.
    let mut names = std::collections::HashSet::new();
    for value in BlendMode::ALL {
        assert!(names.insert(strings::effects::blend(value)), "{value:?}");
        s.edit(openlab_core::Command::SetCueProperty {
            id: cue_at(&s, TITLE),
            property: openlab_core::CueProperty::BlendMode { value },
        });
        s.settle();
        assert_eq!(blend_of(&s, TITLE), value);
    }
}

#[test]
fn video_flow_9_a_fade_takes_its_targets_effects_moves_the_ticked_number_and_says_when_one_is_gone()
{
    let mut s = pictures(FADE_OF_GHOST);
    let target = pictures_of(&s, GHOST);
    assert!(
        s.h.query_by_role_and_label(Role::CheckBox, "Colour on")
            .is_none()
    );
    s.click("Take Settings from Target");
    s.settle();
    let taken = pictures_of(&s, FADE_OF_GHOST);
    let ids = |list: &[Effect]| list.iter().map(|e| e.id).collect::<Vec<_>>();
    assert_eq!(ids(&taken), ids(&target[..3]), "but the one openLab lacks");
    assert!(taken.iter().all(|e| e.on && e.ticked().next().is_none()));
    assert_eq!(picture_number(&s, FADE_OF_GHOST, 0, "brightness"), 0.25);
    click_tick(&mut s, "Fade Brightness");
    assert!(is_ticked(&s, "Fade Brightness"));
    type_value(&mut s, "Brightness", "-0.4", Key::Enter);
    let held = &pictures_of(&s, FADE_OF_GHOST)[0];
    assert_eq!(held.ticked().collect::<Vec<_>>(), ["brightness"]);
    assert_eq!(picture_number(&s, FADE_OF_GHOST, 0, "brightness"), -0.4);
    s.until("something to fade", |s| {
        problem_of(s, FADE_OF_GHOST).is_empty()
    });
    assert_eq!(pictures_of(&s, GHOST), target, "the target's own stay");

    // A choice has no tick and is the target's, read only.
    bring_up(&mut s, "Amount");
    assert_eq!(shown_in(&s, "Tint with"), "Colour");
    let mode = s.h.get_by_role_and_label(Role::ComboBox, "Tint with");
    assert!(mode.accesskit_node().is_disabled());
    assert!(
        s.h.query_by_role_and_label(Role::CheckBox, "Fade Tint with")
            .is_none()
    );

    video_fx(&mut s, FADE_OF_BACKDROP);
    assert!(s.shows("There are no video effects to fade."));

    video_fx(&mut s, GHOST);
    s.click("Take Colour off");
    s.settle();
    s.until("the fade is broken", |s| {
        problem_of(s, FADE_OF_GHOST).contains("a picture effect its target no longer has")
    });
    video_fx(&mut s, FADE_OF_GHOST);
    // After those the target has.
    let over = s.h.get_by_role_and_label(Role::TextInput, "Amount").rect();
    wheel_down(&mut s, over.center(), 600.0);
    assert!(shows_words(&s, "no longer on the target"));
    s.click("Take Colour off");
    s.settle();
    assert_eq!(ids(&pictures_of(&s, FADE_OF_GHOST)), ids(&target[1..3]));
}

/// The Fade is of the Text cue, which plays without a file.
#[test]
fn video_flow_9_go_on_a_fade_of_one_ticked_number_runs_it_for_its_duration() {
    let mut s = pictures(TITLE);
    s.click("Add an Effect");
    s.settle();
    s.click("Colour");
    s.settle();
    let title = cue_at(&s, TITLE);
    s.edit(openlab_core::Command::SetCueProperty {
        id: cue_at(&s, FADE_OF_BACKDROP),
        property: openlab_core::CueProperty::Target { value: Some(title) },
    });
    s.settle();
    video_fx(&mut s, FADE_OF_BACKDROP);
    // The first tick adds the Fade's entry, which moves that number alone.
    click_tick(&mut s, "Fade Brightness");
    let held = pictures_of(&s, FADE_OF_BACKDROP);
    assert_eq!(held[0].ticked().collect::<Vec<_>>(), ["brightness"]);
    assert!(held[0].on);
    type_value(&mut s, "Brightness", "-1", Key::Enter);
    let start = |s: &mut Screen, row: usize| {
        s.right_click_at(s.row(&s.row_names()[row].clone()).center());
        s.click(strings::ROW_MOVE_PLAYHEAD);
        s.settle();
        s.key(NONE, Key::Space);
    };
    start(&mut s, TITLE);
    s.advance(0.5);
    start(&mut s, FADE_OF_BACKDROP);
    s.advance(1.0);
    assert_eq!(run_of(&s, FADE_OF_BACKDROP), WireCueState::Running);
    s.advance(2.5);
    s.until("the fade is done", |s| {
        run_of(s, FADE_OF_BACKDROP) == WireCueState::Idle
    });
    assert_eq!(run_of(&s, TITLE), WireCueState::Running);
    assert_eq!(
        picture_number(&s, TITLE, 0, "brightness"),
        0.0,
        "the show is as it was"
    );
}

#[test]
fn a_fade_flags_a_value_out_of_range_and_taking_from_the_target_switches_an_entry_on() {
    let mut s = pictures(ODD_FADE);
    assert!(shows_words(&s, "so the fade uses 0.00"));
    assert_eq!(box_shows(&s, "Contrast"), "-0.50", "the number held");
    assert!(shows_words(&s, "switched off, nothing moves"));
    assert!(shows_words(&s, "no longer on the target"));
    s.click("Take Settings from Target");
    s.settle();
    let taken = pictures_of(&s, ODD_FADE);
    assert_eq!(taken.len(), 3);
    assert!(taken[1].on);
    assert_eq!(taken[1].ticked().collect::<Vec<_>>(), ["amount"]);
    assert_eq!(picture_number(&s, ODD_FADE, 0, "contrast"), 1.5);
    assert!(!shows_words(&s, "out of range"));
    s.until("mended", |s| problem_of(s, ODD_FADE).is_empty());
}

#[test]
fn a_tick_on_an_entry_that_is_off_switches_it_on_in_one_step() {
    let mut s = pictures(ODD_FADE);
    bring_up(&mut s, "Red");
    let before = pictures_of(&s, ODD_FADE);
    click_tick(&mut s, "Fade Red");
    let now = &pictures_of(&s, ODD_FADE)[1];
    assert!(now.on);
    assert_eq!(now.ticked().collect::<Vec<_>>(), ["red", "amount"]);
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| pictures_of(s, ODD_FADE) == before);
}

#[test]
fn a_relative_fade_adds_signed_amounts_and_a_mode_change_keeps_and_flags_them() {
    let mut s = pictures(RELATIVE_FADE);
    assert_eq!(box_shows(&s, "Brightness"), "-0.25");
    type_value(&mut s, "Contrast", "-0.5", Key::Enter);
    click_tick(&mut s, "Fade Contrast");
    assert_eq!(picture_number(&s, RELATIVE_FADE, 0, "contrast"), -0.5);
    assert!(!shows_words(&s, "out of range"));
    assert_eq!(problem_of(&s, RELATIVE_FADE), "");
    // An amount past the width of the range is held at it.
    type_value(&mut s, "Brightness", "-9", Key::Enter);
    assert_eq!(picture_number(&s, RELATIVE_FADE, 0, "brightness"), -2.0);
    // An effect it holds nothing for yet starts at no change.
    assert_eq!(box_shows(&s, "Amount"), "0.00");

    tab(&mut s, "Geometry");
    pick(&mut s, strings::FADE_MODE, "Absolute");
    tab(&mut s, "Video FX");
    assert_eq!(
        picture_number(&s, RELATIVE_FADE, 0, "contrast"),
        -0.5,
        "kept"
    );
    assert!(shows_words(&s, "so the fade uses 0.00"));
    assert!(shows_words(&s, "so the fade uses -1.00"));
}

#[test]
fn video_flow_10_a_text_cue_has_the_same_tab() {
    let mut s = pictures(TITLE);
    s.click("Add an Effect");
    s.settle();
    s.click("Exposure");
    s.settle();
    let kinds: Vec<_> = pictures_of(&s, TITLE).iter().map(Effect::kind).collect();
    assert_eq!(kinds, [Some(EffectKind::Exposure)]);
    assert!(s.shows("Exposure, slider"));
    pick(&mut s, "Blend:", "Overlay");
    assert_eq!(blend_of(&s, TITLE), openlab_core::BlendMode::Overlay);
    assert_eq!(pictures_of(&s, TITLE).len(), 1);
}

#[test]
fn video_flow_13_several_cues_have_no_tab_and_show_mode_only_reads() {
    let mut s = pictures(GHOST);
    let first = s.row(&s.row_names()[BACKDROP].clone()).center();
    s.click_at(first, CTRL);
    s.settle();
    assert_eq!(s.selected().len(), 2);
    assert!(s.h.query_by_role_and_label(Role::Tab, "Video FX").is_none());

    video_fx(&mut s, GHOST);
    choose_effect(&mut s, "Tint");
    // The inspector stays on show in a window of its own, as Show Mode hides the docked one.
    s.click(strings::POP_OUT);
    s.settle();
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.settle();
    tab(&mut s, "Basics");
    tab(&mut s, "Video FX");
    assert!(is_chosen(&s, "Tint"), "the tab opens in Show Mode");
    choose_effect(&mut s, "Colour");
    assert!(is_chosen(&s, "Colour"), "another can be read");
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.settle();
    let slider = s.h.get_by_label("Contrast, slider").rect();
    let from = slider.center();
    s.point(from);
    s.button(from, true);
    s.point(pos2(from.x + 10.0, from.y));
    s.settle();
    assert!(picture_number(&s, GHOST, 0, "contrast") > 1.5, "live");
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.settle();
    assert!(s.h.state().client.docs()[0].show_mode());
    let held = pictures_of(&s, GHOST);
    s.point(pos2(slider.left(), from.y));
    s.button(pos2(slider.left(), from.y), false);
    s.settle();
    assert_eq!(pictures_of(&s, GHOST), held, "the drag was let go");
    for (role, name) in [
        (Role::TextInput, "Contrast"),
        (Role::ComboBox, "Blend:"),
        (Role::CheckBox, "Colour on"),
        (Role::Button, "Reset Colour"),
        (Role::Button, "Take Colour off"),
    ] {
        let node = s.h.get_by_role_and_label(role, name);
        assert!(node.accesskit_node().is_disabled(), "{name}");
    }
    let row = s.h.get_by_role_and_label(Role::ListItem, "Tint").rect();
    s.drag(row.center(), pos2(row.center().x, row.top() - 60.0));
    s.settle();
    assert_eq!(pictures_of(&s, GHOST), held);
    assert!(is_chosen(&s, "Tint"), "another can be read");
    assert_eq!(box_shows(&s, "Amount"), "0.80");
}

#[test]
fn video_flow_14_an_effect_openlab_lacks_is_named_in_its_row_and_kept_by_an_edit_and_a_save() {
    let mut s = pictures(GHOST);
    let name = "A plug-in with a long name from another computer";
    assert!(s.shows(name));
    assert!(shows_words(&s, "not in this openLab"));
    let before = pictures_of(&s, GHOST)[3].clone();
    click_tick(&mut s, "Green or Blue Key on");
    assert!(pictures_of(&s, GHOST)[2].on);
    s.key(CTRL, Key::S);
    s.until("saved", |s| !s.store().document.dirty);
    assert_eq!(pictures_of(&s, GHOST)[3], before);
    let saved = std::fs::read_to_string(s.dir.path().join("VideoEffects.openlab")).unwrap();
    assert!(saved.contains(name) && saved.contains("a.b"));
}

/// A show the Mac app saved, its words on a stage set to multiply and given the movie's effects: the
/// tab shows the same list, order and values, Warnings names the one openLab lacks, the cue runs, and a
/// save keeps them all. No stage host is needed: what is drawn is the engine's own tests'.
#[test]
fn video_flow_14_a_show_saved_on_the_mac_opens_with_the_same_picture_effects_and_blend_mode() {
    let saved = include_str!("../../../../mac/TestShows/VideoEffects/VideoEffects.openlab");
    let mut show: serde_json::Value = serde_json::from_str(saved).unwrap();
    let workspace = if show.get("workspace").is_some() {
        &mut show["workspace"]
    } else {
        &mut show
    };
    let cues = workspace["cue_lists"][0]["cues"].as_array_mut().unwrap();
    let list = cues[GHOST]["kind"]["picture_effects"].clone();
    cues[TITLE]["kind"]["picture_effects"] = list;
    cues[TITLE]["kind"]["blend_mode"] = "multiply".into();
    let saved = show.to_string();

    let mut s = Screen::with(Look::default(), tempfile::tempdir().unwrap());
    let file = s.dir.path().join("Moved.openlab");
    std::fs::write(&file, &saved).unwrap();
    s.hand_over(vec![file.clone()]);
    s.until("the show", |s| {
        !s.h.state().windows().is_empty() && s.row_names().len() == 7
    });
    s.settle();
    let name = "A plug-in with a long name from another computer";
    let as_saved = |s: &mut Screen| {
        for (row, blend) in [(GHOST, "Screen"), (TITLE, "Multiply")] {
            video_fx(s, row);
            assert_eq!(shown_in(s, "Blend:"), blend);
            let names = ["Colour", "Tint", "Green or Blue Key", name];
            let tops = names.map(|n| s.h.get_by_role_and_label(Role::ListItem, n).rect().top());
            assert!(tops.is_sorted(), "{tops:?}");
            let on = names[..3].iter().map(|n| is_ticked(s, &format!("{n} on")));
            assert_eq!(on.collect::<Vec<_>>(), [true, true, false]);
            choose_effect(s, "Colour");
            assert_eq!(box_shows(s, "Contrast"), "1.50");
            choose_effect(s, "Tint");
            assert_eq!(box_shows(s, "Amount"), "0.80");
            assert!(shows_words(s, "not in this openLab"));
        }
        let warning = format!("effect \u{201c}{name}\u{201d} is not one this openLab has");
        assert!(warnings_say_part(s, &warning));
    };
    as_saved(&mut s);

    choose(&mut s, TITLE);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(run_of(&s, TITLE), WireCueState::Running);
    // Something to save that is no effect.
    s.edit(Command::SetCueProperty {
        id: cue_at(&s, TITLE),
        property: CueProperty::Flagged { value: true },
    });
    saved_and_opened(&mut s, "Moved");
    let now = std::fs::read_to_string(&file).unwrap();
    let field = "picture_effects";
    assert_eq!(effects_saved(&now, field), effects_saved(&saved, field));
    as_saved(&mut s);
}

/// A QLab workspace with effects and blend modes: the import keeps none (how QLab stores one is not
/// known) and its notes name each with its cue; the cues are there, with Normal and no effects.
#[test]
fn video_flow_18_an_imports_effects_and_blend_modes_are_named_in_its_notes() {
    use strings::settings as words;
    let mut s = Screen::new();
    let file = s.dir.path().join("effects.qlab5");
    let bytes = include_bytes!("../../../fuzz/qlab-seeds/effects.bin");
    std::fs::write(&file, bytes).unwrap();
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_CREATE));
    s.click(words::QLAB_CREATE);
    s.until("the notes", |s| s.shows(words::QLAB_NOTES_DONE));
    assert!(shows_words(&s, "effects were not kept"));
    let saved = s.dir.path().join("notes.txt");
    s.picks.borrow_mut().push_back(saved.clone());
    s.click(words::QLAB_NOTES_SAVE);
    s.until("the notes are written", |_| saved.exists());
    let notes = std::fs::read_to_string(&saved).unwrap();
    for named in [
        "\u{201c}Soft Look / unit\u{201d}, \u{201c}Deep Look\u{201d}",
        "Its audio effects were not kept: \u{201c}Echo\u{201d}.",
        "patch \u{201c}Main\u{201d} were not kept: \u{201c}Reverb A\u{201d}.",
        "Its blend mode (number 7 in QLab's file) was not kept, so it is Normal.",
    ] {
        assert!(notes.contains(named), "{named} in {notes}");
    }
    s.click(words::QLAB_NOTES_DONE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.settle();
    let video = (0..s.row_names().len()).find(|row| {
        let cue = s.store().cue(cue_at(&s, *row)).unwrap();
        cue.kind.picture_look().is_some()
    });
    let video = video.expect("a Video cue");
    video_fx(&mut s, video);
    assert_eq!(shown_in(&s, "Blend:"), "Normal");
    assert!(pictures_of(&s, video).is_empty());
}

#[test]
fn a_value_typed_and_not_entered_goes_to_its_own_effect_when_another_or_another_cue_is_chosen() {
    let mut s = pictures(GHOST);
    let tint = pictures_of(&s, GHOST)[1].clone();
    leave_typed(&mut s, "Contrast", "2.5");
    choose_effect(&mut s, "Tint");
    assert_eq!(picture_number(&s, GHOST, 0, "contrast"), 2.5);
    assert_eq!(pictures_of(&s, GHOST)[1], tint);
    leave_typed(&mut s, "Amount", "0.3");
    choose(&mut s, TITLE);
    assert_eq!(picture_number(&s, GHOST, 1, "amount"), 0.3);
    // Esc drops what is typed.
    video_fx(&mut s, GHOST);
    leave_typed(&mut s, "Amount", "0.9");
    s.key(NONE, Key::Escape);
    s.settle();
    assert_eq!(box_shows(&s, "Amount"), "0.30");
    assert_eq!(picture_number(&s, GHOST, 1, "amount"), 0.3);
}

fn inspector_window(s: &Screen) -> Rect {
    use openlab_app::ui::tool_window::{Tool, Which};
    let window = ("tool window", s.window().key.0, Which::of(Tool::Inspector));
    let window = egui::Id::unique(window);
    s.h.ctx.memory(|m| m.area_rect(window)).unwrap()
}

/// The inspector's own window made as small as it goes and larger again: the controls have no
/// room on the way and are left out, and nothing panics.
#[test]
fn the_tab_in_the_inspectors_window_is_drawn_at_every_size_of_it() {
    let mut s = pictures(GHOST);
    choose_effect(&mut s, "Tint");
    s.click(strings::POP_OUT);
    s.settle();
    let window = inspector_window(&s);
    let corner = window.max - egui::vec2(2.0, 2.0);
    s.drag(corner, window.min);
    let small = inspector_window(&s);
    assert!(small.width() < window.width() - 100.0, "{small:?}");
    let corner = small.max - egui::vec2(2.0, 2.0);
    s.drag(corner, window.max);
    assert!(is_chosen(&s, "Tint"));
    assert_eq!(box_shows(&s, "Amount"), "0.80");
}

/// A name too long for its row is cut, what is wrong with the effect stays readable, and the
/// button that takes it off is whole and works, whatever tabs were shown before.
#[test]
fn a_long_effect_name_is_cut_and_its_button_stays_whole_after_other_cues_were_shown() {
    let mut s = pictures(FADE_OF_GHOST);
    for row in [ODD_FADE, GHOST, FADE_OF_GHOST, GHOST] {
        video_fx(&mut s, row);
    }
    let long = "A plug-in with a long name from another computer";
    let row = s.h.get_by_role_and_label(Role::ListItem, long).rect();
    let add = s.at("Add an Effect");
    assert!(row.right() <= add.right() + 1.0, "{row:?} under {add:?}");
    let remove = s.h.get_by_label(&format!("Take {long} off")).rect();
    assert!(row.contains_rect(remove), "{remove:?} in {row:?}");
    let cut = |(words, at): &(String, Rect)| {
        words.starts_with("A plug") && words.ends_with('\u{2026}') && at.right() < remove.left()
    };
    assert!(s.drawn().iter().any(cut), "the name");
    let whole =
        |(words, at): &(String, Rect)| words == "not in this openLab" && row.contains_rect(*at);
    assert!(s.drawn().iter().any(whole), "what is wrong");
    // The whole name is the cut one's tooltip.
    let before = s.h.query_all_by_label(long).count();
    s.h.event(Event::PointerMoved(pos2(
        remove.left() - 30.0,
        remove.center().y,
    )));
    for _ in 0..90 {
        s.frame();
    }
    assert!(s.h.query_all_by_label(long).count() > before, "its tooltip");

    s.click(&format!("Take {long} off"));
    s.settle();
    assert_eq!(pictures_of(&s, GHOST).len(), 3);
}

/// An effect added at the foot of a list longer than its room comes wholly into view.
#[test]
fn an_effect_added_out_of_view_scrolls_its_row_into_view() {
    let mut s = pictures(GHOST);
    for kind in ["Exposure", "Gamma", "Invert", "Shutter"] {
        s.click("Add an Effect");
        s.settle();
        s.click(kind);
        s.settle();
    }
    for _ in 0..30 {
        s.frame();
    }
    assert_eq!(pictures_of(&s, GHOST).len(), 8);
    let last = s.h.get_by_role_and_label(Role::ListItem, "Shutter").rect();
    let foot = s.h.ctx.content_rect().height() - 36.0 - 22.0;
    assert!(last.bottom() <= foot, "{last:?} over {foot}");
    let first = s.h.get_by_role_and_label(Role::ListItem, "Colour").rect();
    assert!(
        first.top() < s.at("Add an Effect").bottom(),
        "{first:?} went up"
    );
}

/// Every effect a Fade can move is there at once, in the target's order, each number's box before
/// its slider; a ticked number's box stands out.
#[test]
fn a_fades_effects_stand_one_under_the_other_in_the_targets_order() {
    let mut s = pictures(FADE_OF_GHOST);
    let top = |role, name: &str| s.h.get_by_role_and_label(role, name).rect().top();
    let places = [
        top(Role::Heading, "Colour"),
        top(Role::TextInput, "Saturation"),
        top(Role::Heading, "Tint"),
        top(Role::TextInput, "Amount"),
        top(Role::Heading, "Green or Blue Key"),
        top(Role::TextInput, "Spill removal"),
        top(
            Role::Heading,
            "A plug-in with a long name from another computer",
        ),
    ];
    assert!(places.windows(2).all(|w| w[0] < w[1]), "{places:?}");
    let value =
        s.h.get_by_role_and_label(Role::TextInput, "Brightness")
            .rect();
    let slider = s.h.get_by_label("Brightness, slider").rect();
    let tick =
        s.h.get_by_role_and_label(Role::CheckBox, "Fade Brightness")
            .rect();
    assert!(tick.right() < value.left() && value.right() < slider.left());
    // The rate of a Video cue is on this tab too, and nothing here chooses an effect.
    assert!(
        s.h.query_by_role_and_label(Role::CheckBox, strings::FADE_RATE)
            .is_some()
    );
    assert!(
        s.h.query_by_role_and_label(Role::ListItem, "Tint")
            .is_none()
    );

    assert!(!stands_out(&s, "Brightness"));
    click_tick(&mut s, "Fade Brightness");
    assert!(stands_out(&s, "Brightness"), "ticked, its box is coloured");
    assert!(!stands_out(&s, "Contrast"), "no other's is");
    click_tick(&mut s, "Fade Brightness");
    assert!(!stands_out(&s, "Brightness"));
}

/// Paste Properties, every box ticked: the picture's effects and blend mode of a Video cue go onto
/// a Text cue, in one undo step; a Fade's onto a Fade.
#[test]
fn video_effects_and_the_blend_mode_are_pasted_from_one_cue_onto_another() {
    let mut s = pictures(GHOST);
    let paste = |s: &mut Screen, from: usize, to: usize| {
        choose(s, from);
        s.copy();
        choose(s, to);
        s.menu(
            strings::menu::EDIT,
            strings::action(openlab_app::ui::actions::Action::PasteProperties),
        );
        s.paste();
        assert!(s.shows("Video effects"));
    };
    paste(&mut s, GHOST, TITLE);
    assert!(s.shows("Blend mode"));
    s.key(NONE, Key::A);
    s.click(strings::PASTE_APPLY);
    s.until("pasted", |s| pictures_of(s, TITLE) == pictures_of(s, GHOST));
    assert_eq!(blend_of(&s, TITLE), openlab_core::BlendMode::Screen);
    s.key(CTRL, Key::Z);
    s.until("one undo", |s| pictures_of(s, TITLE).is_empty());
    assert_eq!(blend_of(&s, TITLE), openlab_core::BlendMode::Normal);

    paste(&mut s, ODD_FADE, FADE_OF_GHOST);
    assert!(!s.shows("Blend mode"), "a Fade has none");
    s.key(NONE, Key::A);
    s.click(strings::PASTE_APPLY);
    s.until("pasted", |s| {
        pictures_of(s, FADE_OF_GHOST) == pictures_of(s, ODD_FADE)
    });
}

/// A Fade of a silent picture with nothing ticked is told by the tabs it has.
#[test]
fn a_fade_of_a_silent_picture_that_moves_nothing_names_the_tabs_it_has() {
    let mut s = pictures(FADE_OF_GHOST);
    assert!(s.h.query_by_role_and_label(Role::Tab, "Levels").is_none());
    let id = cue_at(&s, FADE_OF_GHOST);
    let words = "Tick what it is to change on its Geometry, Audio FX or Video FX tab.";
    assert!(tip_says(&mut s, id, words));
}

// A cue list or cart started by its own triggers (docs/protocol.md, `set_cue_list_property`), and the
// list GO is on.

/// Three waits in the workspace's list and a second list, "Other", with "b 1" and "b 2" (30 s waits),
/// the sidebar open, the first list on screen.
fn two_lists(s: &mut Screen) -> openlab_core::CueListId {
    s.add_waits(&[30.0, 30.0, 30.0]);
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    let mut commands = vec![Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    }];
    for n in 0..2 {
        let mut cue = common::cue(n + 101, CueKind::Wait { duration: 30.0 });
        cue.name = format!("b {}", n + 1);
        commands.push(Command::AddCue {
            at: openlab_core::Position {
                list: other,
                parent: None,
                index: n as usize,
            },
            cue,
            auto_number: false,
        });
    }
    s.edit(Command::Transaction { commands });
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    other
}

fn pick_list(s: &mut Screen, name: &str) {
    let at = s.h.get_by_role_and_label(Role::ListItem, name).rect();
    s.click_at(at.center(), NONE);
    s.settle();
}

fn first_list_name(s: &Screen) -> String {
    s.store().workspace().cue_lists[0].name.clone()
}

fn settings_of(s: &Screen, list: openlab_core::CueListId) -> openlab_core::ListSettings {
    (*s.store().list(list).unwrap().settings).clone()
}

fn go_name() -> &'static str {
    strings::action(openlab_app::ui::actions::Action::Go)
}

/// Sets the hotkey of what the Triggers tab shows by pressing `key`.
fn record_hotkey(s: &mut Screen, key: Key) {
    s.click(strings::HOTKEY_SET);
    assert!(s.shows(strings::HOTKEY_PRESS));
    s.key(NONE, key);
    s.settle();
}

#[test]
fn a_lists_hotkey_is_set_on_its_triggers_tab_and_starts_it_while_another_list_stays_on_screen() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    assert!(!checked(&s, strings::HOTKEY_ON));
    record_hotkey(&mut s, Key::F5);
    let set = settings_of(&s, other).triggers;
    assert_eq!(set.hotkey.unwrap().key, "f5");
    assert!(set.hotkey_enabled && checked(&s, strings::HOTKEY_ON));

    let first = first_list_name(&s);
    pick_list(&mut s, &first);
    let shown = s.window().list;
    // Held down, its repeats start nothing more.
    s.key_down(NONE, Key::F5, false);
    s.key_down(NONE, Key::F5, true);
    s.key_down(NONE, Key::F5, true);
    s.until("the list's first cue", |s| playing(s, cue_id(101)));
    assert!(!playing(&s, cue_id(102)), "once for one press");
    assert_eq!(s.window().list, shown, "the operator's list stays");
    // GO stays with the operator, and nothing says it went.
    assert!(!s.shows("GO on "));
    s.key(NONE, Key::Space);
    s.until("GO", |s| playing(s, cue_id(1)));
    // Esc is panic here as everywhere.
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.until("all quiet", |s| !s.store().is_playing());
}

#[test]
fn a_carts_hotkey_loads_its_cues() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::NEW_CART);
    s.settle();
    let cart = s.window().list;
    let mut cue = common::cue(201, CueKind::Wait { duration: 9.0 });
    cue.name = "tile".into();
    cue.cart_position = Some(openlab_core::CartPosition { row: 0, column: 0 });
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: cart,
            parent: None,
            index: 0,
        },
        cue,
        auto_number: false,
    });
    let name = s.store().list(cart).unwrap().name.clone();
    pick_list(&mut s, &name);
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F6);
    s.key(NONE, Key::F6);
    s.settle();
    assert_eq!(s.store().state(cue_id(201)).state, WireCueState::Loaded);
}

/// F7, which no command has, is a list's or a cart's hotkey like any key: with a list window in
/// front too, in Edit and in Show Mode, and it moves no list on screen.
#[test]
fn f7_starts_a_list_or_loads_a_cart_with_a_list_window_in_front_in_edit_and_show_mode() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    s.click(strings::NEW_CART);
    s.settle();
    let cart = s.window().list;
    let mut tile = common::cue(201, CueKind::Wait { duration: 9.0 });
    tile.cart_position = Some(openlab_core::CartPosition { row: 0, column: 0 });
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: cart,
            parent: None,
            index: 0,
        },
        cue: tile,
        auto_number: false,
    });
    let first = first_list_name(&s);
    pick_list(&mut s, &first);
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    // A press in the list window gives it the keys.
    let title = s.row_names()[2].clone();
    let rows = all_at(&s, &title);
    assert_eq!(rows.len(), 2, "the row is in both windows");
    s.click_at(rows[1].center(), NONE);
    s.settle();
    let shown = (s.window().list, s.window().list_windows[0].list);
    // A list goes on from its playhead, so its second cue starts at the second press.
    for (owner, cues, does) in [
        (other, [cue_id(101), cue_id(102)], WireCueState::Running),
        (cart, [cue_id(201); 2], WireCueState::Loaded),
    ] {
        let mut triggers = settings_of(&s, owner).triggers;
        triggers.hotkey = Some(openlab_core::Hotkey {
            key: "f7".into(),
            modifiers: openlab_core::Modifiers::default(),
        });
        triggers.hotkey_enabled = true;
        s.edit(Command::SetCueListProperty {
            id: owner,
            property: openlab_core::CueProperty::Triggers { value: triggers },
        });
        for (show, cue) in [false, true].into_iter().zip(cues) {
            let key = s.window().key;
            s.h.state_mut()
                .client
                .tell(key, Request::SetShowMode { on: show });
            s.until("the mode", |s| s.store().document.show_mode == show);
            assert_eq!(s.store().state(cue).state, WireCueState::Idle);
            s.key(NONE, Key::F7);
            s.settle();
            s.until("what the key does", |s| s.store().state(cue).state == does);
            assert_eq!(
                (s.window().list, s.window().list_windows[0].list),
                shown,
                "each window keeps its list"
            );
            s.key(NONE, Key::Escape);
            s.key(NONE, Key::Escape);
            s.until("quiet", |s| {
                s.store().state(cue).state == WireCueState::Idle
            });
        }
        let key = s.window().key;
        s.h.state_mut()
            .client
            .tell(key, Request::SetShowMode { on: false });
        s.until("Edit Mode", |s| !s.store().document.show_mode);
        let mut triggers = settings_of(&s, owner).triggers;
        triggers.hotkey = None;
        s.edit(Command::SetCueListProperty {
            id: owner,
            property: openlab_core::CueProperty::Triggers { value: triggers },
        });
    }
}

/// The menu of a list in the sidebar is the Mac's: Copy takes all its cues, Paste puts them at
/// the end of the list clicked, whichever is shown, Cut asks and is one step of undo, Warnings
/// counts the list's own and opens the page.
#[test]
fn a_lists_menu_in_the_sidebar_copies_pastes_cuts_and_counts_its_warnings() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let first = first_list_name(&s);
    let main = s.window().list;
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: other,
            parent: None,
            index: 2,
        },
        cue: common::cue(103, CueKind::Start { target: None }),
        auto_number: false,
    });
    let menu = |s: &mut Screen, list: &str| {
        let at = s.h.get_by_role_and_label(Role::ListItem, list).rect();
        s.right_click_at(at.center());
    };
    let name = |action| strings::action(action);
    let off = |s: &Screen, item: &str| s.menu_item(item).accesskit_node().is_disabled();
    let names = |s: &Screen, list| {
        let cues = &s.store().list(list).unwrap().cues;
        cues.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    };

    menu(&mut s, "Other");
    assert!(off(&s, name(Action::Paste)), "nothing copied yet");
    assert!(off(&s, name(Action::PasteProperties)));
    assert!(!off(&s, name(Action::Cut)));
    s.click(name(Action::Copy));
    s.settle();
    menu(&mut s, &first);
    assert!(s.shows(&strings::list_warnings(0)));
    s.click(name(Action::Paste));
    s.paste();
    s.settle();
    assert_eq!(names(&s, main)[3..5], ["b 1", "b 2"]);
    assert_eq!(names(&s, main).len(), 6);

    // Cut asks as Delete does; the list goes, its cues are on the clipboard, one undo brings it back.
    menu(&mut s, "Other");
    s.click(name(Action::Cut));
    assert!(s.shows(&strings::delete_list_title("Other")));
    s.click(strings::CANCEL);
    s.settle();
    assert!(s.store().list(other).is_some());
    menu(&mut s, "Other");
    s.click(name(Action::Cut));
    s.click(name(Action::Delete));
    s.until("the list is gone", |s| s.store().list(other).is_none());
    s.key(CTRL, Key::Z);
    s.until("the list is back", |s| s.store().list(other).is_some());
    assert_eq!(names(&s, other).len(), 3);

    // Show Mode leaves what changes nothing.
    let key = s.window().key;
    s.h.state_mut()
        .client
        .tell(key, Request::SetShowMode { on: true });
    s.until("Show Mode", |s| s.store().document.show_mode);
    menu(&mut s, "Other");
    for action in [Action::Cut, Action::Paste, Action::Delete] {
        assert!(off(&s, name(action)), "{action:?}");
    }
    assert!(!off(&s, name(Action::Copy)));
    s.click(&strings::list_warnings(1));
    s.settle();
    assert!(s.window().warnings_open);
}

#[test]
fn a_key_belongs_to_one_cue_list_or_key_map_row() {
    use openlab_app::strings::settings as page;
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let first = first_list_name(&s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F5);
    // Set again to the key it has, it is its own.
    record_hotkey(&mut s, Key::F5);
    assert!(!s.shows(strings::HOTKEY_TAKEN_LIST));

    // Refused to a cue and to another list, which keep none.
    select_row(&mut s, cue_id(101));
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F5);
    assert!(s.shows(strings::HOTKEY_TAKEN_LIST));
    assert_eq!(s.store().cue(cue_id(101)).unwrap().triggers.hotkey, None);
    record_hotkey(&mut s, Key::F7);
    pick_list(&mut s, &first);
    record_hotkey(&mut s, Key::F5);
    let own = s.window().list;
    assert_eq!(settings_of(&s, own).triggers.hotkey, None);

    // A cue's key is refused to a list, and GO's too.
    record_hotkey(&mut s, Key::F7);
    assert!(s.shows(strings::HOTKEY_TAKEN));
    record_hotkey(&mut s, Key::Space);
    assert!(s.shows(strings::HOTKEY_WORKSPACE));
    assert_eq!(settings_of(&s, own).triggers.hotkey, None);

    // The key map refuses a list's key and says whose it is.
    s.key(CTRL, Key::Comma);
    s.settle();
    s.click(page::GROUP_CONTROLS);
    let capture = all_at(&s, page::CAPTURE)[0].center();
    s.click_at(capture, NONE);
    s.key(NONE, Key::F5);
    s.settle();
    assert!(s.shows(&page::key_of_list("Other", false)));
    let go = s.store().workspace().settings.hotkeys.go.clone();
    assert_ne!(go, settings_of(&s, other).triggers.hotkey);
}

#[test]
fn a_lists_key_typed_in_a_field_or_under_a_question_does_not_start_it() {
    let mut s = Screen::workspace();
    two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::K);
    tab(&mut s, "Basics");
    let at = s.h.get_by_role_and_label(Role::TextInput, tc::LIST_NAME);
    let at = at.rect().center();
    s.click_at(at, NONE);
    s.key(NONE, Key::K);
    s.settle();
    assert!(!s.store().is_playing(), "typed");
    s.key(NONE, Key::Enter);
    s.key(CTRL, Key::J);
    s.key(NONE, Key::K);
    s.settle();
    assert!(!s.store().is_playing(), "under a question");
    // While another key is waited for it is that key: refused, and it starts nothing.
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.settle();
    select_row(&mut s, cue_id(101));
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::K);
    assert!(!s.store().is_playing(), "captured");
    s.key(NONE, Key::K);
    s.settle();
    assert!(playing(&s, cue_id(101)));
}

/// Leaving the row a key is waited for in ends the wait: the next key is the show's again.
#[test]
fn a_hotkey_waited_for_on_a_tab_left_is_let_go() {
    let mut s = Screen::workspace();
    two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    s.click(strings::HOTKEY_SET);
    tab(&mut s, "Basics");
    assert_eq!(s.window().inspector.recording, None);
    s.key(NONE, Key::Space);
    s.until("Space is GO again", |s| s.store().is_playing());
}

#[test]
fn a_lists_basics_edit_and_a_disarmed_list_says_so_and_does_not_start() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F5);
    tab(&mut s, "Basics");
    assert!(!s.shows(strings::LIST_DISARMED));
    for name in [strings::FLAGGED, strings::AUTO_LOAD, strings::ARMED] {
        let at = s.h.get_by_role_and_label(Role::CheckBox, name).rect();
        s.click_at(at.center(), NONE);
        s.settle();
    }
    choose_in(&mut s, strings::COLOUR, &[strings::colour(CueColor::Red)]);
    let notes =
        s.h.query_all_by_role_and_label(Role::TextInput, strings::NOTES)
            .map(|n| n.rect())
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap();
    s.click_at(notes.center(), NONE);
    s.type_text("Before the doors");
    s.key(NONE, Key::Enter);
    s.settle();
    let now = settings_of(&s, other);
    assert!(now.flagged && now.auto_load && !now.armed, "{now:?}");
    assert_eq!(now.color, CueColor::Red);
    assert_eq!(now.notes, "Before the doors");
    assert!(s.shows(strings::LIST_DISARMED));

    s.key(NONE, Key::F5);
    s.settle();
    assert!(
        !s.store().is_playing(),
        "disarmed: its hotkey starts nothing"
    );
    // GO on it works, and undo arms it again.
    s.key(NONE, Key::Space);
    s.until("GO", |s| playing(s, cue_id(101)));
}

/// Two ticks of one whole value while the engine is too busy to answer: both hold.
#[cfg(unix)]
#[test]
fn two_edits_of_a_lists_triggers_before_the_engine_answers_both_hold() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    let paused = s.pause_engine();
    for name in [strings::CLOCK_ON, strings::MIDI_TRIGGER_ON] {
        let at = s.h.get_by_role_and_label(Role::CheckBox, name).rect();
        s.click_at(at.center(), NONE);
    }
    drop(paused);
    s.settle();
    let now = settings_of(&s, other).triggers;
    assert!(now.wall_clock.enabled && now.midi.enabled, "{now:?}");
}

#[test]
fn a_lists_typed_triggers_are_kept_or_refused_as_a_cues() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    type_in(&mut s, strings::CLOCK, "19:25:00");
    assert_eq!(settings_of(&s, other).triggers.wall_clock.hours, 19);
    type_in(&mut s, strings::CLOCK, "25:00:00");
    assert!(s.shows(strings::BAD_CLOCK));
    assert_eq!(field_text(&s, strings::CLOCK), "19:25:00");
    type_in(&mut s, tc::TRIGGER_TIME, "1000500");
    let t = settings_of(&s, other).triggers.timecode;
    assert_eq!((t.hours, t.seconds), (1, 5));
    // With no code arriving Capture changes nothing and names the list.
    s.click(tc::CAPTURE_NAME);
    s.settle();
    assert!(s.shows(&tc::not_synced("Other")));
    assert_eq!(settings_of(&s, other).triggers.timecode, t);
}

/// A GoTo cue takes GO to a cue in another list: the list on screen stays, the GO area names where GO
/// is, and Space fires there; the list picked again takes GO back.
#[test]
fn go_on_another_list_is_said_and_fired_while_the_shown_list_stays() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let shown = s.window().list;
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list: shown,
            parent: None,
            index: 0,
        },
        cue: common::cue(
            50,
            CueKind::GoTo {
                target: Some(cue_id(102)),
            },
        ),
        auto_number: false,
    });
    select_row(&mut s, cue_id(50));
    s.key(NONE, Key::Space);
    s.settle();
    assert_eq!(s.window().list, shown);
    s.until("the list GO is on", |s| {
        s.store().go_list.now() == Some(other)
    });
    let said = strings::standby_elsewhere("Other", "b 2");
    assert!(s.shows(&said), "the GO area names the list and its cue");

    // With the GO area put away the footer says it.
    let area = strings::action(openlab_app::ui::actions::Action::ToggleMasthead);
    s.click(area);
    s.settle();
    assert!(!s.shows(&said));
    assert!(s.shows(&strings::go_elsewhere("Other")));
    s.click(area);
    s.settle();

    s.key(NONE, Key::Space);
    s.settle();
    s.until("GO fired the other list", |s| playing(s, cue_id(102)));
    assert!(!playing(&s, cue_id(1)));
    assert_eq!(s.window().list, shown);

    let first = first_list_name(&s);
    pick_list(&mut s, &first);
    assert!(!s.shows("GO on "));
    s.click(go_name());
    s.settle();
    s.until("GO is back with the operator", |s| playing(s, cue_id(1)));
}

/// The footer's alarm at the least window size, drawn whole: its icon and its words.
fn whole_alarm(s: &mut Screen, alarm: &str, context: &str) -> Rect {
    s.h.set_size(openlab_app::ui::window::MIN_SIZE);
    s.frame();
    s.frame();
    let words = s.drawn().into_iter().find(|(t, _)| t == alarm);
    let (_, words) = words.unwrap_or_else(|| panic!("{context}: {:?}", s.drawn_words()));
    let part = s.at(alarm);
    assert!(part.expand(0.5).contains_rect(words), "{context}: {part}");
    assert!(s.h.ctx.content_rect().contains_rect(part), "{context}");
    assert!(picture_in(s, part), "{context}: the alarm's icon");
    part
}

fn picture_in(s: &Screen, at: Rect) -> bool {
    let drawn = s.drawn();
    let mut pictures = drawn.iter().filter(|(t, _)| t.is_empty());
    pictures.any(|(_, r)| at.expand(1.0).contains_rect(*r))
}

/// The device lost with everything else the footer can say on: its alarm is drawn whole at the
/// least window size, in Edit and Show Mode, with the mark for input that is off beside it.
#[test]
fn a_lost_devices_alarm_is_whole_in_the_least_footer_with_every_override_on() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let at = openlab_core::Position {
        list: s.window().list,
        parent: None,
        index: 0,
    };
    let target = Some(cue_id(102));
    s.edit(Command::AddCue {
        at,
        cue: common::cue(50, CueKind::GoTo { target }),
        auto_number: false,
    });
    select_row(&mut s, cue_id(50));
    s.key(NONE, Key::Space);
    s.until("GO is on the other list", |s| {
        s.store().go_list.now() == Some(other)
    });
    // The GO area put away: the footer names GO's list too.
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleMasthead,
    ));
    s.settle();
    assert!(s.shows(&strings::go_elsewhere("Other")));
    for request in [
        Request::SetOutputOverrides {
            network_disabled: true,
            network: None,
            timecode_disabled: true,
            midi: openlab_core::MidiOverrides {
                voice_input_disabled: true,
                voice_output_disabled: true,
                ..Default::default()
            },
        },
        Request::SetTimecodeInputOverride { disabled: true },
        Request::LoseDevice { device: None },
    ] {
        s.request(request).unwrap();
    }
    let alarm = format!("{} {}", strings::FOOTER_ALARM, strings::FOOTER_DEVICE_LOST);
    s.until("the engine says so", |s| {
        s.advance(0.3);
        let status = s.store().status.as_ref();
        s.shows(&alarm) && status.is_some_and(|s| s.timecode_input_disabled)
    });
    // Always audition's longest words.
    let rows = [
        openlab_core::AuditionRow::Midi {
            value: openlab_core::AuditionOutput::Unchanged,
        },
        openlab_core::AuditionRow::Timecode {
            value: openlab_core::AuditionOutput::Unchanged,
        },
        openlab_core::AuditionRow::Network {
            value: openlab_core::AuditionOutput::Unchanged,
        },
    ];
    for row in rows {
        s.edit(Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::Audition { row },
        });
    }
    s.menu(strings::menu::TOOLS, strings::menu::ALWAYS_AUDITION);
    s.until("it auditions", |s| s.store().document.always_audition);
    whole_alarm(&mut s, &alarm, "outputs held back, every kind in the show");
    let input = Request::SetNetworkInputOverrides {
        external_disabled: true,
        local_disabled: true,
    };
    s.request(input).unwrap();
    s.until("input is off", |s| {
        s.advance(0.3);
        s.shows(strings::EXTERNAL_INPUT_OFF)
    });
    let every = [
        strings::EXTERNAL_INPUT_OFF,
        strings::LOCAL_INPUT_OFF,
        strings::FOOTER_OUTPUT_OVERRIDE,
        strings::ALL_OUTPUT_OFF,
        strings::FOOTER_INPUT_OVERRIDE,
        strings::FOOTER_TIMECODE_INPUT_OVERRIDE,
    ]
    .join(" \u{b7} ");
    let others = every.splitn(3, " \u{b7} ").last().unwrap();
    let spoken = format!("{}\n{others}", strings::ALL_INPUT_OFF_LONG);
    for (audition, show_mode) in [(false, false), (false, true), (true, true), (true, false)] {
        if s.store().document.always_audition != audition {
            s.menu(strings::menu::TOOLS, strings::menu::ALWAYS_AUDITION);
        }
        let mode = if show_mode {
            Key::CloseBracket
        } else {
            Key::OpenBracket
        };
        s.key(CTRL | SHIFT, mode);
        s.until("the modes", |s| {
            let document = &s.store().document;
            document.show_mode == show_mode && document.always_audition == audition
        });
        let context = format!("audition {audition}, Show Mode {show_mode}");
        let part = whole_alarm(&mut s, &alarm, &context);
        let mark = s.at(&spoken);
        assert!(
            picture_in(&s, mark) && mark.left() >= part.right(),
            "{context}"
        );
        // Of the words, the start is drawn; all of them are spoken.
        let cut = s.at(&every);
        assert!(
            cut.left() >= mark.right() && cut.width() >= 24.0,
            "{context}"
        );
    }
    // Pointed at, the cut words say every override.
    let at = s.at(&every).center();
    s.point(at);
    s.until("the tooltip", |s| {
        s.nudge(0.1);
        s.drawn().iter().any(|(t, _)| *t == spoken)
    });
}

/// Coming to a list window takes GO to its list, and coming back brings it back.
#[test]
fn go_goes_with_the_window_the_operator_is_in() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    // The list window was clicked last: GO is on its list, and the workspace window says so.
    assert_eq!(s.store().go_list.now(), Some(other));
    assert!(s.shows(&strings::standby_elsewhere("Other", "b 1")));
    s.key(NONE, Key::Space);
    s.settle();
    s.until("it plays", |s| playing(s, cue_id(101)));
    // The GO button fires what is written beside it, though its press gives this window the keys.
    assert!(s.shows(&strings::standby_elsewhere("Other", "b 2")));
    s.click(go_name());
    s.settle();
    s.until("it plays", |s| playing(s, cue_id(102)));
    assert!(!playing(&s, cue_id(1)));
    // A press on the workspace window's row: its list again, which the list window says.
    click_main_row(&mut s, "1 \u{b7} cue 1");
    assert_ne!(s.store().go_list.now(), Some(other));
    let first = first_list_name(&s);
    assert!(s.shows(&strings::go_elsewhere(&first)));
    s.key(NONE, Key::Space);
    s.settle();
    assert!(playing(&s, cue_id(1)));
}

/// A list in the inspector stays there while its playhead moves by itself, until a cue is chosen.
#[test]
fn a_list_in_the_inspector_stays_while_its_playhead_moves() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    pick_list(&mut s, "Other");
    tab(&mut s, "Triggers");
    record_hotkey(&mut s, Key::F5);
    s.key(NONE, Key::F5);
    s.settle();
    assert!(playing(&s, cue_id(101)));
    assert_eq!(s.selected(), ["b 2"], "the selection followed the playhead");
    assert_eq!(s.window().inspected_list(), Some(other));
    s.click_at(s.row("b 1").center(), NONE);
    s.settle();
    assert_eq!(s.window().inspected_list(), None);
}

/// Down in the list is a choice of a cue: the inspector leaves the list picked in the sidebar, so an
/// edit made next is the cue's.
#[test]
fn an_arrow_in_the_list_leaves_the_list_in_the_inspector() {
    let mut s = Screen::workspace();
    two_lists(&mut s);
    pick_list(&mut s, "Other");
    assert!(s.window().inspected_list().is_some());
    s.key(NONE, Key::ArrowDown);
    s.settle();
    assert_eq!(s.selected(), ["b 2"]);
    assert_eq!(s.window().inspected_list(), None);
}

/// Come to a list window by the keyboard, GO goes to its list though the pointer rests on GO.
#[test]
fn a_list_window_come_to_with_the_pointer_on_go_takes_go() {
    let mut s = Screen::workspace();
    let other = a_list_in_each_window(&mut s);
    click_main_row(&mut s, "1 \u{b7} cue 1");
    let go = s.at(go_name()).center();
    s.point(go);
    let key = key_of(&s);
    let window = s.h.state_mut().window_mut(key).unwrap();
    window.open_list_window(other);
    s.frame();
    s.frame();
    assert!(s.window().keys_in.is_some());
    s.key(NONE, Key::Space);
    s.settle();
    assert!(playing(&s, cue_id(101)));
    assert!(!playing(&s, cue_id(1)));
}

/// Come back to the workspace window from a list window with the pointer resting on GO: a press may be
/// coming, so GO stays where its area says, and the press fires that and leaves GO there. Pointed
/// elsewhere without one, the operator is in the workspace window: GO comes to the list it shows.
#[test]
fn the_workspace_window_come_to_with_the_pointer_on_go_keeps_go_until_it_is_pressed_or_left() {
    for pressed in [true, false] {
        let mut s = Screen::workspace();
        let other = a_list_in_each_window(&mut s);
        let shown = s.window().list;
        let said = strings::standby_elsewhere("Other", "b 1");
        let go = s.at(go_name()).center();
        s.point(go);
        // The system gives the workspace window the keys (Alt+Tab, or the click told a frame later).
        let key = key_of(&s);
        s.h.state_mut().window_mut(key).unwrap().keys_in = None;
        s.settle();
        assert_eq!(s.store().go_list.now(), Some(other));
        assert!(s.shows(&said));
        if pressed {
            s.button(go, true);
            s.button(go, false);
            s.settle();
        }
        let row = s.row("3 \u{b7} cue 3").center();
        s.point(row);
        s.settle();
        s.until("it plays", |s| playing(s, cue_id(101)) == pressed);
        assert!(!playing(&s, cue_id(1)));
        let expected = if pressed { other } else { shown };
        assert_eq!(s.store().go_list.now(), Some(expected));
        if !pressed {
            assert!(!s.shows(&said));
            s.key(NONE, Key::Space);
            s.settle();
            s.until("GO is on the list shown", |s| playing(s, cue_id(1)));
            assert!(!playing(&s, cue_id(101)));
        }
    }
}

/// Takes GO to "Other" (a GoTo cue aimed at its second cue) with the first list on screen.
fn go_to_the_other_list(s: &mut Screen) -> openlab_core::CueListId {
    let other = two_lists(s);
    let at = openlab_core::Position {
        list: s.window().list,
        parent: None,
        index: 0,
    };
    let target = Some(cue_id(102));
    s.edit(Command::AddCue {
        at,
        cue: common::cue(50, CueKind::GoTo { target }),
        auto_number: false,
    });
    select_row(s, cue_id(50));
    s.key(NONE, Key::Space);
    s.settle();
    s.until("the list GO is on", |s| {
        s.store().go_list.now() == Some(other)
    });
    other
}

/// The playhead's pointers drawn: where, and in what colour.
fn pointers(s: &Screen) -> Vec<(egui::Rect, egui::Color32)> {
    let shapes = &s.h.output().shapes;
    let path = |c: &egui::epaint::ClippedShape| match &c.shape {
        egui::Shape::Path(p) if p.closed && p.points.len() == 3 => {
            Some((egui::Rect::from_points(&p.points), p.fill))
        }
        _ => None,
    };
    let found = shapes.iter().filter_map(path);
    found.filter(|(r, _)| r.width() == 10.0).collect()
}

/// Show Mode at the least window with a long list name and GO on that list: the cue's number and whole
/// name are read, the list's name is cut in its middle, also with the sidebar taking its room.
#[test]
fn go_on_another_list_reads_its_cue_before_its_lists_name() {
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = Screen::workspace();
    let other = go_to_the_other_list(&mut s);
    let list = "Interval music for the foyer and both bars";
    let id = cue_id(102);
    s.edit(Command::Transaction {
        commands: vec![
            Command::RenameCueList {
                id: other,
                name: list.into(),
            },
            Command::SetCueNumbers {
                numbers: vec![openlab_core::NumberAssignment {
                    id,
                    number: Some("12".into()),
                }],
            },
            openlab_app::cues::set(
                id,
                CueProperty::Name {
                    value: "Interval playlist".into(),
                },
            ),
        ],
    });
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    resize(&mut s, MIN_SIZE);
    assert!(s.store().go_elsewhere(s.window().list).is_some());
    let line = |s: &Screen| {
        let mut lines = s
            .drawn()
            .into_iter()
            .filter(|(w, _)| w.starts_with("GO on "));
        lines.next().expect("the GO area's line")
    };
    let with_sidebar = line(&s);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let alone = line(&s);
    for (words, _) in [&with_sidebar, &alone] {
        assert!(words.ends_with(": 12 \u{b7} Interval playlist"), "{words}");
        assert!(
            words.starts_with("GO on I") && words.contains('\u{2026}'),
            "{words}"
        );
    }
    assert!(
        with_sidebar.1.height() < alone.1.height(),
        "set smaller only where the list's name cut short is not enough"
    );
    // The whole line for a screen reader, the list's whole name in the tooltip.
    let whole = strings::standby_elsewhere(list, "12 \u{b7} Interval playlist");
    let at = s.at(&whole).center();
    s.h.hover_at(at);
    s.until("the tooltip", |s| {
        s.frame();
        says(s, &strings::go_elsewhere(list))
    });
}

/// While GO is on another list the shown list's pointer is faint and that list's row in the sidebar has
/// the pointer; the list picked again, both are as before.
#[test]
fn the_list_go_is_on_is_marked_and_the_shown_playhead_steps_back() {
    let mut s = Screen::workspace();
    go_to_the_other_list(&mut s);
    let row = s.h.get_by_role_and_label(Role::ListItem, "Other").rect();
    let found = pointers(&s);
    let (marks, heads): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|(r, _)| row.contains(r.center()));
    assert_eq!((marks.len(), heads.len()), (1, 1), "{marks:?} {heads:?}");
    assert_eq!(marks[0].1.a(), 255);
    assert!(heads[0].1.a() < 128, "{heads:?}");

    let first = first_list_name(&s);
    pick_list(&mut s, &first);
    let found = pointers(&s);
    assert_eq!(found.len(), 1, "no list is marked: {found:?}");
    assert_eq!(found[0].1.a(), 255);
}

/// A cart's Triggers tab says "cart", and its release box is on once a key or a note can be let go of,
/// as a list's: the engine takes both releases for it.
#[test]
fn a_carts_triggers_speak_of_the_cart_and_its_release_box_follows_what_can_be_let_go() {
    let mut s = Screen::workspace();
    two_lists(&mut s);
    s.click(strings::NEW_CART);
    s.settle();
    let cart = s.window().list;
    let name = s.store().list(cart).unwrap().name.clone();
    let off = |s: &Screen| {
        let node =
            s.h.get_by_role_and_label(Role::CheckBox, strings::SECOND_ON_RELEASE);
        node.accesskit_node().is_disabled()
    };
    for (list, is_cart) in [("Other", false), (name.as_str(), true)] {
        pick_list(&mut s, list);
        tab(&mut s, "Triggers");
        assert_eq!(says(&s, strings::WHEN_CART_STARTS), is_cart);
        assert_eq!(says(&s, strings::DUCK_CART_OTHERS), is_cart);
        assert_eq!(says(&s, strings::DUCK_OTHERS), !is_cart);
        assert_eq!(says(&s, "its peers"), !is_cart);
        assert!(off(&s), "{list}: nothing to let go of");
    }
    let at = s.at(strings::SECOND_ON_RELEASE).center();
    s.h.hover_at(at);
    s.until("why it is off", |s| {
        s.frame();
        says(s, strings::NOTHING_RELEASED)
    });
    s.click(strings::MIDI_TRIGGER_ON);
    s.settle();
    assert!(settings_of(&s, cart).triggers.midi.enabled);
    assert!(!off(&s), "a note-on trigger's note");
    s.click(strings::MIDI_TRIGGER_ON);
    s.settle();
    assert!(off(&s));
    record_hotkey(&mut s, Key::F6);
    assert!(!off(&s), "a hotkey");
    s.click(strings::HOTKEY_ON);
    s.settle();
    assert!(off(&s), "the key kept but switched off starts nothing");
    s.click(strings::HOTKEY_ON);
    s.settle();
    s.click(strings::SECOND_ON_RELEASE);
    s.settle();
    assert!(settings_of(&s, cart).second_trigger_on_release);
}

/// A disarmed list's row in the sidebar has a disarmed cue's lines over it, in Show Mode too.
#[test]
fn a_disarmed_list_is_striped_in_the_sidebar_as_a_disarmed_cue() {
    let mut s = Screen::workspace();
    let other = two_lists(&mut s);
    let row = s.h.get_by_role_and_label(Role::ListItem, "Other").rect();
    let lines = |s: &Screen| {
        let shapes = s.h.output().shapes.iter();
        let slanted = |c: &&egui::epaint::ClippedShape| match &c.shape {
            egui::Shape::LineSegment { points: [a, b], .. } => {
                c.clip_rect.y_range() == row.y_range() && a.x < b.x && a.y > b.y
            }
            _ => false,
        };
        shapes.filter(slanted).count()
    };
    assert_eq!(lines(&s), 0);
    s.edit(Command::SetCueListProperty {
        id: other,
        property: CueProperty::Armed { value: false },
    });
    assert!(lines(&s) > 20, "{}", lines(&s));
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.settle();
    assert!(lines(&s) > 20);
}

/// At the least window a cart's Triggers tab has more than fits: a scroll bar says so with the pointer
/// elsewhere, and there is none where all of it shows.
#[test]
fn a_carts_triggers_cut_at_the_foot_show_a_scroll_bar() {
    use openlab_app::ui::window::{DEFAULT_SIZE, MIN_SIZE};
    let mut s = Screen::workspace();
    two_lists(&mut s);
    s.click(strings::NEW_CART);
    s.settle();
    tab(&mut s, "Triggers");
    let away = s.at(strings::PREVIEW).center();
    let bar = |s: &mut Screen, size: egui::Vec2| {
        resize(s, size);
        s.h.hover_at(away);
        s.frame();
        s.frame();
        let tabs = s.h.get_by_role_and_label(Role::Tab, "Triggers").rect();
        let width = size.x;
        let shapes = s.h.output().shapes.iter();
        let knob = |c: &&egui::epaint::ClippedShape| match &c.shape {
            egui::Shape::Rect(r) => {
                r.rect.top() >= tabs.bottom()
                    && r.rect.left() > width - 40.0
                    && r.rect.width() < 12.0
                    // Its track is as high as the tab.
                    && (40.0..c.clip_rect.height()).contains(&r.rect.height())
                    && r.fill.a() == 255
            }
            _ => false,
        };
        shapes.filter(knob).count()
    };
    assert_eq!(bar(&mut s, DEFAULT_SIZE), 0);
    assert_eq!(bar(&mut s, MIN_SIZE), 1);
}

/// A cue on a cart's tile has the tile's start button to let go of: its release box is on with no key
/// or note, and ticked, the button held plays the cue and let go stops it.
#[test]
fn a_tiles_cue_has_its_release_box_on_with_no_key_and_the_button_let_go_stops_it() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    s.click_at(tile(&s, 1, 1).center(), NONE);
    s.settle();
    tab(&mut s, "Triggers");
    let cue = tile_cue(&s, 1, 1).unwrap();
    assert!(cue.triggers.hotkey.is_none() && !cue.triggers.midi.enabled);
    let stop = strings::second_trigger(openlab_core::SecondTrigger::HardStop);
    choose_in(&mut s, strings::SECOND, &[stop]);
    s.click(strings::SECOND_ON_RELEASE);
    s.settle();
    assert!(checked(&s, strings::SECOND_ON_RELEASE));
    let start = s.at(&strings::start_tile(&tile_title(&s, 1, 1))).center();
    s.button(start, true);
    s.settle();
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Running);
    s.button(start, false);
    s.settle();
    s.advance(0.1);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Idle);
}

// What a screen reader is told (UI-05), read from the tree the toolkit gives it. Each test is a flow:
// a state, what the operator does, what they hear.

/// What a cue's row or tile says after its title.
fn said_of(s: &Screen, title: &str) -> String {
    let rows = s.h.query_all_by_role(Role::ListItem);
    let mut labels = rows.filter_map(|n| n.accesskit_node().label());
    let own = labels.find_map(|l| {
        let rest = l.strip_prefix(title)?.to_owned();
        rest.starts_with([',', ';']).then_some(rest)
    });
    own.unwrap_or_else(|| panic!("no row for {title}"))
}

/// The node that is `title`'s row or tile.
fn spoken_row<'t>(s: &'t Screen, title: &str) -> egui_kittest::Node<'t> {
    let mut rows = s.h.query_all_by_role(Role::ListItem);
    let is = |n: &egui_kittest::Node<'_>| {
        let label = n.accesskit_node().label().unwrap_or_default();
        let rest = label.strip_prefix(title);
        rest.is_some_and(|r| r.is_empty() || r.starts_with([',', ';']))
    };
    rows.find(is)
        .unwrap_or_else(|| panic!("no row for {title}"))
}

/// The name of what the reader is told has the focus.
fn spoken_focus(s: &Screen) -> String {
    let node = s.h.root().children_recursive();
    let mut on = node.filter(|n| n.accesskit_node().is_focused());
    on.next()
        .and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

/// Notes a notice that is not the one last heard: another place, or other words.
fn listen(s: &Screen, heard: &mut Vec<(egui::accesskit::NodeId, String)>) {
    for node in s.h.query_all_by_role(Role::Status) {
        let node = node.accesskit_node();
        let now = (node.locate().0, node.label().unwrap_or_default());
        // The place not in use is hidden from the reader.
        if !node.is_hidden() && heard.last() != Some(&now) {
            heard.push(now);
        }
    }
}

fn words_of(heard: &[(egui::accesskit::NodeId, String)]) -> Vec<&str> {
    heard.iter().map(|(_, words)| words.as_str()).collect()
}

/// Lets the toolkit's time pass, noting the notices.
fn listen_for(s: &mut Screen, frames: usize, heard: &mut Vec<(egui::accesskit::NodeId, String)>) {
    for _ in 0..frames {
        s.frame();
        listen(s, heard);
    }
}

/// A list with a sound, a Fade on it, a Wait that is disarmed and flagged and an Audio cue with no
/// file: each row says its number, name, state, type, target and the times that are not zero.
#[test]
fn a_row_says_its_cue_its_state_type_target_and_times() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["rain"], 62.5);
    s.drop_files(&files);
    s.until("its length", |s| {
        let sound = s.window().rows.all()[0].cue;
        s.store().durations.contains_key(&sound)
    });
    let sound = s.window().rows.all()[0].cue;
    let title = s.row_names()[0].clone();
    let set = |id, property| Command::SetCueProperty { id, property };
    let kind = openlab_app::cues::new_cue("fade", s.store().workspace(), None);
    let mut fade = common::cue(20, kind.unwrap().kind);
    fade.kind.set_target(Some(sound));
    let down = fade.id;
    fade.name = "down".into();
    fade.continue_mode = ContinueMode::AutoContinue;
    fade.post_wait = 1.25;
    s.add_waits(&[90.0]);
    let list = s.window().list;
    s.edit(Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index: 2,
        },
        cue: fade,
        auto_number: false,
    });
    s.edit(set(sound, CueProperty::PreWait { value: 2.0 }));
    let wait = s.window().rows.all()[1].cue;
    s.edit(set(wait, CueProperty::Armed { value: false }));
    s.edit(set(wait, CueProperty::Flagged { value: true }));
    s.menu(strings::menu::CUES, "Audio");
    let last = s.selected()[0].clone();
    let empty = s.window().selection.one().unwrap();

    let said = said_of(&s, &title);
    for part in [
        "; Audio, file rain.wav, ",
        "pre-wait 2 seconds",
        "duration 1 minute 2.5 seconds",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("post-wait"), "a zero is not said: {said}");
    assert_eq!(
        said_of(&s, "2 \u{b7} cue 2"),
        ", disarmed, flagged; Wait, duration 1 minute 30 seconds"
    );
    let said = said_of(&s, "down");
    assert!(said.contains(&format!("Fade, target {title}")), "{said}");
    assert!(
        said.contains("post-wait 1.25 seconds, Auto-continue"),
        "{said}"
    );
    // Aimed at a patch with no name, it is called what the settings call that patch.
    let patch = s.store().workspace().patches[0].id;
    let property = openlab_core::PatchProperty::Name {
        value: String::new(),
    };
    s.edit(Command::SetPatchProperty {
        id: patch,
        property,
    });
    let mut kind = s.store().cue(down).unwrap().kind.clone();
    if let openlab_core::CueKind::Fade {
        target_type,
        target_patch,
        ..
    } = &mut kind
    {
        (*target_type, *target_patch) = (openlab_core::TargetType::Patch, Some(patch));
    }
    s.edit(set(down, CueProperty::Kind { value: kind }));
    let said = said_of(&s, "down");
    let untitled = format!("target {}", strings::settings::UNTITLED_PATCH);
    assert!(said.contains(&untitled), "{said}");
    let said = said_of(&s, &last);
    assert!(said.starts_with(", broken"), "{said}");
    let why = openlab_app::ui::cue_list::state_detail(s.store(), empty);
    assert!(said.contains(why.unwrap().trim_end_matches('.')), "{said}");
    assert!(said.contains("Audio, no file"), "{said}");
}

/// Standing by on the first of three cues, Down and GO: each time the reader is taken to the row chosen,
/// which says what it is; the cue standing by and the selected ones are told apart.
#[test]
fn the_arrow_keys_speak_the_row_they_come_to_and_selected_is_not_standing_by() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0, 30.0]);
    let row = |n: u32| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&row(1)).center(), NONE);
    s.settle();
    assert!(spoken_focus(&s).starts_with(&format!("{}, standing by", row(1))));
    s.key(NONE, Key::ArrowDown);
    s.until("the reader on the row standing by", |s| {
        spoken_focus(s).starts_with(&format!("{}, standing by", row(2)))
    });
    let selected = |s: &Screen, n| spoken_row(s, &row(n)).accesskit_node().is_selected();
    assert_eq!(
        (selected(&s, 1), selected(&s, 2)),
        (Some(false), Some(true))
    );
    // GO plays it, and the reader goes on to the next with the playhead.
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert!(said_of(&s, &row(2)).starts_with(", playing;"));
    assert!(spoken_focus(&s).starts_with(&format!("{}, standing by", row(3))));

    // Unlocked from it, a choice leaves the playhead: one row is selected, another stands by.
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::LockPlayhead { value: false },
    });
    s.key(NONE, Key::ArrowUp);
    s.key(NONE, Key::ArrowUp);
    assert!(spoken_focus(&s).starts_with(&format!("{};", row(1))));
    assert_eq!(
        (selected(&s, 1), selected(&s, 3)),
        (Some(true), Some(false))
    );
    assert!(said_of(&s, &row(3)).starts_with(", standing by;"));
    // Typing in a field, the reader is in the field.
    s.key(NONE, Key::Q);
    assert!(s.window().editing.is_some());
    assert!(!spoken_focus(&s).starts_with(&row(1)));
}

/// A group of two: its row says it is open, those inside how deep they are; closed and opened by the
/// reader, wherever the pointer is.
#[test]
fn a_group_says_whether_it_is_open_and_its_cues_how_deep_they_are() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    let row = |n: u32| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&row(2)).center(), NONE);
    s.click_at(s.row(&row(3)).center(), SHIFT);
    s.settle();
    s.menu(strings::menu::CUES, "Group");
    s.key(NONE, Key::Escape);
    let group = s.selected()[0].clone();
    let open = |s: &Screen| spoken_row(s, &group).accesskit_node().data().is_expanded();
    assert_eq!(open(&s), Some(true));
    assert!(said_of(&s, &row(2)).ends_with(", level 2"));
    assert!(!said_of(&s, &row(1)).contains("level"));
    let fold = |s: &mut Screen, action| {
        let target_node = spoken_row(s, &group).accesskit_node().locate().0;
        s.h.event(Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node,
                data: None,
            },
        ));
        s.settle();
    };
    fold(&mut s, egui::accesskit::Action::Collapse);
    assert_eq!((open(&s), s.row_names().len()), (Some(false), 2));
    fold(&mut s, egui::accesskit::Action::Expand);
    assert_eq!((open(&s), s.row_names().len()), (Some(true), 4));
    s.key(NONE, Key::ArrowLeft);
    assert_eq!(open(&s), Some(false), "by the list's own key too");
}

/// Two thousand cues: the reader gets the rows in view alone, each with its place among them all, and
/// is on the list itself while the chosen row is scrolled away.
#[test]
fn a_long_list_gives_the_reader_only_the_rows_in_view_and_their_places() {
    let mut s = Screen::workspace();
    for _ in 0..10 {
        s.add_waits(&[1.0; 200]);
    }
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    let rows = s.h.query_all_by_role(Role::ListItem).count();
    assert!((5..60).contains(&rows), "{rows}");
    let list = s.h.get_by_role(Role::ListBox);
    assert_eq!(list.accesskit_node().size_of_set(), Some(2_000));
    let named = list.accesskit_node().label().unwrap();
    s.key(NONE, Key::ArrowDown);
    let node = spoken_row(&s, "2 \u{b7} cue 2");
    assert_eq!(node.accesskit_node().position_in_set(), Some(1));
    let at = node.rect().center();
    s.point(at);
    for _ in 0..3 {
        s.h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(0.0, -2.0),
            phase: egui::TouchPhase::Move,
            modifiers: NONE,
        });
        s.frame();
    }
    for _ in 0..30 {
        s.frame();
    }
    assert!(!s.shows("2 \u{b7} cue 2;"), "scrolled away");
    assert_eq!(spoken_focus(&s), named);
}

/// The reader presses a row while the pointer rests on another's Target cell: the row is chosen and
/// stands by, as by a click, and no file is asked for. Putting its own focus on a row chooses nothing,
/// and Space and the arrows do what they did.
#[test]
fn a_readers_press_chooses_the_row_and_its_focus_changes_no_key() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a"], 30.0);
    s.drop_files(&files);
    s.add_waits(&[30.0, 30.0, 30.0]);
    let rows = s.row_names();
    s.point(s.cell(&rows[0], Field::Target));
    spoken_row(&s, &rows[2]).click_accesskit();
    s.settle();
    assert_eq!(s.selected(), [rows[2].clone()]);
    s.until("the cue standing by", |s| {
        s.standby() == Some(rows[2].clone())
    });
    spoken_row(&s, &rows[0]).click_accesskit();
    s.settle();
    assert_eq!(s.selected(), [rows[0].clone()]);
    s.until("the cue standing by", |s| {
        s.standby() == Some(rows[0].clone())
    });
    assert!(s.commands.is_empty() || s.h.state().question().is_none());

    spoken_row(&s, &rows[3]).focus();
    s.settle();
    assert!(
        spoken_focus(&s).starts_with(&rows[3]),
        "the reader is there"
    );
    assert_eq!(s.standby(), Some(rows[0].clone()), "GO is where it was");
    s.key(NONE, Key::ArrowDown);
    assert_eq!(s.selected(), [rows[1].clone()]);
    assert!(spoken_focus(&s).starts_with(&rows[1]));
    spoken_row(&s, &rows[3]).focus();
    s.settle();
    s.key(NONE, Key::Space);
    s.until("it plays", |s| {
        s.store().state(cue_id(2)).state == WireCueState::Running
    });
    assert_eq!(s.store().active().count(), 1, "one GO");
    s.key(NONE, Key::Escape);
    s.advance(10.0);
    assert!(!s.store().is_playing(), "Escape is the panic");
}

/// The GO button says what it fires and whether it can; pressed by the reader it is one GO, and the
/// double-GO protection holds back the next as it does a click.
#[test]
fn go_says_the_cue_it_fires_and_a_readers_press_is_a_go_under_the_double_go_protection() {
    let mut s = Screen::workspace();
    let name = |s: &Screen| s.go_button().accesskit_node().label().unwrap();
    assert_eq!(name(&s), format!("GO: {}", strings::NOTHING_STANDING_BY));
    s.add_waits(&[30.0, 30.0, 30.0]);
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::MinGoInterval { value: 5.0 },
    });
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    assert_eq!(name(&s), "GO: 1 \u{b7} cue 1");
    assert!(!s.go_button().accesskit_node().is_disabled());
    s.go_button().click_accesskit();
    s.settle();
    s.advance(0.5);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    assert_eq!(name(&s), "GO: 2 \u{b7} cue 2");
    s.go_button().click_accesskit();
    s.settle();
    s.advance(0.5);
    assert_eq!(s.store().state(cue_id(2)).state, WireCueState::Idle);
    assert_eq!(s.store().go_blocked, 1);
    s.advance(5.0);
    s.go_button().click_accesskit();
    s.settle();
    s.until("it plays", |s| {
        s.store().state(cue_id(2)).state == WireCueState::Running
    });
}

/// The sidebar's transport buttons say when there is nothing to pause or resume, and a reader's
/// press on each does what a click does.
#[test]
fn the_transport_buttons_say_whether_they_can_be_pressed_and_work_by_a_readers_press() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let [pause, resume, reset] =
        [Action::PauseAll, Action::ResumeAll, Action::ResetAll].map(strings::action);
    let on = |s: &Screen| {
        [pause, resume, reset, strings::PANIC_ALL].map(|name| enabled(s, Role::Button, name))
    };
    let press = |s: &mut Screen, name: &str| {
        s.h.get_by_role_and_label(Role::Button, name)
            .click_accesskit();
        s.settle();
        s.advance(0.5);
    };
    let state = |s: &Screen| s.store().state(cue_id(1)).state;
    assert_eq!(on(&s), [false, false, true, true]);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert_eq!(on(&s), [true, false, true, true]);
    press(&mut s, pause);
    assert_eq!(state(&s), WireCueState::Paused);
    assert_eq!(on(&s), [false, true, true, true]);
    assert!(said_of(&s, "1 \u{b7} cue 1").starts_with(", paused;"));
    press(&mut s, resume);
    assert_eq!(state(&s), WireCueState::Running);
    press(&mut s, reset);
    assert_eq!(state(&s), WireCueState::Idle);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    press(&mut s, strings::PANIC_ALL);
    s.advance(10.0);
    assert!(!s.store().is_playing());
}

/// Show Mode and a file that goes are each told once; many files that go together are one notice; a
/// cue that plays, is paused, resumed and stopped is none.
#[test]
fn a_cue_that_breaks_and_show_mode_are_told_once_and_a_playing_cue_never() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b", "c", "d"], 3.0);
    s.drop_files(&files);
    let cues: Vec<CueId> = s.window().rows.all().iter().map(|r| r.cue).collect();
    s.until("the files are read", |s| {
        cues.iter().all(|c| s.store().durations.contains_key(c))
    });
    let title = s.row_names()[0].clone();
    let mut heard = Vec::new();
    s.key(NONE, Key::Space);
    for _ in 0..8 {
        s.advance(0.5);
        listen(&s, &mut heard);
    }
    assert!(!s.store().is_playing(), "it played to its end");
    assert_eq!(words_of(&heard), [""; 0]);

    for on in [true, false, true, false] {
        let key = if on {
            Key::CloseBracket
        } else {
            Key::OpenBracket
        };
        s.key(CTRL | SHIFT, key);
        s.until("the mode", |s| {
            listen(s, &mut heard);
            s.store().document.show_mode == on
        });
        listen_for(&mut s, 5, &mut heard);
    }
    use strings::spoken as words;
    let modes = [words::SHOW_MODE_ON, words::SHOW_MODE_OFF];
    assert_eq!(words_of(&heard), [modes, modes].concat());

    let media = |cue: CueId, name: &str| {
        let value = Some(openlab_core::MediaRef::new(name));
        Command::SetCueProperty {
            id: cue,
            property: CueProperty::Media { value },
        }
    };
    heard.clear();
    listen(&s, &mut heard);
    heard.clear();
    s.edit(media(cues[0], "gone.wav"));
    s.until("it is broken", |s| !s.store().problems(cues[0]).is_empty());
    let commands = (1..4).map(|n| media(cues[n], "gone too.wav")).collect();
    s.edit(Command::Transaction { commands });
    s.until("so are the others", |s| {
        cues.iter().all(|c| !s.store().problems(*c).is_empty())
    });
    // The list has said it all by the time it is asked again.
    for _ in 0..300 {
        s.frame();
        listen(&s, &mut heard);
    }
    let told = words_of(&heard);
    assert_eq!(
        told.last(),
        Some(&words::many_broken(3).as_str()),
        "{told:?}"
    );
    assert!(told.len() <= 2, "{told:?}");
    assert!(
        told.iter().all(|t| t.contains("broken")) && !title.is_empty(),
        "{told:?}"
    );
}

/// The engine stops and a new one takes the show up: each is told once, with what the card says.
#[test]
fn an_engine_lost_and_back_is_told_once_each() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    let mut heard = Vec::new();
    s.until("it says what came back", |s| {
        listen(s, &mut heard);
        s.has_engine_after(Some(info.pid)) && s.shows(strings::RESTARTED)
    });
    listen_for(&mut s, 200, &mut heard);
    let told = words_of(&heard);
    let (lost, _) =
        strings::alarm(&openlab_app::supervisor::Alarm::EngineStopped { crashed: true });
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told[0].starts_with(lost), "{told:?}");
    assert!(told[1].starts_with(strings::RESTARTED), "{told:?}");
}

/// A cart: a tile says its cue and state, an empty one its place; the reader's press chooses a tile and
/// its start button plays it.
#[test]
fn a_tile_says_its_cue_and_state_and_starts_by_a_readers_press() {
    let mut s = with_cart();
    drop_sound(&mut s, "one", 10.0, 1, 1);
    drop_sound(&mut s, "two", 10.0, 1, 2);
    let (one, two) = (tile_title(&s, 1, 1), tile_title(&s, 1, 2));
    s.until("its length", |s| said_of(s, &one).contains("duration"));
    let said = said_of(&s, &one);
    assert_eq!(said, "; Audio, file one.wav, duration 10 seconds");
    assert!(s.shows(&strings::empty_tile(2, 1)));
    spoken_row(&s, &one).click_accesskit();
    s.settle();
    assert_eq!(s.selected(), std::slice::from_ref(&one));
    assert!(spoken_focus(&s).starts_with(&one));
    s.h.get_by_label(&strings::start_tile(&two))
        .click_accesskit();
    s.settle();
    s.advance(0.5);
    let said = said_of(&s, &two);
    assert!(said.starts_with(", playing;"), "{said}");
    assert!(said_of(&s, &one).starts_with(';'));
    assert_eq!(s.selected(), [one]);
}

/// A question is open over the list, then over a cart: a reader's press on a row, on GO, on the
/// sidebar's Reset and on a tile's start button does nothing, as a mouse's does; the question's own
/// button works, and then the row is chosen.
#[test]
fn a_readers_press_under_a_question_does_nothing() {
    use openlab_app::ui::actions::Action;
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0, 30.0]);
    s.click(strings::action(Action::ToggleSidebar));
    let row = |n: u32| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&row(1)).center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.until("the cue standing by", |s| s.standby() == Some(row(2)));
    let ask = |s: &mut Screen| {
        s.menu(strings::menu::HELP, strings::HELP_ITEM);
        s.until("the question", |s| s.h.state().question().is_some());
    };
    ask(&mut s);
    spoken_row(&s, &row(3)).click_accesskit();
    s.settle();
    s.go_button().click_accesskit();
    s.settle();
    let reset = strings::action(Action::ResetAll);
    let press = |s: &mut Screen, name: &str| {
        s.h.get_by_role_and_label(Role::Button, name)
            .click_accesskit();
        s.settle();
    };
    press(&mut s, reset);
    assert_eq!(s.standby(), Some(row(2)), "GO fires what it did");
    assert_eq!(
        s.store().active().count(),
        1,
        "nothing fired, nothing reset"
    );
    press(&mut s, strings::OK);
    assert!(
        s.h.state().question().is_none(),
        "the question's own button"
    );
    spoken_row(&s, &row(3)).click_accesskit();
    s.settle();
    s.until("the cue standing by", |s| s.standby() == Some(row(3)));
    press(&mut s, reset);

    s.click(strings::NEW_CART);
    s.settle();
    s.until("the cart is shown", |s| shown_is_cart(s));
    drop_sound(&mut s, "one", 10.0, 1, 1);
    let start = strings::start_tile(&tile_title(&s, 1, 1));
    ask(&mut s);
    press(&mut s, &start);
    s.advance(0.5);
    assert_eq!(tile_state(&s, 1, 1), WireCueState::Idle);
}

/// The reader's focus is on a sound's row and the mouse rests in the Target column: Return is the row's,
/// and no file is asked for or replaced.
#[test]
fn return_on_a_row_the_reader_is_on_asks_for_no_file() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b", "other"], 3.0);
    s.drop_files(&files[..2]);
    let rows = s.row_names();
    let media = |s: &Screen| {
        let cue = s.window().rows.all()[1].cue;
        s.store().cue(cue).unwrap().kind.media().cloned()
    };
    let before = media(&s);
    s.click_at(s.row(&rows[0]).center(), NONE);
    s.settle();
    s.picks.borrow_mut().push_back(files[2].clone());
    s.point(s.cell(&rows[1], Field::Target));
    spoken_row(&s, &rows[1]).focus();
    s.settle();
    s.key(NONE, Key::Enter);
    assert_eq!(s.picks.borrow().len(), 1, "no file was asked for");
    assert_eq!(media(&s), before);
    assert_eq!(s.selected(), [rows[1].clone()], "the row is chosen");
}

/// The reader's focus is on GO: Down goes to the next cue and takes the reader to its row, never to a
/// button beside GO, so Return after it makes and fires nothing.
#[test]
fn down_with_the_reader_on_go_takes_it_to_the_row_and_to_no_button() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0, 30.0]);
    let row = |n: u32| format!("{n} \u{b7} cue {n}");
    s.click_at(s.row(&row(1)).center(), NONE);
    s.settle();
    s.go_button().focus();
    s.settle();
    assert!(spoken_focus(&s).starts_with("GO: "));
    s.key(NONE, Key::ArrowDown);
    s.until("the cue standing by", |s| s.standby() == Some(row(2)));
    assert!(
        spoken_focus(&s).starts_with(&row(2)),
        "{}",
        spoken_focus(&s)
    );
    let rows = s.row_names();
    s.key(NONE, Key::Enter);
    assert_eq!(s.row_names(), rows, "no group is made");
    assert_eq!(s.store().active().count(), 0);
}

/// Everything in a workspace window that can be pressed has a name.
#[test]
fn whatever_can_be_pressed_has_a_name() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let nameless: Vec<String> = (s.h.root().children_recursive())
        .filter(|n| {
            let node = n.accesskit_node();
            let pressed = node.data().supports_action(egui::accesskit::Action::Click);
            pressed && !node.is_hidden() && node.label().is_none() && node.value().is_none()
        })
        .map(|n| format!("{:?} {:?}", n.accesskit_node().role(), n.rect()))
        .collect();
    assert_eq!(nameless, [""; 0]);
}

/// A stage covers its whole display over the app's windows: while a question is up the stages stand
/// back so that it can be seen, and cover again once it is answered.
#[test]
fn the_stages_stand_back_while_a_question_is_up_and_cover_again_once_it_is_answered() {
    let mut s = Screen::workspace();
    s.until_stages(false);
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.key(CTRL, Key::Q);
    assert!(s.shows(strings::QUIT_PLAYING));
    s.until_stages(true);
    s.click(strings::CANCEL);
    s.until_stages(false);
    assert!(s.store().is_playing(), "no cue is stopped for it");
}

/// A workspace that closes with its question up takes the question with it, and the stages cover.
#[test]
fn the_stages_cover_again_when_a_workspace_closes_with_its_question_up() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(strings::UNSAVED_TEXT));
    s.until_stages(true);
    let key = s.window().key;
    let _closed = s.h.state_mut().client.close(key, true);
    s.until("it is closed", |s| s.h.state().windows().is_empty());
    s.until_stages(false);
}

/// The system's file dialog is a window of its own, which a stage covers too. One left open while
/// the engine is started anew: the new engine, which knows of no question, is told of it.
#[test]
fn a_new_engine_is_told_of_the_file_dialog_that_is_up() {
    let mut s = Screen::workspace();
    s.picks.borrow_mut().push_back(std::path::PathBuf::new());
    s.key(CTRL, Key::O);
    s.until_stages(true);
    let old = s.engine_pid();
    kill_engine(&mut s);
    s.until("a new engine", |s| s.has_engine_after(old));
    s.until_stages(true);
}

/// The engine stands still and GO gets no answer: the window says so after ten seconds. The engine back at work
/// starts nothing for that press and nobody is told of it twice; GO pressed again plays one cue.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_go_said_to_have_got_no_answer_does_not_play_once_the_engine_is_back() {
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b", "c"], 30.0);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 3);
    let cues: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let first = s.row("1 \u{b7} a.wav").center();
    s.click_at(first, NONE);
    s.settle();
    let before = notices(&s);
    let paused = s.pause_engine();
    s.key_unanswered(NONE, Key::Space);
    s.frame();
    assert_eq!(notices(&s), before, "it is waited for");
    s.pass(10);
    s.until("no answer", |s| notices(s) == before + 1);
    s.h.get_by_label_contains("did not answer in time");
    drop(paused);
    s.settle();
    s.advance(0.5);
    let active = |s: &Screen| -> Vec<_> {
        (cues.iter().copied())
            .filter(|cue| s.store().state(*cue).state != WireCueState::Idle)
            .collect()
    };
    assert_eq!(active(&s), [], "it was said not to be done");
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} a.wav"));
    assert_eq!(notices(&s), before + 1, "said once");

    s.key(NONE, Key::Space);
    s.settle();
    s.advance(0.5);
    assert_eq!(active(&s), [cues[0]]);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} b.wav"));
    assert_eq!(notices(&s), before + 1);
}

/// A cue of a Timeline group set to follow: its row and the group's are marked broken, with why in
/// the tooltip, the inspector and Warnings, and both still play on GO. Set back, or dragged out of
/// the group, the marks are gone; undone, they are back.
#[test]
fn a_continue_in_a_timeline_group_is_marked_and_the_group_plays() {
    let mut s = Screen::workspace();
    s.add_waits(&[2.0, 2.0, 2.0]);
    let (child, last) = ("1 \u{b7} cue 1", "3 \u{b7} cue 3");
    s.click_at(s.row(child).center(), NONE);
    s.menu(strings::menu::CUES, "Group");
    s.key(NONE, Key::Escape);
    let group = s.selected()[0].clone();
    let around = s.window().selection.in_order(s.store())[0];
    let id = cue_id(1);
    let set = |s: &mut Screen, id, property| s.edit(Command::SetCueProperty { id, property });
    let timeline = openlab_core::GroupMode::Timeline;
    set(&mut s, around, CueProperty::GroupMode { value: timeline });
    let into = s.row(&group).center();
    s.drag(s.row(child).center(), into);
    assert_eq!(s.store().cue(around).unwrap().children().len(), 1);
    // The mark drawn in the row's status column is a broken cue's: its picture in red, white in
    // the row selected.
    let marked = |s: &Screen, title: &str| {
        let row = s.row(title);
        let column = Rect::from_min_size(row.left_top(), egui::vec2(28.0, row.height()));
        let red = openlab_app::ui::theme::Look::of(s.h.ctx.global_style().visuals.dark_mode).red;
        (s.h.output().shapes.iter()).any(|clipped| match &clipped.shape {
            egui::Shape::Mesh(mesh) => {
                column.contains(mesh.calc_bounds().center())
                    && mesh
                        .vertices
                        .iter()
                        .all(|v| v.color == red || v.color == egui::Color32::WHITE)
            }
            _ => false,
        })
    };
    assert!(!marked(&s, child) && !marked(&s, &group));

    s.click_at(s.row(child).center(), NONE);
    s.settle();
    choose_in(&mut s, strings::CONTINUE, &["Auto-follow"]);
    s.until("the cue is marked", |s| {
        s.shows(&format!("{child}, broken"))
    });
    s.settle();
    assert!(s.shows(&format!("{group}, broken")));
    assert!(marked(&s, child) && marked(&s, &group));
    let words = problem_words(&s, id);
    assert_eq!(words.len(), 1);
    assert!(tip_says(&mut s, id, &words[0]), "the tooltip says why");
    assert!(tip_says(&mut s, around, strings::BROKEN_INSIDE));
    assert!(warnings_say(&mut s, &words[0]), "Warnings says why");

    // Marked, it plays, and nothing of it is refused.
    s.click_at(s.row(&group).center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.until("both play", |s| playing(s, id) && playing(s, around));
    s.advance(3.0);
    s.until("both have ended", |s| {
        !playing(s, id) && !playing(s, around)
    });
    assert!(
        s.store()
            .warnings
            .iter()
            .all(|w| !format!("{w:?}").contains("CueBroken"))
    );
    s.settle();
    assert!(marked(&s, child) && marked(&s, &group));

    // Out of the group, back in by undo, and set back.
    let below = s.row(last).center_bottom() - egui::vec2(0.0, 2.0);
    s.drag(s.row(child).center(), below);
    s.until("no mark", |s| s.store().problems(id).is_empty());
    s.settle();
    assert!(!marked(&s, child) && !marked(&s, &group));
    s.key(CTRL, Key::Z);
    s.until("marked again", |s| !s.store().problems(id).is_empty());
    s.click_at(s.row(child).center(), NONE);
    s.settle();
    choose_in(&mut s, strings::CONTINUE, &["Do not continue"]);
    s.until("no mark", |s| s.store().problems(id).is_empty());
    s.settle();
    assert!(!marked(&s, child) && !marked(&s, &group));
}

// Text and hex on a network patch

/// Sets the type of the workspace's first destination on the settings' Network page.
fn set_patch(s: &mut Screen, cells: &[(&str, &str)], port: u16) {
    open_network(s);
    for (cell, item) in cells {
        choose_in(s, &words::row_field(cell, 0), &[item]);
    }
    type_in(s, &words::row_field(words::COL_HOST, 0), "127.0.0.1");
    type_in(s, &words::row_field(words::COL_PORT, 0), &port.to_string());
    s.click(words::DONE);
    s.settle();
}

fn open_network(s: &mut Screen) {
    s.key(CTRL, Key::Comma);
    s.until("the settings", |s| s.window().settings_open);
    let page = openlab_app::ui::settings::Page::Network;
    let category = page.category().name();
    let at = s.h.get_by_role_and_label(Role::ListItem, category).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    let at = s.h.get_by_role_and_label(Role::Tab, page.name()).rect();
    s.click_at(at.center(), NONE);
    s.settle();
}

/// Types a message into the Settings tab, Shift-Enter for each new line, and Enter.
fn type_message(s: &mut Screen, lines: &[&str]) {
    let at =
        s.h.get_by_role_and_label(Role::TextInput, strings::MESSAGE)
            .rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.key(NONE, Key::Backspace);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            s.key(SHIFT, Key::Enter);
        }
        if !line.is_empty() {
            s.type_text(line);
        }
    }
    s.key(NONE, Key::Enter);
    s.settle();
}

/// The datagrams come in.
fn datagrams(socket: &std::net::UdpSocket) -> Vec<Vec<u8>> {
    let mut got = Vec::new();
    let mut buffer = [0; 9000];
    while let Ok(n) = socket.recv(&mut buffer) {
        got.push(buffer[..n].to_vec());
    }
    got
}

/// GO, and what the listener gets over the next second.
fn go_heard(s: &mut Screen, socket: &std::net::UdpSocket) -> Vec<Vec<u8>> {
    s.key(NONE, Key::Space);
    let mut got = Vec::new();
    for _ in 0..10 {
        s.advance(0.1);
        got.extend(datagrams(socket));
    }
    got
}

fn stand_by(s: &mut Screen, id: CueId) {
    let action = openlab_core::protocol::TransportAction::SetPlayhead {
        list: s.window().list,
        cue: Some(id),
    };
    let key = s.window().key;
    s.h.state_mut().client.transport(key, action);
    s.settle();
}

fn network_text(s: &Screen, id: CueId) -> String {
    match &s.store().cue(id).unwrap().kind {
        CueKind::Network { send, .. } => send.text.clone(),
        _ => panic!("not a network cue"),
    }
}

fn port_of(socket: &std::net::UdpSocket) -> u16 {
    socket.local_addr().unwrap().port()
}

#[test]
fn a_text_patch_sends_what_was_typed() {
    let (mut s, socket) = network_cue();
    let id = s.window().selection.one().unwrap();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("wait"));
    s.settle();
    let wait = s.window().selection.one().unwrap();
    s.edit(openlab_app::cues::set(
        id,
        CueProperty::ContinueMode {
            value: ContinueMode::AutoFollow,
        },
    ));
    set_patch(
        &mut s,
        &[(words::COL_SENDS, "Text"), (words::COL_PROTOCOL, "UDP")],
        port_of(&socket),
    );
    select_row(&mut s, id);
    tab(&mut s, "Settings");
    type_message(&mut s, &["PLAY clip", "at 1"]);
    assert_eq!(network_text(&s, id), "PLAY clip\nat 1");
    for (role, name) in [
        (Role::ComboBox, strings::NET_FADE),
        (Role::ComboBox, strings::NET_RATE),
        (Role::TextInput, strings::DURATION),
    ] {
        assert!(!enabled(&s, role, name), "{name}");
    }
    assert!(says(&s, strings::NET_HINT_TEXT), "{:?}", s.drawn_words());
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    assert!(title.ends_with("PLAY clip"), "{title}");
    assert_eq!(s.cell_words(&title, Field::Duration), "");
    assert!(!Field::Duration.is_typed(s.store(), s.store().cue(id).unwrap()));

    // Send leaves the playhead where it is.
    stand_by(&mut s, id);
    let before = s.standby();
    datagrams(&socket);
    s.click(strings::SEND);
    s.settle();
    let mut sent = Vec::new();
    for _ in 0..10 {
        s.advance(0.1);
        sent.extend(datagrams(&socket));
    }
    assert_eq!(sent, [b"PLAY clip\nat 1".to_vec()]);
    assert_eq!(s.standby(), before);

    let sent = go_heard(&mut s, &socket);
    assert_eq!(sent, [b"PLAY clip\nat 1".to_vec()]);
    assert_eq!(s.store().state(id).state, WireCueState::Idle);
    assert!(playing(&s, wait), "the auto-follow goes on");
}

/// A listener on TCP that greets each connection before it reads; what it reads, as it comes.
fn greeting_device() -> (u16, std::sync::mpsc::Receiver<Vec<u8>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tell, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.write_all(b"READY 1.0\r\n");
            let mut buffer = [0; 1024];
            while let Ok(n) = stream.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                if tell.send(buffer[..n].to_vec()).is_err() {
                    return;
                }
            }
        }
    });
    (port, heard)
}

#[test]
fn a_hex_patch_sends_bytes() {
    let (mut s, _socket) = network_cue();
    let (port, heard) = greeting_device();
    let first = s.window().selection.one().unwrap();
    s.menu(strings::menu::CUES, "Network");
    s.settle();
    let second = s.window().selection.one().unwrap();
    set_patch(
        &mut s,
        &[(words::COL_SENDS, "Hex"), (words::COL_PROTOCOL, "TCP")],
        port,
    );
    for (id, typed) in [(first, "02 41 4f 0D"), (second, "02414f0D")] {
        select_row(&mut s, id);
        tab(&mut s, "Settings");
        choose_in(&mut s, strings::DESTINATION, &["Rig"]);
        type_message(&mut s, &[typed]);
        assert_eq!(network_text(&s, id), typed, "kept as typed");
    }
    assert!(says(&s, strings::NET_HINT_HEX));
    let no_gap = Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::MinGoInterval { value: 0.0 },
    };
    s.edit(no_gap);
    stand_by(&mut s, first);
    s.key(NONE, Key::Space);
    s.key(NONE, Key::Space);
    s.advance(0.1);
    let mut got = Vec::new();
    s.until("the device hears both", |s| {
        s.advance(0.1);
        got.extend(heard.try_iter().flatten());
        got.len() >= 8
    });
    assert_eq!(got, [0x02, 0x41, 0x4F, 0x0D, 0x02, 0x41, 0x4F, 0x0D]);
}

#[test]
fn a_wrong_message_breaks_the_cue() {
    use openlab_core::NetworkTextProblem as P;
    let (mut s, socket) = network_cue();
    let id = s.window().selection.one().unwrap();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("wait"));
    s.settle();
    let wait = s.window().selection.one().unwrap();
    let port = port_of(&socket);
    set_patch(&mut s, &[(words::COL_SENDS, "Hex")], port);
    let wrong = |s: &mut Screen, typed: &str, why: P| {
        select_row(s, id);
        tab(s, "Settings");
        if typed.is_empty() {
            type_message(s, &[]);
        } else {
            type_message(s, &[typed]);
        }
        assert_eq!(network_text(s, id), typed, "kept as typed");
        assert!(selected_broken(s), "{typed}");
        let words = strings::problem(
            &openlab_core::protocol::WireProblem::NetworkTextInvalid { problem: why },
            "network",
            &|_| String::new(),
        );
        assert_eq!(problem_words(s, id), std::slice::from_ref(&words));
        assert!(s.shows(&words), "the tab says why: {words}");
        assert!(warnings_say(s, &words), "Warnings says it: {words}");
    };
    wrong(&mut s, "02 4G", P::NotHex);
    wrong(&mut s, "02 4", P::OddDigits);
    wrong(&mut s, "", P::Empty);
    // GO passes over it: the next cue goes.
    s.advance(1.0);
    stand_by(&mut s, id);
    assert!(go_heard(&mut s, &socket).is_empty());
    let next = openlab_app::cues::title(s.store(), s.store().cue(wait).unwrap());
    assert!(s.standby().is_some_and(|n| n.ends_with(&next)), "{next}");
    s.key(NONE, Key::Space);
    play_until(&mut s, "the cue after it", |s| playing(s, wait));

    set_patch(&mut s, &[(words::COL_SENDS, "Text")], port);
    wrong(&mut s, "caf\u{e9}", P::NotAscii);
    select_row(&mut s, id);
    type_message(&mut s, &["cafe"]);
    assert!(!selected_broken(&s), "the mark goes at once");
}

#[test]
fn changing_the_type_keeps_both_messages() {
    let (mut s, socket) = network_cue();
    let id = s.window().selection.one().unwrap();
    make_fade(&mut s, "/x #v#", "1D fade", "3");
    stand_by(&mut s, id);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert!(playing(&s, id));
    let to = |s: &mut Screen, item: &str| {
        open_network(s);
        choose_in(s, &words::row_field(words::COL_SENDS, 0), &[item]);
        s.click(words::DONE);
        s.settle();
    };
    to(&mut s, "Text");
    // The run goes on as it began, to its last value.
    let mut heard = received(&socket);
    for _ in 0..35 {
        s.advance(0.1);
        heard.extend(received(&socket));
    }
    assert!(!playing(&s, id));
    assert_eq!(heard.last().map(String::as_str), Some("/x f:1.000"));
    assert!(heard.iter().all(|m| m.starts_with("/x f:")), "{heard:?}");

    select_row(&mut s, id);
    tab(&mut s, "Settings");
    assert!(selected_broken(&s), "it has no text");
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());
    assert_eq!(s.cell_words(&title, Field::Duration), "");
    assert_eq!(field_text(&s, strings::MESSAGE), "");
    let empty = openlab_core::protocol::WireProblem::NetworkTextInvalid {
        problem: openlab_core::NetworkTextProblem::Empty,
    };
    assert!(says(
        &s,
        &strings::problem(&empty, "network", &|_| String::new())
    ));
    type_message(&mut s, &["PLAY"]);
    assert!(!selected_broken(&s));

    to(&mut s, "OSC");
    select_row(&mut s, id);
    assert_eq!(field_text(&s, strings::MESSAGE), "/x #v#");
    assert_eq!(shown_in(&s, strings::NET_FADE), "1D fade");
    assert!(enabled(&s, Role::ComboBox, strings::NET_FADE));
    assert_eq!(field_text(&s, strings::DURATION), "00:03.000");
    assert_eq!(network_text(&s, id), "PLAY", "kept for a text patch");

    // One change at a time: the type, the message, the type.
    let message = |s: &Screen| s.store().workspace().network_patches[0].message;
    s.key(CTRL, Key::Z);
    assert_eq!(message(&s), openlab_core::NetworkMessageType::Text);
    assert_eq!(network_text(&s, id), "PLAY");
    s.key(CTRL, Key::Z);
    assert_eq!(network_text(&s, id), "");
    s.key(CTRL, Key::Z);
    assert_eq!(message(&s), openlab_core::NetworkMessageType::Osc);
}

#[test]
fn text_cues_survive_save_paste_and_import() {
    use openlab_core::NetworkMessageType as T;
    let (mut s, _socket) = network_cue();
    type_in(&mut s, strings::MESSAGE, "/x 1");
    for (n, message, name, typed) in [
        (901, T::Text, "Desk", "PLAY"),
        (902, T::Hex, "Lamp", "02 41"),
    ] {
        let mut patch = s.store().workspace().network_patches[0].clone();
        patch.id = openlab_core::NetworkPatchId(cue_id(n).0);
        patch.name = name.into();
        patch.message = message;
        s.edit(Command::AddNetworkPatch { index: 0, patch });
        s.menu(strings::menu::CUES, "Network");
        tab(&mut s, "Settings");
        choose_in(&mut s, strings::DESTINATION, &[name]);
        type_message(&mut s, &[typed]);
    }
    let kinds = |s: &Screen| -> Vec<CueKind> {
        let cues = &s.store().workspace().cue_lists[0].cues;
        cues.iter().map(|c| c.kind.clone()).collect()
    };
    let patches = |s: &Screen| s.store().workspace().network_patches.clone();
    let (kinds_before, patches_before) = (kinds(&s), patches(&s));
    let types: Vec<T> = patches_before.iter().map(|p| p.message).collect();
    assert_eq!(types[..3], [T::Hex, T::Text, T::Osc]);

    // The network settings in a file of their own.
    open_network(&mut s);
    let settings = s.dir.path().join("rig.openlabsettings");
    s.picks.borrow_mut().push_back(settings.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| settings.is_file());
    s.click(words::DONE);
    s.settle();

    let file = s.dir.path().join("raw.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL | SHIFT, Key::S);
    s.until("saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::O);
    s.until("it is open", |s| {
        !s.h.state().windows().is_empty() && s.row_names().len() == 3
    });
    assert_eq!(kinds(&s), kinds_before);
    assert_eq!(patches(&s), patches_before);

    // Copied, the workspace closed, and pasted into a new one once it has the destinations.
    let first = s.row(&s.row_names()[0].clone()).center();
    s.click_at(first, NONE);
    let last = s.row(&s.row_names()[2].clone()).center();
    s.click_at(last, SHIFT);
    assert_eq!(s.selected().len(), 3);
    s.copy();
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.click(strings::LAUNCH_NEW);
    s.until("a new workspace", |s| !s.h.state().windows().is_empty());
    // They are brought in, then again over one whose type was changed.
    for again in [true, false] {
        open_network(&mut s);
        s.picks.borrow_mut().push_back(settings.clone());
        s.click(words::IMPORT);
        s.choose_in_menu(&[words::FROM_FILE]);
        s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
        s.until_stages(true);
        for _ in 0..5 {
            s.key(NONE, Key::ArrowDown);
        }
        s.key(NONE, Key::Space);
        s.click(words::IMPORT_GO);
        s.settle();
        s.until_stages(false);
        assert!(!s.shows(words::IMPORT_KEYS));
        s.settle();
        s.click(words::DONE);
        s.settle();
        for patch in &patches_before {
            let now = patches(&s).into_iter().find(|p| p.id == patch.id);
            assert_eq!(now.as_ref(), Some(patch), "{:?}", patches(&s));
        }
        if again {
            let value = T::Osc;
            s.edit(Command::SetNetworkPatchProperty {
                id: patches_before[1].id,
                property: openlab_core::NetworkPatchProperty::Message { value },
            });
        }
    }
    s.paste();
    s.until("the pasted cues", |s| s.row_names().len() == 3);
    assert_eq!(kinds(&s), kinds_before);
    let broken = |s: &Screen, id| s.store().state(id).state == WireCueState::Broken;
    assert!(list_cues(&s).into_iter().all(|id| !broken(&s, id)));
}

#[test]
fn a_dead_device_does_not_hold_the_show() {
    let (mut s, _socket) = network_cue();
    let id = s.window().selection.one().unwrap();
    set_patch(
        &mut s,
        &[(words::COL_SENDS, "Text"), (words::COL_PROTOCOL, "TCP")],
        9,
    );
    // A documentation address: nothing is there to answer.
    open_network(&mut s);
    type_in(&mut s, &words::row_field(words::COL_HOST, 0), "192.0.2.1");
    s.click(words::DONE);
    s.settle();
    select_row(&mut s, id);
    tab(&mut s, "Settings");
    type_message(&mut s, &["PLAY"]);
    let files = sounds(&s, &["thunder"], 5.0);
    s.drop_files(&files);
    s.until("the sound", |s| s.store().durations.len() == 1);
    let sound = list_cues(&s)[1];
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    let warnings = |s: &Screen| openlab_app::ui::warnings::count(s.store());
    let before = warnings(&s);
    stand_by(&mut s, id);
    s.key(NONE, Key::Space);
    s.advance(0.6);
    assert_eq!(
        s.store().state(id).state,
        WireCueState::Idle,
        "it completes"
    );
    s.key(NONE, Key::Space);
    s.advance(0.1);
    assert!(playing(&s, sound), "the sound starts on time");
    s.until("the warning", |s| warnings(s) > before);
    assert!(s.h.state().question().is_none());
    s.key(CTRL, Key::B);
    s.until("the status window", |s| s.window().warnings_open);
    let drawn = s.drawn_words();
    let named = |t: &str| drawn.iter().any(|(w, _, _)| w.contains(t));
    assert!(named("PLAY"), "it names the cue: {drawn:?}");
    let key = key_of(&s);
    s.h.state_mut().window_mut(key).unwrap().warnings_open = false;
    s.key(NONE, Key::Escape);
    play_until(&mut s, "stopped", |s| !playing(s, sound));

    // The network's output off: both run, the row says so, and nothing is told.
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    s.overrides_known();
    for name in [
        words::OVERRIDE_EXTERNAL_OUTPUT,
        words::OVERRIDE_LOCAL_OUTPUT,
    ] {
        s.click(name);
        s.settle();
    }
    s.until("the override", |s| {
        s.advance(0.3);
        let status = s.store().status.as_ref();
        status.is_some_and(|st| st.network_output_disabled)
    });
    assert!(openlab_app::ui::cue_list::held_back(
        s.store(),
        s.store().cue(id).unwrap()
    ));
    assert!(
        s.h.query_all_by_label_contains(", output switched off")
            .count()
            > 0
    );
    s.advance(1.0);
    stand_by(&mut s, id);
    let before = s.store().log.len();
    s.key(NONE, Key::Space);
    s.advance(0.6);
    s.key(NONE, Key::Space);
    play_until(&mut s, "the sound", |s| playing(s, sound));
    let of_it: Vec<_> = (s.store().log.iter().skip(before))
        .map(|(_, e)| e.message.clone())
        .filter(|m| m.contains("PLAY"))
        .collect();
    assert!(of_it.iter().any(|m| m.contains("not sent")), "{of_it:?}");
    assert!(of_it.iter().all(|m| m.contains("not sent")), "{of_it:?}");
}

// The desktops behind the stages, on a stand-in for the computer's.

/// Tools > `item`, and the change carried out.
fn change_desktops(s: &mut Screen, item: &str) {
    s.menu(strings::menu::TOOLS, item);
    s.until("the desktops changed", |s| {
        s.h.state().desktop.can_black_out()
    });
}

fn restore_is_on(s: &mut Screen) -> bool {
    let item = strings::menu::RESTORE_DESKTOPS;
    menu_items(s, strings::menu::TOOLS, &[item])[0].1
}

const BLACK_OUT: &str = strings::menu::BLACK_OUT_DESKTOPS;
const RESTORE: &str = strings::menu::RESTORE_DESKTOPS;
const BLACK: (bool, u32) = (false, 0);

#[test]
fn black_out_and_restore() {
    let mut s = Screen::workspace();
    // With no system given the items are off: no test reaches the computer's own desktop.
    let off = menu_items(&mut s, strings::menu::TOOLS, &[BLACK_OUT, RESTORE]);
    assert!(off.iter().all(|(_, on)| !on));
    let desktops = common::Desktops::stand_in(&mut s);
    assert!(!restore_is_on(&mut s), "nothing noted");
    let before = s.store().document.clone();

    change_desktops(&mut s, BLACK_OUT);
    assert_eq!(desktops.shown(), BLACK);
    assert!(
        desktops.noted.lock().unwrap().is_some(),
        "noted on the disk before anything was changed"
    );
    assert!(restore_is_on(&mut s));
    change_desktops(&mut s, RESTORE);
    assert_eq!(desktops.shown(), (true, common::TEAL));
    assert!(!restore_is_on(&mut s));
    assert!(!desktops.file.exists());
    let after = s.store().document.clone();
    assert_eq!(
        (after.dirty, after.undo_name),
        (before.dirty, before.undo_name)
    );
    assert_eq!(s.h.state().client.docs()[0].notices.len(), 0);
}

#[test]
fn twice_and_after_a_restart() {
    let mut s = Screen::workspace();
    let desktops = common::Desktops::stand_in(&mut s);
    change_desktops(&mut s, BLACK_OUT);
    change_desktops(&mut s, BLACK_OUT);
    // A display plugged in has the pictures on again.
    {
        let mut state = desktops.state.lock().unwrap();
        state.displays.push(openlab_adapters::desktop::Display {
            id: "V3".into(),
            lost: false,
        });
        state.pictures = true;
    }
    change_desktops(&mut s, BLACK_OUT);
    assert_eq!(desktops.shown(), BLACK);

    desktops.start(&mut s);
    assert!(restore_is_on(&mut s), "noted by the app that ended");
    change_desktops(&mut s, RESTORE);
    assert_eq!(
        desktops.shown(),
        (true, common::TEAL),
        "the first ones, not black"
    );

    // A damaged note, one that is none and one far too long: nothing to put back, and no crash.
    let long = format!("{}{}", r#"{"pictures":true,"colour":1}"#, " ".repeat(9000));
    for bad in ["{", "[]", r#"{"pictures":true,"colour":4294967295}"#, &long] {
        std::fs::write(&desktops.file, bad).unwrap();
        desktops.start(&mut s);
        assert_eq!(s.h.state().desktop.note(), None, "{bad:.40}");
    }
}

#[test]
fn nothing_shows_after_a_panic() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let movie = s.dir.path().join("clip.mov");
    if let Err(why) = common::make_movie(&host, &movie, "h264", 100, 25) {
        return common::skip(&format!("no test movie here: {why}"));
    }
    if !common::stage_required() && common::decodes_reliably(&host, &movie) != Ok(true) {
        return common::skip("the movie decodes in a virtual machine's hardware");
    }
    s.drop_files(&[movie]);
    s.until("the movie's length", |s| s.store().durations.len() == 1);
    let id = s.window().rows.all()[0].cue;
    let desktops = common::Desktops::stand_in(&mut s);
    s.key(CTRL | SHIFT, Key::CloseBracket);
    assert!(s.h.state().client.docs()[0].show_mode());
    s.click("GO");
    s.advance(1.0);
    assert!(display_frame(&mut s).is_some());
    change_desktops(&mut s, BLACK_OUT);
    assert_eq!(s.store().state(id).state, WireCueState::Running);

    s.key(NONE, Key::Escape);
    s.advance(6.0);
    assert_eq!(s.store().state(id).state, WireCueState::Idle);
    assert_eq!(display_frame(&mut s), None);
    assert_eq!(desktops.shown(), BLACK, "what is left is black");
    assert!(s.h.state().question().is_none());

    s.click_at(s.row("1 \u{b7} clip.mov").center(), NONE);
    s.click("GO");
    s.advance(1.0);
    assert!(
        display_frame(&mut s).is_some(),
        "the next one plays as ever"
    );
}

#[test]
fn what_cannot_be_put_back_is_said() {
    let mut s = Screen::workspace();
    let desktops = common::Desktops::stand_in(&mut s);
    let last = |s: &Screen| s.h.state().client.docs()[0].notices.back().cloned();
    s.key(CTRL | SHIFT, Key::CloseBracket);
    change_desktops(&mut s, BLACK_OUT);
    // One display given a picture by hand, which shows the pictures again, and the other's file gone.
    {
        let mut state = desktops.state.lock().unwrap();
        state.pictures = true;
        state.displays[1].lost = true;
    }
    change_desktops(&mut s, RESTORE);
    assert_eq!(
        desktops.shown(),
        (true, common::TEAL),
        "all that was changed is back, whatever Windows shows for the lost file"
    );
    let said = strings::desktop::lost(&[strings::desktop::numbered(2)]);
    assert_eq!(last(&s), Some(said.clone()));
    assert!(s.shows(&said), "in the footer");
    assert!(s.h.state().question().is_none(), "nothing asked");
    assert!(!restore_is_on(&mut s), "nothing is left to put back");

    // Windows refuses to show pictures whose file is gone: black still, said, and tried again later.
    change_desktops(&mut s, BLACK_OUT);
    *desktops.refuses.lock().unwrap() = (false, true);
    change_desktops(&mut s, RESTORE);
    assert_eq!(desktops.shown(), BLACK);
    let still = strings::desktop::still_black(&[strings::desktop::numbered(2)]);
    assert_eq!(last(&s), Some(still));
    desktops.state.lock().unwrap().displays[1].lost = false;
    *desktops.refuses.lock().unwrap() = (false, false);
    change_desktops(&mut s, RESTORE);
    assert_eq!(desktops.shown(), (true, common::TEAL));

    // Refused half way: said, and what was changed can be put back.
    *desktops.refuses.lock().unwrap() = (false, true);
    change_desktops(&mut s, BLACK_OUT);
    assert_eq!(last(&s).as_deref(), Some(strings::desktop::NOT_BLACK));
    *desktops.refuses.lock().unwrap() = (false, false);
    change_desktops(&mut s, RESTORE);
    assert_eq!(desktops.shown(), (true, common::TEAL));
    *desktops.refuses.lock().unwrap() = (true, false);
    change_desktops(&mut s, BLACK_OUT);
    assert!(!restore_is_on(&mut s), "nothing was changed");

    // Another colour chosen by hand stays.
    *desktops.refuses.lock().unwrap() = (false, false);
    change_desktops(&mut s, BLACK_OUT);
    desktops.state.lock().unwrap().colour = 7;
    change_desktops(&mut s, RESTORE);
    assert_eq!(desktops.shown(), (false, 7));

    // A system that does not answer holds nothing up: GO is taken, and the footer says it once.
    let hung = desktops.hung.lock().unwrap();
    s.menu(strings::menu::TOOLS, BLACK_OUT);
    s.pass(11);
    s.until("it is said", |s| {
        last(s).as_deref() == Some(strings::desktop::NO_ANSWER)
    });
    assert!(!s.h.state().desktop.can_black_out(), "one at a time");
    drop(hung);
    s.until("answered", |s| s.h.state().desktop.can_black_out());
    assert_eq!(desktops.shown(), BLACK);
}

/// With the caret in a field the menus are the Mac's: what acts on the cues is off, its keys too,
/// and Cut, Copy, Paste and Select All are the field's.
#[test]
fn a_menu_opened_while_a_name_is_typed_leaves_the_selected_cue_alone() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let files = sounds(&s, &["a", "b"], 5.0);
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 2);
    let ids = list_cues(&s);
    s.edit(Command::SetCueProperty {
        id: ids[1],
        property: CueProperty::Name {
            value: "Rain".into(),
        },
    });
    select_row(&mut s, ids[0]);
    s.copy();
    select_row(&mut s, ids[1]);
    let menus: [(&str, &[&str]); 3] = [
        (m::EDIT, &[m::PASTE_PROPERTIES, m::DELETE]),
        (
            m::TOOLS,
            &[
                m::DELETE_NUMBERS,
                m::JUMP_TO_TARGETS,
                m::PASTE_LEVELS,
                m::PASTE_FADE_SHAPE,
                m::TAKE_LEVELS,
                m::TAKE_GEOMETRY,
                m::REVERT_FADE,
            ],
        ),
        (
            m::VIEW,
            &[
                m::SELECT_CUE,
                m::SELECT_NEXT,
                m::SELECT_PREVIOUS,
                m::NEXT_TAB,
                m::PREVIOUS_TAB,
                m::MOVE_PLAYHEAD_TO_CUE,
                m::PLAYHEAD_NEXT,
                m::PLAYHEAD_PREVIOUS,
                m::NEXT_SEQUENCE,
                m::PREVIOUS_SEQUENCE,
            ],
        ),
    ];
    let edit = menu_items(&mut s, m::EDIT, menus[0].1);
    assert!(edit.iter().all(|i| i.1), "on with no caret: {edit:?}");
    let levels = menu_items(&mut s, m::TOOLS, &[m::PASTE_LEVELS, m::PASTE_FADE_SHAPE]);
    assert!(levels.iter().all(|i| i.1), "on with no caret: {levels:?}");
    let view = menu_items(&mut s, m::VIEW, menus[2].1);
    assert!(view.iter().all(|i| i.1), "on with no caret: {view:?}");

    let field = |s: &Screen| s.h.get_by_role_and_label(Role::TextInput, "Name").rect();
    for (menu, items) in menus {
        s.click_at(field(&s).center(), NONE);
        let on = menu_items(&mut s, menu, items);
        let on: Vec<_> = items.iter().zip(on).filter(|(_, i)| i.1).collect();
        assert!(on.is_empty(), "{menu}: {on:?}");
    }
    s.click_at(field(&s).center(), NONE);
    let before = s.store().revision();
    s.click(m::TOOLS);
    let at = s.menu_row(m::PASTE_LEVELS).row.center();
    s.click_at(at, NONE);
    s.key(NONE, Key::Escape);
    assert_eq!(s.store().revision(), before, "a greyed row is never run");

    // The keys: the prompt and the playhead's wait, moving the cue does not.
    s.click_at(field(&s).center(), NONE);
    s.key(CTRL, Key::J);
    assert!(!s.shows(strings::PROMPT_SELECT));
    s.key(CTRL | SHIFT, Key::J);
    assert!(!s.shows(strings::PROMPT_MOVE));
    s.key(CTRL | Modifiers::ALT, Key::ArrowUp);
    s.until("the cue is moved up", |s| list_cues(s) == [ids[1], ids[0]]);

    // Edit > Select All, Cut and Paste, the caret in the name.
    s.click_at(field(&s).center(), NONE);
    s.menu(m::EDIT, m::SELECT_ALL);
    assert_eq!(s.window().selection.one(), Some(ids[1]), "not the cues");
    s.menu(m::EDIT, m::CUT);
    assert_eq!(field_text(&s, "Name"), "");
    assert_eq!(list_cues(&s).len(), 2, "no cue is cut");
    assert_eq!(s.clipboard, "Rain");
    s.type_text("Heavy ");
    s.click(m::EDIT);
    let paste = format!("{} Ctrl+V", m::PASTE);
    s.until("the engine has the name", |s| {
        !s.menu_item(&paste).accesskit_node().is_disabled()
    });
    let at = s.menu_item(&paste).rect().center();
    s.click_at(at, NONE);
    s.settle();
    s.paste();
    assert_eq!(field_text(&s, "Name"), "Heavy Rain");
    assert_eq!(list_cues(&s).len(), 2, "no cue is pasted");

    // A cell of the list closes as the menu opens: nothing is left to cut from, and not the cue instead.
    let cues = [m::CUT, m::COPY, m::PASTE, m::DELETE, m::SELECT_ALL];
    select_row(&mut s, ids[0]);
    s.key(NONE, Key::N);
    s.type_text("7");
    let on = menu_items(&mut s, m::EDIT, &cues);
    assert!(on.iter().all(|i| !i.1), "typed in the cell: {on:?}");
    s.until("the number is kept", |s| {
        s.store()
            .cue(ids[0])
            .is_some_and(|c| c.number.as_deref() == Some("7"))
    });
    select_row(&mut s, ids[0]);
    let on = menu_items(&mut s, m::EDIT, &cues);
    assert!(on.iter().all(|i| i.1), "back in the list: {on:?}");
}

/// The rows of the open menu that are blue.
fn blue_rows(s: &Screen, items: &[&str]) -> Vec<String> {
    let blue = items.iter().filter(|i| s.menu_row(i).fill.a() != 0);
    blue.map(|i| (*i).to_owned()).collect()
}

/// One row of a menu is highlighted, the pointer's or the keys', whichever moved last, and Return
/// runs it; so in a submenu and a cue's own menu.
#[test]
fn the_pointer_and_the_keys_share_one_highlighted_row_and_return_runs_it() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    let rows = [
        m::INSPECTOR,
        m::CUE_TOOLBAR,
        m::GO_AREA,
        m::TOOLBOX,
        m::SIDEBAR,
    ];
    s.click(m::VIEW);
    s.settle();
    let at = |s: &Screen, item: &str| s.menu_row(item).row.center();
    let go_area = at(&s, m::GO_AREA);
    s.point(go_area);
    s.frame();
    assert_eq!(blue_rows(&s, &rows), [m::GO_AREA]);
    // The keys go on from the pointer's row, and the pointer resting there does not take it back.
    s.key(NONE, Key::ArrowDown);
    assert_eq!(blue_rows(&s, &rows), [m::TOOLBOX]);
    s.point(go_area);
    s.key(NONE, Key::ArrowDown);
    assert_eq!(blue_rows(&s, &rows), [m::SIDEBAR]);
    // Moved, it does, and Return runs its row, not the keys'.
    let inspector = at(&s, m::INSPECTOR);
    s.point(inspector);
    s.frame();
    assert_eq!(blue_rows(&s, &rows), [m::INSPECTOR]);
    let before = s.window().layout.clone();
    assert!(before.inspector);
    s.key(NONE, Key::Enter);
    let after = s.window().layout.clone();
    assert!(!after.inspector, "the pointer's row is run");
    assert_eq!(after.sidebar, before.sidebar, "the keys' row is not");
    assert!(!s.shows(m::ENTER_FULL_SCREEN), "the menu is closed");

    // A greyed row is never blue and never run.
    s.click(m::VIEW);
    s.settle();
    s.point(at(&s, m::MOVE_UP));
    s.frame();
    assert!(blue_rows(&s, &[m::MOVE_UP]).is_empty());
    s.key(NONE, Key::Enter);
    assert!(s.shows(m::ENTER_FULL_SCREEN), "nothing is run");
    s.key(NONE, Key::Escape);

    // A submenu opened by the pointer closes as the keys go on, and stays so under it.
    s.click(m::FILE);
    s.settle();
    s.point(at(&s, m::SHOW_FILES));
    s.settle();
    s.point(at(&s, m::COPY_MEDIA));
    s.frame();
    let inside = [m::SHOW_FILES, m::COPY_MEDIA, m::TEMPLATES];
    assert_eq!(blue_rows(&s, &inside[1..]), [m::COPY_MEDIA]);
    s.point(at(&s, m::SHOW_FILES));
    s.settle();
    s.key(NONE, Key::ArrowDown);
    s.settle();
    s.frame();
    assert!(!s.shows(m::COPY_MEDIA), "its submenu is closed");
    assert_eq!(
        blue_rows(&s, &[m::SHOW_FILES, m::TEMPLATES]),
        [m::TEMPLATES]
    );
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);

    // A cue's own menu.
    s.add_waits(&[1.0]);
    let row = s.row("1 \u{b7} cue 1").center();
    s.click_at(row, NONE);
    s.right_click_at(row);
    s.settle();
    let items = [strings::ROW_LOAD, m::CUT];
    s.point(at(&s, items[0]));
    s.frame();
    assert_eq!(blue_rows(&s, &items), [items[0]]);
    s.key(NONE, Key::ArrowDown);
    assert_eq!(blue_rows(&s, &items), [items[1]]);
}

// The length of a group in the list and the Basics tab, and a playlist child's time to the next
// one as its Post-Wait, as the macOS app draws them, on the Mac's `GroupLengths` test show: tones
// A 10 s, B 5 s and C 5 s in a start first, an enter, a timeline, a playlist and a random group of
// A and B, an empty group, a playlist of A, B and C, and a timeline of one 1 s wait.

const START_FIRST: u32 = 10;
const ENTER: u32 = 20;
const TIMELINE: u32 = 30;
const PLAYLIST: u32 = 40;
const RANDOM: u32 = 50;
const EMPTY: u32 = 60;
const THREE: u32 = 70;
const INTERVAL: u32 = 80;
const HOLD: u32 = 81;
const A: u32 = 71;
const B: u32 = 72;
const C: u32 = 73;

/// A cue of the show.
fn gl(n: u32) -> CueId {
    CueId(uuid::Uuid::parse_str(&format!("00001055-0000-4000-8000-{n:012}")).unwrap())
}

/// The show open, its files made and read, every group open and every row in view.
fn lengths_show() -> Screen {
    let look = Look {
        size: [1280.0, 1600.0],
        ..Look::default()
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    let shows = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../mac/TestShows");
    let folder = s.dir.path().join("GroupLengths");
    std::fs::create_dir_all(folder.join("media")).unwrap();
    for (name, seconds) in [("a", 10.0), ("b", 5.0), ("c", 5.0)] {
        wav(&folder.join(format!("media/{name}.wav")), seconds);
    }
    let file = folder.join("GroupLengths.openlab");
    std::fs::copy(shows.join("GroupLengths/GroupLengths.openlab"), &file).unwrap();
    s.hand_over(vec![file]);
    s.until("the show's window", |s| {
        s.h.state().windows().len() == 1 && !s.h.state().windows()[0].list.0.is_nil()
    });
    s.until("the lengths", |s| {
        s.store().shown_length(gl(THREE)) == Some(20.0)
    });
    s.settle();
    for group in [
        START_FIRST,
        ENTER,
        TIMELINE,
        PLAYLIST,
        RANDOM,
        THREE,
        INTERVAL,
    ] {
        open_group(&mut s, group, Key::ArrowRight);
    }
    s
}

fn open_group(s: &mut Screen, group: u32, key: Key) {
    let title = title_of(s, gl(group));
    click_main_row(s, &title);
    s.key(NONE, key);
}

fn title_of(s: &Screen, id: CueId) -> String {
    openlab_app::cues::title(s.store(), s.store().cue(id).unwrap())
}

fn words(s: &Screen, n: u32, field: Field) -> String {
    s.cell_words(&title_of(s, gl(n)), field)
}

/// The Duration or the Post-Wait cell as seconds; NaN for none, so a comparison with it fails.
fn read(s: &Screen, n: u32, field: Field) -> f64 {
    openlab_app::times::parse(&words(s, n, field)).unwrap_or(f64::NAN)
}

fn near(s: &Screen, n: u32, field: Field, seconds: f64) -> bool {
    (read(s, n, field) - seconds).abs() < 0.2
}

/// Waits for cells to read as said.
fn reads(s: &mut Screen, field: Field, expected: &[(u32, &str)], what: &str) {
    let what = format!("{what}: {expected:?}");
    s.until(&what, |s| {
        s.frame();
        expected.iter().all(|(n, t)| words(s, *n, field) == *t)
    });
}

/// The bars drawn in a row, left to right: each one's frame, part filled and colour.
fn row_bars(s: &Screen, title: &str) -> Vec<(Rect, f32, egui::Color32)> {
    fn rects<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Vec(all) => all.iter().for_each(|s| rects(s, out)),
            egui::Shape::Rect(r) => out.push(r),
            _ => {}
        }
    }
    let row = s.row(title);
    let mut all = Vec::new();
    for clipped in &s.h.output().shapes {
        rects(&clipped.shape, &mut all);
    }
    let framed = all.iter().filter(|r| {
        r.stroke.width == 1.0
            && (r.rect.height() - (row.height() - 6.0)).abs() < 1.0
            && (r.rect.center().y - row.center().y).abs() < 1.0
            && r.rect.width() > 30.0
            && r.rect.width() < 150.0
    });
    let mut bars: Vec<_> = framed
        .map(|frame| {
            let filled = all.iter().find(|r| {
                r.fill != egui::Color32::TRANSPARENT
                    && r.rect.min.distance(frame.rect.min) < 0.5
                    && (r.rect.height() - frame.rect.height()).abs() < 0.5
            });
            let part = filled.map_or(0.0, |r| r.rect.width() / frame.rect.width());
            (frame.rect, part, frame.stroke.color)
        })
        .collect();
    bars.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
    bars
}

/// The bar in one cell: the part filled and its colour.
fn bar_in(s: &Screen, n: u32, field: Field) -> Option<(f32, egui::Color32)> {
    let title = title_of(s, gl(n));
    let cell = openlab_app::ui::cue_list::column(s.row(&title), field, false);
    let found = row_bars(s, &title).into_iter();
    found
        .filter(|(frame, ..)| cell.contains(frame.center()))
        .map(|(_, part, colour)| (part, colour))
        .next()
}

fn part(s: &Screen, n: u32, field: Field) -> f32 {
    bar_in(s, n, field).map_or(f32::NAN, |b| b.0)
}

fn green(s: &Screen, n: u32, field: Field) -> bool {
    bar_in(s, n, field).is_some_and(|(_, c)| c.g() > c.r())
}

fn yellow(s: &Screen, n: u32, field: Field) -> bool {
    bar_in(s, n, field).is_some_and(|(_, c)| c.r() > c.g())
}

fn prop(s: &mut Screen, id: CueId, property: CueProperty) {
    s.edit(Command::SetCueProperty { id, property });
}

fn group_mode(s: &mut Screen, n: u32, value: openlab_core::GroupMode) {
    prop(s, gl(n), CueProperty::GroupMode { value });
}

fn playlist_mode(loop_: bool, shuffle: bool) -> openlab_core::GroupMode {
    openlab_core::GroupMode::Playlist { loop_, shuffle }
}

fn crossfade(s: &mut Screen, n: u32, on: bool, duration: f64) {
    let value = openlab_core::PlaylistCrossfade {
        on,
        duration,
        ..Default::default()
    };
    prop(s, gl(n), CueProperty::Crossfade { value });
}

fn kind_field(s: &mut Screen, n: u32, name: &str, value: serde_json::Value) {
    let value = serde_json::Map::from_iter([(name.to_owned(), value)]);
    prop(s, gl(n), CueProperty::KindFields { value });
}

fn reparent(s: &mut Screen, id: CueId, parent: Option<u32>, index: usize) {
    let to = openlab_core::Position {
        list: s.window().list,
        parent: parent.map(gl),
        index,
    };
    s.edit(Command::ReparentCue { id, to });
}

fn transport(s: &mut Screen, action: openlab_core::protocol::TransportAction) {
    let key = s.window().key;
    s.h.state_mut().client.transport(key, action);
    s.settle();
}

fn start(s: &mut Screen, n: u32) {
    let cue = gl(n);
    let audition = false;
    transport(
        s,
        openlab_core::protocol::TransportAction::Start { cue, audition },
    );
}

fn stop_all(s: &mut Screen) {
    transport(s, openlab_core::protocol::TransportAction::StopAll);
}

/// Moves device time on in short steps until it is so.
fn run_to(s: &mut Screen, what: &str, mut done: impl FnMut(&Screen) -> bool) {
    for _ in 0..300 {
        s.frame();
        if done(s) {
            return;
        }
        s.advance(0.1);
    }
    panic!("never came: {what}");
}

/// Clicks a time column's title: it counts the other way.
fn count_other_way(s: &mut Screen, title: &str) {
    let first = s.row(&title_of(s, gl(START_FIRST))).top();
    let heads = s.drawn_words().into_iter();
    let mut head = heads.filter(|(w, at, _)| w == title && at.y < first);
    let at = head.next().expect(title).1;
    s.click_at(at, NONE);
}

#[test]
fn group_modes_show_their_length_and_crossfade_and_loop_shorten_the_length() {
    let mut s = lengths_show();
    let blank = [(START_FIRST, ""), (ENTER, ""), (RANDOM, "")];
    reads(&mut s, Field::Duration, &blank, "no length");
    reads(
        &mut s,
        Field::Duration,
        &[
            (TIMELINE, "00:10.00"),
            (PLAYLIST, "00:15.00"),
            (EMPTY, "00:00.00"),
        ],
        "at rest",
    );
    // A's pre-wait counts; post-waits, continue modes and the group's own pre-wait do not.
    for first in [11, 21, 31, 41, 51] {
        prop(&mut s, gl(first), CueProperty::PreWait { value: 3.0 });
    }
    prop(&mut s, gl(31), CueProperty::PostWait { value: 4.0 });
    let value = ContinueMode::AutoContinue;
    prop(&mut s, gl(41), CueProperty::ContinueMode { value });
    for group in [TIMELINE, PLAYLIST] {
        prop(&mut s, gl(group), CueProperty::PreWait { value: 2.0 });
    }
    reads(&mut s, Field::Duration, &blank, "still none");
    reads(
        &mut s,
        Field::Duration,
        &[
            (TIMELINE, "00:13.00"),
            (PLAYLIST, "00:18.00"),
            (EMPTY, "00:00.00"),
        ],
        "a pre-wait",
    );
    reads(&mut s, Field::Duration, &[(THREE, "00:20.00")], "three");
    crossfade(&mut s, THREE, true, 3.0);
    reads(
        &mut s,
        Field::Duration,
        &[(THREE, "00:14.00")],
        "crossfading",
    );
    group_mode(&mut s, THREE, playlist_mode(true, false));
    reads(&mut s, Field::Duration, &[(THREE, "00:11.00")], "looping");
    group_mode(&mut s, THREE, playlist_mode(true, true));
    reads(&mut s, Field::Duration, &[(THREE, "00:11.00")], "shuffled");
    for id in [B, C] {
        s.edit(Command::RemoveCue { id: gl(id) });
    }
    group_mode(&mut s, THREE, playlist_mode(false, false));
    reads(&mut s, Field::Duration, &[(THREE, "00:10.00")], "one child");
}

#[test]
fn what_counts_in_a_groups_length_and_an_unknown_or_endless_child() {
    let mut s = lengths_show();
    for n in [32, 42] {
        prop(&mut s, gl(n), CueProperty::Armed { value: false });
    }
    reads(
        &mut s,
        Field::Duration,
        &[(TIMELINE, "00:10.00"), (PLAYLIST, "00:10.00")],
        "a playlist drops a disarmed child",
    );
    let list = s.window().list;
    let added = [(90, CueKind::Memo), (91, CueKind::Wait { duration: 4.0 })];
    for (index, (n, kind)) in added.into_iter().enumerate() {
        let mut cue = common::cue(n, kind);
        cue.pre_wait = if n == 90 { 2.0 } else { 0.0 };
        s.edit(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: Some(gl(PLAYLIST)),
                index: 2 + index,
            },
            cue,
            auto_number: false,
        });
    }
    reads(
        &mut s,
        Field::Duration,
        &[(PLAYLIST, "00:16.00")],
        "a memo's pre-wait and a wait",
    );
    // An inner group counts its own length, in the group above too.
    reparent(&mut s, gl(PLAYLIST), Some(TIMELINE), 0);
    reads(
        &mut s,
        Field::Duration,
        &[(TIMELINE, "00:16.00"), (PLAYLIST, "00:16.00")],
        "a group inside",
    );
    // A random group has no length: a playlist holding one reads zero, a timeline ignores it.
    reparent(&mut s, gl(RANDOM), Some(PLAYLIST), 0);
    reads(
        &mut s,
        Field::Duration,
        &[(PLAYLIST, "00:00.00"), (TIMELINE, "00:10.00"), (RANDOM, "")],
        "an unknown child",
    );
    reparent(&mut s, gl(START_FIRST), Some(THREE), 3);
    reads(
        &mut s,
        Field::Duration,
        &[(THREE, "00:00.00"), (START_FIRST, "")],
        "a start first group inside a playlist",
    );
    // A timeline counts one pass of an endless loop.
    kind_field(&mut s, 31, "last_slice_play_count", serde_json::json!(0));
    reads(
        &mut s,
        Field::Duration,
        &[(TIMELINE, "00:10.00")],
        "an endless loop",
    );
    // On the empty timeline: an audio trimmed and repeated, a Fade, then a Mic and a still
    // without duration, which a timeline ignores and a playlist cannot add up.
    let add = |s: &mut Screen, index, cue| {
        s.edit(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: Some(gl(EMPTY)),
                index,
            },
            cue,
            auto_number: false,
        });
    };
    reparent(&mut s, gl(B), Some(EMPTY), 0);
    open_group(&mut s, EMPTY, Key::ArrowRight);
    kind_field(&mut s, B, "start_time", serde_json::json!(2.0));
    kind_field(&mut s, B, "last_slice_play_count", serde_json::json!(2));
    reads(&mut s, Field::Duration, &[(EMPTY, "00:06.00")], "trimmed");
    let new = |s: &Screen, n: u32, kind: &str| {
        openlab_core::new_cue(gl(n), kind, s.store().workspace(), None).unwrap()
    };
    let mut fade = new(&s, 97, "fade");
    if let CueKind::Fade {
        duration,
        target,
        levels,
        ..
    } = &mut fade.kind
    {
        (*duration, *target, levels.master_db) = (7.0, Some(gl(B)), Some(-6.0));
    }
    add(&mut s, 1, fade);
    reads(&mut s, Field::Duration, &[(EMPTY, "00:07.00")], "a fade");
    s.edit(Command::AddInputPatch {
        index: 0,
        patch: openlab_core::InputPatch {
            id: openlab_core::InputPatchId(uuid::Uuid::from_u128(0x1055)),
            name: "Input".to_owned(),
            device: openlab_core::InputDevice::System,
        },
    });
    s.edit(Command::AddStage {
        index: 0,
        stage: openlab_core::Stage::new(
            openlab_core::StageId(uuid::Uuid::from_u128(0x1055)),
            "Stage",
            640,
            360,
        ),
    });
    std::fs::write(s.dir.path().join("GroupLengths/media/x.png"), b"x").unwrap();
    let mut still = new(&s, 99, "video");
    if let CueKind::Video { media, .. } = &mut still.kind {
        *media = Some(openlab_core::MediaRef::new("media/x.png"));
    }
    let mic = new(&s, 98, "mic");
    add(&mut s, 2, mic);
    add(&mut s, 3, still);
    reads(&mut s, Field::Duration, &[(EMPTY, "00:07.00")], "ignored");
    group_mode(&mut s, EMPTY, playlist_mode(false, false));
    reads(&mut s, Field::Duration, &[(EMPTY, "00:00.00")], "unknown");
    s.edit(Command::RemoveCue { id: gl(99) });
    s.edit(Command::RemoveCue { id: gl(98) });
    reads(
        &mut s,
        Field::Duration,
        &[(EMPTY, "00:13.00")],
        "known again",
    );
}

#[test]
fn the_length_follows_edits_undo_and_late_files() {
    let mut s = lengths_show();
    // The group above: the empty timeline, so it reads what the group inside it does.
    reparent(&mut s, gl(THREE), Some(EMPTY), 0);
    let both = |s: &mut Screen, length: &str, what: &str| {
        reads(
            s,
            Field::Duration,
            &[(THREE, length), (EMPTY, length)],
            what,
        );
    };
    // The group moved in is closed in its new place, or its parent is.
    for group in [EMPTY, THREE] {
        open_group(&mut s, group, Key::ArrowRight);
    }
    both(&mut s, "00:20.00", "as it was");
    let mut before = "00:20.00".to_owned();
    let mut step = |s: &mut Screen, what: &str, length: &str, edit: &dyn Fn(&mut Screen)| {
        edit(s);
        both(s, length, what);
        s.key(CTRL, Key::Z);
        both(s, &before, what);
        s.key(CTRL | SHIFT, Key::Z);
        both(s, length, what);
        length.clone_into(&mut before);
    };
    step(&mut s, "a pre-wait", "00:22.00", &|s| {
        prop(s, gl(B), CueProperty::PreWait { value: 2.0 });
    });
    step(&mut s, "a trim", "00:19.00", &|s| {
        kind_field(s, A, "start_time", serde_json::json!(3.0));
    });
    step(&mut s, "a rate", "00:15.50", &|s| {
        kind_field(s, A, "rate", serde_json::json!(2.0));
    });
    step(&mut s, "a crossfade", "00:09.50", &|s| {
        crossfade(s, THREE, true, 3.0);
    });
    step(&mut s, "the crossfade time", "00:11.50", &|s| {
        crossfade(s, THREE, true, 2.0);
    });
    step(&mut s, "the mode", "00:07.00", &|s| {
        group_mode(s, THREE, openlab_core::GroupMode::Timeline);
    });
    // Moved out of both, B is gone from each at once.
    reparent(&mut s, gl(B), None, 0);
    both(&mut s, "00:05.00", "a child moved out");

    // A file that goes missing takes its length with it, and gives it back when it is read.
    group_mode(&mut s, THREE, playlist_mode(false, false));
    crossfade(&mut s, THREE, false, 2.0);
    both(&mut s, "00:08.50", "a playlist again");
    let file = s.dir.path().join("GroupLengths/media/c.wav");
    let away = file.with_extension("away");
    std::fs::rename(&file, &away).unwrap();
    s.until("a missing file", |s| {
        s.frame();
        words(s, THREE, Field::Duration) == "00:03.50"
            && words(s, EMPTY, Field::Duration) == "00:03.50"
    });
    std::fs::rename(&away, &file).unwrap();
    s.until("and one read late", |s| {
        s.frame();
        words(s, THREE, Field::Duration) == "00:08.50"
            && words(s, EMPTY, Field::Duration) == "00:08.50"
    });
}

#[test]
fn a_running_group_counts_with_a_bar() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = lengths_show();
    crossfade(&mut s, THREE, true, 3.0);
    for (group, length, at) in [(TIMELINE, 10.0, "00:10.00"), (THREE, 14.0, "00:14.00")] {
        reads(&mut s, Field::Duration, &[(group, at)], "at rest");
        assert!(bar_in(&s, group, Field::Duration).is_none());
        start(&mut s, group);
        s.advance(3.0);
        run_to(&mut s, "counting up", |s| {
            near(s, group, Field::Duration, read(s, group, Field::Duration))
                && read(s, group, Field::Duration) >= 2.9
        });
        assert!(near(&s, group, Field::Duration, 3.0));
        assert!((part(&s, group, Field::Duration) - 3.0 / length).abs() < 0.03);
        assert!(green(&s, group, Field::Duration));

        transport(&mut s, T::Pause { cue: gl(group) });
        run_to(&mut s, "held", |s| yellow(s, group, Field::Duration));
        s.advance(0.2);
        let held = words(&s, group, Field::Duration);
        s.advance(1.0);
        assert_eq!(words(&s, group, Field::Duration), held);
        transport(&mut s, T::Resume { cue: gl(group) });
        run_to(&mut s, "green again", |s| green(s, group, Field::Duration));
        s.advance(1.0);
        assert!(read(&s, group, Field::Duration) > 3.9);

        stop_all(&mut s);
        run_to(&mut s, "at rest", |s| {
            words(s, group, Field::Duration) == at && bar_in(s, group, Field::Duration).is_none()
        });
    }
    // Next by hand: the length stays and the count goes on.
    start(&mut s, THREE);
    s.advance(2.0);
    transport(&mut s, T::PlaylistNext { cue: gl(THREE) });
    s.advance(1.0);
    assert!(near(&s, THREE, Field::Duration, 3.0));
    assert!((part(&s, THREE, Field::Duration) - 3.0 / 14.0).abs() < 0.03);
    // An edit while it runs changes the length, and so the bar, at once.
    prop(&mut s, gl(C), CueProperty::PreWait { value: 6.0 });
    run_to(&mut s, "the new bar", |s| {
        (part(s, THREE, Field::Duration) - read(s, THREE, Field::Duration) as f32 / 20.0).abs()
            < 0.01
    });
    stop_all(&mut s);
    run_to(&mut s, "at rest", |s| {
        words(s, THREE, Field::Duration) == "00:20.00"
            && bar_in(s, THREE, Field::Duration).is_none()
    });
    // Loaded to a time: the point, yellow.
    let cue = gl(TIMELINE);
    transport(&mut s, T::Load { cue, at: 5.0 });
    run_to(&mut s, "loaded", |s| {
        words(s, TIMELINE, Field::Duration) == "00:05.00"
    });
    assert!((part(&s, TIMELINE, Field::Duration) - 0.5).abs() < 0.01);
    assert!(yellow(&s, TIMELINE, Field::Duration));
    stop_all(&mut s);
    run_to(&mut s, "at rest", |s| {
        words(s, TIMELINE, Field::Duration) == "00:10.00"
    });
    start(&mut s, TIMELINE);
    s.advance(11.0);
    run_to(&mut s, "over", |s| {
        words(s, TIMELINE, Field::Duration) == "00:10.00"
            && bar_in(s, TIMELINE, Field::Duration).is_none()
    });
}

#[test]
fn past_its_length_or_without_one() {
    let mut s = lengths_show();
    group_mode(&mut s, PLAYLIST, playlist_mode(true, false));
    kind_field(&mut s, 32, "last_slice_play_count", serde_json::json!(0));
    reads(
        &mut s,
        Field::Duration,
        &[(PLAYLIST, "00:15.00"), (TIMELINE, "00:10.00")],
        "one pass",
    );
    reparent(&mut s, gl(RANDOM), Some(THREE), 3);
    reads(&mut s, Field::Duration, &[(THREE, "00:00.00")], "unknown");
    for group in [PLAYLIST, TIMELINE, THREE, START_FIRST, ENTER, RANDOM] {
        start(&mut s, group);
    }
    s.advance(4.0);
    run_to(&mut s, "counting", |s| {
        read(s, PLAYLIST, Field::Duration) >= 3.9
    });
    assert_eq!(words(&s, THREE, Field::Duration), "00:00.00");
    assert!(bar_in(&s, THREE, Field::Duration).is_none());
    for group in [START_FIRST, ENTER, RANDOM] {
        // A random group inside a playlist is closed in its new place.
        assert_eq!(words(&s, group, Field::Duration), "", "no length");
        assert!(bar_in(&s, group, Field::Duration).is_none());
    }
    assert!(near(
        &s,
        11,
        Field::Duration,
        read(&s, PLAYLIST, Field::Duration)
    ));
    s.advance(13.0);
    run_to(&mut s, "past the length", |s| {
        [PLAYLIST, TIMELINE]
            .iter()
            .all(|g| bar_in(s, *g, Field::Duration).is_none())
    });
    for group in [PLAYLIST, TIMELINE] {
        assert_eq!(s.store().state(gl(group)).state, WireCueState::Running);
    }
    s.advance(1.0);
    assert_eq!(
        [PLAYLIST, TIMELINE, THREE].map(|g| words(&s, g, Field::Duration)),
        ["00:15.00", "00:10.00", "00:00.00"]
    );
}

/// The times Active Cues draws, top row (the group's) first.
fn active_times(s: &mut Screen) -> Vec<String> {
    s.frame();
    let mut times: Vec<_> = (s.drawn_words().into_iter())
        .filter(|(text, at, _)| at.x > 1000.0 && text.contains("00:"))
        .collect();
    times.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    times.into_iter().map(|(text, ..)| text).collect()
}

#[test]
fn active_cues_shows_a_groups_time_as_qlab_does() {
    let mut s = lengths_show();
    group_mode(&mut s, PLAYLIST, playlist_mode(true, false));
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(&strings::active_count_tab(0));
    // Within its length a group counts it, gone and left.
    start(&mut s, PLAYLIST);
    s.advance(2.0);
    run_to(&mut s, "counting", |s| {
        read(s, PLAYLIST, Field::Duration) >= 1.9
    });
    let group = active_times(&mut s)[0].clone();
    assert!(
        group.starts_with("00:0") && group.contains("  -00:1"),
        "{group}"
    );
    // Past it, it stands at zero with all of it ahead.
    s.advance(15.0);
    run_to(&mut s, "past the length", |s| {
        bar_in(s, PLAYLIST, Field::Duration).is_none()
    });
    assert_eq!(active_times(&mut s)[0], "00:00.00  -00:15.00");
    stop_all(&mut s);
    run_to(&mut s, "stopped", |s| {
        s.store().state(gl(PLAYLIST)).state != WireCueState::Running
    });
    // So does a timeline only a disarmed child makes that long, from the start.
    prop(&mut s, gl(31), CueProperty::Armed { value: false });
    start(&mut s, TIMELINE);
    s.advance(1.0);
    run_to(&mut s, "a child counts", |s| {
        read(s, 32, Field::Duration) >= 0.9
    });
    assert_eq!(active_times(&mut s)[0], "00:00.00  -00:10.00");
    stop_all(&mut s);
    run_to(&mut s, "stopped", |s| {
        s.store().state(gl(TIMELINE)).state != WireCueState::Running
    });
    // A start-first group has no length: its row has no times, only its child's has.
    start(&mut s, START_FIRST);
    s.advance(1.0);
    run_to(&mut s, "its child counts", |s| {
        !s.store().progress.is_empty()
    });
    let times = active_times(&mut s);
    assert_eq!(times.len(), 1, "{times:?}");
    stop_all(&mut s);
    run_to(&mut s, "stopped", |s| s.store().progress.is_empty());
    // Its own pre-wait counts there all the same.
    prop(&mut s, gl(START_FIRST), CueProperty::PreWait { value: 9.0 });
    start(&mut s, START_FIRST);
    s.advance(1.0);
    run_to(&mut s, "its pre-wait counts", |s| {
        !s.store().waits.is_empty()
    });
    let times = active_times(&mut s);
    assert!(
        times.len() == 1 && times[0].contains("  -00:0"),
        "{times:?}"
    );
}

#[test]
fn a_group_counts_down() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = lengths_show();
    group_mode(&mut s, PLAYLIST, playlist_mode(true, false));
    count_other_way(&mut s, strings::DURATION);
    reads(
        &mut s,
        Field::Duration,
        &[
            (TIMELINE, "00:10.00"),
            (PLAYLIST, "00:15.00"),
            (EMPTY, "00:00.00"),
            (RANDOM, ""),
        ],
        "the full length at rest",
    );
    start(&mut s, PLAYLIST);
    start(&mut s, RANDOM);
    s.advance(3.0);
    run_to(&mut s, "the time left", |s| {
        read(s, PLAYLIST, Field::Duration) <= 12.1
    });
    assert!(near(&s, PLAYLIST, Field::Duration, 12.0));
    assert!((part(&s, PLAYLIST, Field::Duration) - 0.2).abs() < 0.03);
    assert_eq!(words(&s, RANDOM, Field::Duration), "");
    transport(&mut s, T::Pause { cue: gl(PLAYLIST) });
    run_to(&mut s, "held", |s| yellow(s, PLAYLIST, Field::Duration));
    assert!(near(&s, PLAYLIST, Field::Duration, 12.0));
    transport(&mut s, T::Resume { cue: gl(PLAYLIST) });
    s.advance(13.0);
    run_to(&mut s, "past the length", |s| {
        bar_in(s, PLAYLIST, Field::Duration).is_none()
    });
    assert_eq!(words(&s, PLAYLIST, Field::Duration), "00:15.00");
    count_other_way(&mut s, strings::DURATION);
    stop_all(&mut s);
    start(&mut s, PLAYLIST);
    s.advance(3.0);
    run_to(&mut s, "up again", |s| {
        read(s, PLAYLIST, Field::Duration) >= 2.9 && near(s, PLAYLIST, Field::Duration, 3.0)
    });
}

#[test]
fn playlist_children_show_the_time_to_the_next() {
    let mut s = lengths_show();
    let post = Field::PostWait;
    reads(
        &mut s,
        post,
        &[(A, "00:10.00"), (B, "00:05.00"), (C, "00:00.00")],
        "to the next",
    );
    prop(&mut s, gl(A), CueProperty::PostWait { value: 8.0 });
    crossfade(&mut s, THREE, true, 3.0);
    reads(
        &mut s,
        post,
        &[(A, "00:07.00"), (B, "00:02.00"), (C, "00:00.00")],
        "crossfading",
    );
    group_mode(&mut s, THREE, playlist_mode(true, false));
    reads(&mut s, post, &[(C, "00:02.00")], "looping");

    // Neither the cell nor the inspector's box can be typed in.
    let title = title_of(&s, gl(A));
    // Apart from the clicks before, so that it counts as a double one.
    s.h.run_steps(60);
    s.double_click_at(s.cell(&title, post));
    s.settle();
    assert!(s.window().editing.is_none(), "the cell does not open");
    s.key(NONE, Key::W);
    assert!(s.window().editing.is_none());
    let name = strings::field(Field::PostWait);
    assert!(!enabled(&s, Role::TextInput, name));
    assert_eq!(field_text(&s, name), "00:07.000");
    // Read out as drawn.
    let said = said_of(&s, &title);
    let join = strings::spoken::post_wait(7.0);
    assert!(said.contains(&join), "{said}");

    // Several together: the box types into the ones that can, the child's own stays.
    let other = title_of(&s, gl(31));
    s.click_at(s.row(&other).center(), CTRL);
    s.settle();
    assert_eq!(s.selected().len(), 2);
    assert!(enabled(&s, Role::TextInput, name));
    type_in(&mut s, name, "6");
    assert_eq!(s.store().cue(gl(31)).unwrap().post_wait, 6.0);
    assert_eq!(s.store().cue(gl(A)).unwrap().post_wait, 8.0);

    // Out of the playlist its own value is back, and can be typed.
    reparent(&mut s, gl(A), None, 0);
    reads(&mut s, post, &[(A, "00:08.00")], "moved out");
    s.h.run_steps(60);
    s.double_click_at(s.cell(&title, post));
    assert!(s.window().editing.is_some(), "the cell opens");
    s.type_text("9");
    // Moved back while it is being typed in, the cell is only shown again.
    reparent(&mut s, gl(A), Some(THREE), 0);
    open_group(&mut s, THREE, Key::ArrowRight);
    reads(&mut s, post, &[(A, "00:07.00")], "moved back");
    assert!(s.window().editing.is_none(), "the cell is only shown");
    assert_eq!(s.store().cue(gl(A)).unwrap().post_wait, 8.0);
}

#[test]
fn the_time_to_the_join_counts() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = lengths_show();
    let post = Field::PostWait;
    crossfade(&mut s, THREE, true, 3.0);
    reads(&mut s, post, &[(A, "00:07.00"), (B, "00:02.00")], "at rest");
    start(&mut s, THREE);
    s.advance(3.0);
    run_to(&mut s, "counting", |s| read(s, A, post) >= 2.9);
    assert!(near(&s, A, post, 3.0));
    assert!((part(&s, A, post) - 3.0 / 7.0).abs() < 0.04);
    assert!(green(&s, A, post));
    assert!(bar_in(&s, B, post).is_none());
    transport(&mut s, T::Pause { cue: gl(THREE) });
    run_to(&mut s, "held", |s| yellow(s, A, post));
    s.advance(1.0);
    assert!(near(&s, A, post, 3.0));
    count_other_way(&mut s, strings::POST_WAIT);
    assert!(near(&s, A, post, 4.0), "the time left");
    assert_eq!(words(&s, B, post), "00:02.00");
    count_other_way(&mut s, strings::POST_WAIT);
    transport(&mut s, T::Resume { cue: gl(THREE) });
    s.advance(5.0);
    run_to(&mut s, "after the join", |s| {
        words(s, A, post) == "00:07.00" && bar_in(s, A, post).is_none()
    });
    assert!(
        s.store().state(gl(A)).state != WireCueState::Idle,
        "fading out"
    );
    run_to(&mut s, "B counts its own", |s| bar_in(s, B, post).is_some());

    // Next by hand: the old child's cell rests, the new one's counts.
    stop_all(&mut s);
    run_to(&mut s, "stopped", |s| s.store().progress.is_empty());
    start(&mut s, THREE);
    s.advance(2.0);
    transport(&mut s, T::PlaylistNext { cue: gl(THREE) });
    s.advance(1.0);
    run_to(&mut s, "B counts, A does not", |s| {
        bar_in(s, B, post).is_some() && bar_in(s, A, post).is_none()
    });
    assert_eq!(words(&s, A, post), "00:07.00");

    // Loaded past the join: the value, no bar.
    stop_all(&mut s);
    run_to(&mut s, "stopped", |s| s.store().progress.is_empty());
    let cue = gl(A);
    transport(&mut s, T::Load { cue, at: 8.0 });
    run_to(&mut s, "loaded", |s| {
        words(s, A, Field::Duration) == "00:08.00"
    });
    assert_eq!(words(&s, A, post), "00:07.00");
    assert!(bar_in(&s, A, post).is_none());
    // Short of it, the cell stands at the point, yellow.
    transport(&mut s, T::Load { cue, at: 3.0 });
    run_to(&mut s, "loaded there", |s| words(s, A, post) == "00:03.00");
    assert!((part(&s, A, post) - 3.0 / 7.0).abs() < 0.01);
    assert!(yellow(&s, A, post));
}

/// The words drawn in a row, wherever its columns are.
fn row_words(s: &Screen, n: u32) -> Vec<String> {
    let row = s.row(&title_of(s, gl(n)));
    let words = s.drawn_words().into_iter();
    words
        .filter(|(_, at, _)| row.contains(*at))
        .map(|w| w.0)
        .collect()
}

/// Whether the field of this name shows that its cues differ.
fn says_mixed(s: &Screen, name: &str) -> bool {
    let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
    let mut words = s.drawn_words().into_iter();
    words.any(|(w, p, _)| w == strings::MIXED && at.contains(p))
}

#[test]
fn group_lengths_in_show_mode_a_narrow_window_and_the_inspector() {
    use openlab_app::ui::actions::Action;
    use openlab_app::ui::controls;
    use openlab_app::ui::window::MIN_SIZE;
    let mut s = lengths_show();
    for group in [START_FIRST, ENTER, TIMELINE, PLAYLIST, RANDOM, THREE] {
        open_group(&mut s, group, Key::ArrowLeft);
    }
    resize(&mut s, MIN_SIZE);
    s.click(strings::action(Action::ToggleInspector));
    prop(&mut s, gl(HOLD), CueProperty::Duration { value: 3700.0 });
    run_to(&mut s, "over an hour", |s| {
        row_words(s, INTERVAL).contains(&"1:01:40.00".to_owned())
    });
    assert!(
        row_words(&s, HOLD).contains(&"1:01:40.00".to_owned()),
        "not cut"
    );

    start(&mut s, THREE);
    s.advance(5.0);
    let drawn = |s: &mut Screen, when: &str| {
        run_to_still(s);
        let words = row_words(s, THREE);
        let five = |w: &String| openlab_app::times::parse(w).is_some_and(|t| (t - 5.0).abs() < 0.2);
        assert!(words.iter().any(five), "{when}: {words:?}");
        let bars = row_bars(s, &title_of(s, gl(THREE)));
        assert!((bars[0].1 - 0.25).abs() < 0.03, "{when}: {bars:?}");
        let words = row_words(s, PLAYLIST);
        assert!(words.contains(&"00:15.00".to_owned()), "{when}: {words:?}");
    };
    drawn(&mut s, "the least window");
    open_group(&mut s, THREE, Key::ArrowRight);
    drawn(&mut s, "expanded");
    open_group(&mut s, THREE, Key::ArrowLeft);
    drawn(&mut s, "collapsed");
    let at = s.row(&title_of(&s, gl(THREE))).center();
    for delta in [-2000.0, 2000.0] {
        s.point(at);
        s.h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, delta),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        s.h.run_steps(30);
    }
    drawn(&mut s, "scrolled away and back");
    s.key(CTRL | SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    s.settle();
    drawn(&mut s, "Show Mode");
    s.key(CTRL | SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.h.state().client.docs()[0].show_mode());

    // The Basics tab: greyed, in milliseconds, the length at rest and while running.
    resize(&mut s, egui::vec2(1280.0, 1600.0));
    s.click(strings::action(Action::ToggleInspector));
    s.settle();
    let name = strings::field(Field::Duration);
    let select = |s: &mut Screen, cues: &[u32]| {
        let title = title_of(s, gl(cues[0]));
        click_main_row(s, &title);
        for n in &cues[1..] {
            let title = title_of(s, gl(*n));
            s.click_at(s.row(&title).center(), CTRL);
            s.settle();
        }
        tab(s, "Basics");
        assert!(!enabled(s, Role::TextInput, name));
    };
    select(&mut s, &[THREE]);
    assert_eq!(
        field_text(&s, name),
        "00:20.000",
        "the length, not the count"
    );
    prop(&mut s, gl(C), CueProperty::PreWait { value: 1.5 });
    s.until("the new length", |s| {
        s.frame();
        field_text(s, name) == "00:21.500"
    });
    select(&mut s, &[START_FIRST]);
    assert_eq!(field_text(&s, name), "");
    assert!(!says_mixed(&s, name));
    select(&mut s, &[TIMELINE, PLAYLIST]);
    assert_eq!(field_text(&s, name), "");
    assert!(says_mixed(&s, name));
    select(&mut s, &[START_FIRST, RANDOM]);
    assert_eq!(field_text(&s, name), "");
    assert!(!says_mixed(&s, name));

    // Boxes that are off say that their cues differ: a playlist's children, and a group with an
    // Audio cue; a value they share is shown.
    let post = strings::field(Field::PostWait);
    open_group(&mut s, THREE, Key::ArrowRight);
    select(&mut s, &[A, B]);
    assert!(says_mixed(&s, name), "two children's durations");
    assert!(says_mixed(&s, post), "two children's post-waits");
    select(&mut s, &[B, C]);
    assert_eq!(field_text(&s, name), "00:05.000");
    select(&mut s, &[PLAYLIST, A]);
    assert!(says_mixed(&s, name), "a group and an Audio cue");

    // Every box of the column holds 99:59:59.999 whole; a day is the longest time a cue takes.
    const MOST: f64 = 86_400.0;
    let most = "99:59:59.999";
    prop(&mut s, gl(A), CueProperty::PreWait { value: MOST });
    prop(&mut s, gl(HOLD), CueProperty::Duration { value: MOST });
    let whole = |s: &mut Screen, names: &[Field], when: &str| {
        let width = s.h.ctx.fonts_mut(|f| {
            let font = controls::font(controls::Size::Regular);
            let colour = egui::Color32::WHITE;
            f.layout_no_wrap(most.to_owned(), font, colour).size().x
        });
        for field in names {
            let name = strings::field(*field);
            let boxed = s.h.get_by_role_and_label(Role::TextInput, name).rect();
            // The text stands six points inside its bezel on each side.
            assert!(boxed.width() - 12.0 >= width, "{when} {name}: {boxed:?}");
        }
    };
    let title = title_of(&s, gl(A));
    click_main_row(&mut s, &title);
    s.settle();
    assert_eq!(
        field_text(&s, strings::field(Field::PreWait)),
        "24:00:00.000"
    );
    let column = [
        Field::Number,
        Field::Duration,
        Field::PreWait,
        Field::PostWait,
    ];
    whole(&mut s, &column, "docked");
    let widths = column.map(|f| {
        let name = strings::field(f);
        s.h.get_by_role_and_label(Role::TextInput, name)
            .rect()
            .width()
    });
    assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
    resize(&mut s, MIN_SIZE);
    whole(&mut s, &column, "the least window");
    resize(&mut s, egui::vec2(1280.0, 1600.0));
    select(&mut s, &[START_FIRST, RANDOM]);
    s.click(strings::POP_OUT);
    s.settle();
    s.frame();
    assert_eq!(field_text(&s, name), "");
}

/// Two frames more, for a list whose size has changed.
fn run_to_still(s: &mut Screen) {
    s.frame();
    s.frame();
}

// Scrubbing a running cue by its Active Cues row.

fn near_time(s: &Screen, cue: CueId, at: f64) {
    let read = elapsed(s, cue);
    assert!((read - at).abs() < 0.4, "{read} s, not {at} s");
}

fn line_near(s: &mut Screen, title: &str, at: f32) {
    let line = s.scrub_line(title);
    assert!(
        line.is_some_and(|l| (l - at).abs() < 0.015),
        "the line of {title} is at {line:?}, not {at}"
    );
}

/// The sidebar shown on its Active Cues tab, which says `count`.
fn show_active(s: &mut Screen, count: usize) {
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(&strings::active_count_tab(count));
}

/// Dropped sounds of these lengths, started with GO one after another; their ids and titles.
fn playing_sounds(s: &mut Screen, seconds: &[f64]) -> Vec<(CueId, String)> {
    let mut files = Vec::new();
    for (i, length) in seconds.iter().enumerate() {
        files.extend(sounds(s, &[["a", "b", "c", "d", "e"][i]], *length));
    }
    s.drop_files(&files);
    s.until("the lengths", |s| {
        s.store().durations.len() == seconds.len()
    });
    let ids = list_cues(s);
    ids.into_iter().map(|id| (id, title_of(s, id))).collect()
}

fn start_cue(s: &mut Screen, cue: CueId) {
    let audition = false;
    transport(
        s,
        openlab_core::protocol::TransportAction::Start { cue, audition },
    );
}

/// Takes hold at `from`, drags to `to`, lets go, and lets the engine report.
fn scrub_row(s: &mut Screen, title: &str, from: f32, to: f32) {
    let cell = s.scrub_cell(title);
    s.button(Screen::along(cell, from), true);
    s.point(Screen::along(cell, to));
    s.button(Screen::along(cell, to), false);
    s.settle();
    s.advance(0.1);
}

/// One 60 s sound, `seconds` into it, with the Active Cues tab up.
fn a_long_sound(seconds: f64) -> (Screen, CueId, String) {
    let mut s = Screen::workspace();
    let (id, title) = playing_sounds(&mut s, &[60.0]).remove(0);
    start_cue(&mut s, id);
    s.advance(seconds);
    show_active(&mut s, 1);
    (s, id, title)
}

#[test]
fn scrubbing_flow_1_a_line_stands_at_the_progress_while_the_pointer_is_over_the_row() {
    let (mut s, id, title) = a_long_sound(15.0);
    assert_eq!(s.scrub_line(&title), None, "no line at rest");
    let cell = s.scrub_cell(&title);
    s.point(Screen::along(cell, 0.8));
    line_near(&mut s, &title, 0.25);
    s.advance(15.0);
    line_near(&mut s, &title, 0.5);
    s.point(egui::pos2(100.0, 400.0));
    assert_eq!(s.scrub_line(&title), None, "gone with the pointer");
    assert!(s.scrub_lines().is_empty());
    near_time(&s, id, 30.0);
}

#[test]
fn scrubbing_flow_2_a_press_drag_and_release_moves_the_cue_once_on_letting_go() {
    let (mut s, id, title) = a_long_sound(10.0);
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.5), true);
    line_near(&mut s, &title, 0.5);
    assert_eq!(s.active_words(&title), "00:30.00  -00:30.00");
    s.point(Screen::along(cell, 0.75));
    line_near(&mut s, &title, 0.75);
    assert_eq!(s.active_words(&title), "00:45.00  -00:15.00");
    s.advance(5.0);
    near_time(&s, id, 15.0);
    assert_eq!(s.active_words(&title), "00:45.00  -00:15.00");
    line_near(&mut s, &title, 0.75);
    s.button(Screen::along(cell, 0.75), false);
    s.settle();
    s.advance(0.1);
    near_time(&s, id, 45.1);
    assert_eq!(s.store().state(id).state, WireCueState::Running);
    // A click with no drag, on the words: the press is the row's.
    let words = egui::pos2(cell.left() + 0.25 * cell.width(), cell.center().y + 8.0);
    s.click_at(words, NONE);
    s.settle();
    s.advance(0.1);
    near_time(&s, id, 15.1);
    // One that goes down and comes up in one drawing counts too.
    let at = Screen::along(cell, 0.5);
    s.point(at);
    for pressed in [true, false] {
        s.h.event(Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        });
    }
    s.frame();
    s.settle();
    s.advance(0.1);
    near_time(&s, id, 30.1);
}

#[test]
fn scrubbing_flow_2_a_release_off_the_row_leaves_no_line() {
    let (mut s, _, title) = a_long_sound(10.0);
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.5), true);
    s.point(Screen::along(cell, -0.5));
    s.button(Screen::along(cell, -0.5), false);
    s.settle();
    assert_eq!(s.scrub_line(&title), None, "let go off the row");
    assert!(s.scrub_lines().is_empty());
}

/// The sidebar dragged from its default width to its narrowest.
fn narrow_sidebar(s: &mut Screen, title: &str) {
    let edge = s.scrub_cell(title).left() - 17.0;
    s.button(egui::pos2(edge, 400.0), true);
    s.point(egui::pos2(edge + 60.0, 400.0));
    s.button(egui::pos2(edge + 60.0, 400.0), false);
    s.settle();
    assert!(s.scrub_cell(title).width() < 220.0);
}

/// At the narrowest sidebar a held row drops its state word and keeps both times. A post-wait's
/// word is the one that fits beside both in no system font.
#[test]
fn a_held_row_too_narrow_for_its_word_keeps_both_times() {
    let mut s = Screen::workspace();
    let cues = playing_sounds(&mut s, &[10.0, 60.0]);
    let (id, title) = cues[0].clone();
    prop(&mut s, id, CueProperty::PostWait { value: 60.0 });
    let value = ContinueMode::AutoContinue;
    prop(&mut s, id, CueProperty::ContinueMode { value });
    start_cue(&mut s, id);
    s.advance(20.0);
    show_active(&mut s, 1);
    assert_eq!(s.store().state(id).state, WireCueState::PostWaiting);
    narrow_sidebar(&mut s, &title);
    let rest = s.active_words(&title);
    assert!(
        rest.starts_with("Post-waiting  -00:"),
        "the word stays: {rest}"
    );
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.75), true);
    assert_eq!(s.active_words(&title), "00:45.00  -00:15.00");
    s.button(Screen::along(cell, 0.75), false);
    s.settle();
    s.advance(0.1);
    let after = s.active_words(&title);
    assert!(
        after.starts_with("Post-waiting  -00:1"),
        "the word is back: {after}"
    );
}

#[test]
fn scrubbing_flow_3_a_paused_cue_stays_paused_at_the_new_point_and_resumes_there() {
    use openlab_core::protocol::TransportAction as T;
    let (mut s, id, title) = a_long_sound(10.0);
    transport(&mut s, T::Pause { cue: id });
    s.advance(0.1);
    scrub_row(&mut s, &title, 0.2, 0.75);
    s.advance(3.0);
    near_time(&s, id, 45.0);
    assert_eq!(s.store().state(id).state, WireCueState::Paused);
    let words = s.active_words(&title);
    assert!(words.starts_with("Paused"), "{words}");
    transport(&mut s, T::Resume { cue: id });
    s.advance(2.0);
    near_time(&s, id, 47.0);
}

/// A paused Video cue moved by its row shows the frame of the point it was moved to, and stays
/// paused (the test movie's frames carry their numbers, 25 a second).
#[test]
fn scrubbing_flow_3_a_paused_video_cue_shows_the_frame_of_the_new_point() {
    use openlab_core::protocol::TransportAction as T;
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let movie = s.dir.path().join("clip.mov");
    if let Err(why) = common::make_movie(&host, &movie, "h264", 100, 25) {
        return common::skip(&format!("no test movie here: {why}"));
    }
    if !common::stage_required() && common::decodes_reliably(&host, &movie) != Ok(true) {
        return common::skip("the movie decodes in a virtual machine's hardware");
    }
    s.drop_files(&[movie]);
    s.until("the movie's length", |s| s.store().durations.len() == 1);
    let id = s.window().rows.all()[0].cue;
    let title = title_of(&s, id);
    start_cue(&mut s, id);
    s.advance(0.5);
    transport(&mut s, T::Pause { cue: id });
    s.advance(0.1);
    show_active(&mut s, 1);
    // 4 s long: 3 s in is frame 75.
    scrub_row(&mut s, &title, 0.2, 0.75);
    s.advance(1.0);
    near_time(&s, id, 3.0);
    assert_eq!(s.store().state(id).state, WireCueState::Paused);
    let frame = display_frame(&mut s).expect("the movie is on V1");
    assert!((74..=76).contains(&frame), "{frame}");
}

#[test]
fn scrubbing_flow_4_ends_follows_and_continues_come_by_themselves() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = Screen::workspace();
    let cues = playing_sounds(&mut s, &[60.0, 60.0, 60.0, 60.0]);
    let [
        (lead, title),
        (follower, _),
        (continuer, third),
        (continued, _),
    ] = &cues[..]
    else {
        panic!("four cues");
    };
    let (lead, follower, continuer, continued) = (*lead, *follower, *continuer, *continued);
    for (id, value) in [
        (lead, ContinueMode::AutoFollow),
        (continuer, ContinueMode::AutoContinue),
    ] {
        prop(&mut s, id, CueProperty::ContinueMode { value });
    }
    start_cue(&mut s, lead);
    s.advance(2.0);
    show_active(&mut s, 1);
    let cell = s.scrub_cell(title);
    s.button(Screen::along(cell, 0.5), true);
    s.point(Screen::along(cell, 1.5));
    line_near(&mut s, title, 0.987);
    assert_eq!(s.active_words(title), "01:00.00  -00:00.00");
    s.advance(2.0);
    assert!(playing(&s, lead), "nothing ends while held");
    assert!(!playing(&s, follower));
    s.button(Screen::along(cell, 1.5), false);
    s.settle();
    s.advance(0.3);
    s.until("the follow", |s| playing(s, follower) && !playing(s, lead));
    // Paused: the end and the follow come on resume.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, lead);
    s.advance(2.0);
    transport(&mut s, T::Pause { cue: lead });
    s.advance(0.1);
    scrub_row(&mut s, title, 0.5, 2.0);
    s.advance(2.0);
    assert_eq!(s.store().state(lead).state, WireCueState::Paused);
    assert!(!playing(&s, follower));
    transport(&mut s, T::Resume { cue: lead });
    s.advance(0.3);
    s.until("the follow on resume", |s| playing(s, follower));
    // Before the start is the start.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, lead);
    s.advance(5.0);
    scrub_row(&mut s, title, 0.5, -0.5);
    assert!(elapsed(&s, lead) < 0.5, "{}", elapsed(&s, lead));
    // An auto-continue that fired is left as it is.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, continuer);
    s.advance(5.0);
    scrub_row(&mut s, third, 0.5, 0.0);
    assert!(elapsed(&s, continuer) < 0.5);
    assert!(playing(&s, continued));
    assert!(elapsed(&s, continued) > 4.0, "it plays on");
}

#[test]
fn scrubbing_flow_5_a_loops_row_is_the_pass_slices_the_whole_and_a_rate_its_half() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = Screen::workspace();
    let cues = playing_sounds(&mut s, &[10.0, 10.0, 60.0]);
    let kinds = [
        serde_json::json!({"last_slice_play_count": 0}),
        serde_json::json!({"slices": [{"time": 5.0, "play_count": 3}]}),
        serde_json::json!({"rate": 2.0}),
    ];
    for ((id, _), fields) in cues.iter().zip(kinds) {
        let value = fields.as_object().unwrap().clone();
        prop(&mut s, *id, CueProperty::KindFields { value });
    }
    let [(looped, first), (sliced, second), (fast, third)] = &cues[..] else {
        panic!("three cues");
    };
    start_cue(&mut s, *looped);
    s.advance(23.0);
    show_active(&mut s, 1);
    let cell = s.scrub_cell(first);
    s.button(Screen::along(cell, 0.8), true);
    assert_eq!(
        s.active_words(first),
        "00:28.00  -00:02.00",
        "the third pass"
    );
    s.button(Screen::along(cell, 0.8), false);
    s.settle();
    s.advance(0.5);
    let into = elapsed(&s, *looped) % 10.0;
    assert!((into - 8.5).abs() < 0.4, "moved inside the pass: {into}");
    s.advance(4.0);
    assert!(elapsed(&s, *looped) > 30.0, "the loop goes on");
    assert!(playing(&s, *looped));
    // Slices played three times: 5 + 3 x 5 = 20 s.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, *sliced);
    s.advance(2.0);
    scrub_row(&mut s, second, 0.2, 0.5);
    near_time(&s, *sliced, 10.1);
    // At twice the rate the 60 s file takes 30 s.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, *fast);
    s.advance(2.0);
    scrub_row(&mut s, third, 0.2, 0.5);
    near_time(&s, *fast, 15.1);
}

#[test]
fn scrubbing_flow_6_waits_fades_and_post_waits_move_too() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = Screen::workspace();
    let cues = playing_sounds(&mut s, &[60.0, 10.0, 60.0]);
    let [(bed, _), (tail, tail_title), (next, _)] = &cues[..] else {
        panic!("three cues");
    };
    let (bed, tail, next) = (*bed, *tail, *next);
    prop(&mut s, tail, CueProperty::PostWait { value: 30.0 });
    let value = ContinueMode::AutoContinue;
    prop(&mut s, tail, CueProperty::ContinueMode { value });
    s.add_waits(&[20.0, 20.0]);
    let waits = list_cues(&s);
    let (hold, after) = (waits[3], waits[4]);
    let value = ContinueMode::AutoFollow;
    prop(&mut s, hold, CueProperty::ContinueMode { value });
    let hold_title = title_of(&s, hold);
    // A Wait: its follow comes at the moved end.
    start_cue(&mut s, hold);
    s.advance(2.0);
    show_active(&mut s, 1);
    scrub_row(&mut s, &hold_title, 0.2, 0.9);
    near_time(&s, hold, 18.1);
    s.advance(2.5);
    assert!(playing(&s, after), "the follow came");
    // A Fade arrives on time.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, bed);
    s.menu(strings::menu::CUES, "Fade");
    let fade = s.window().selection.one().unwrap();
    let value = serde_json::json!({
        "target": bed,
        "duration": 20.0,
        "levels": {"master_db": -40.0, "output_db": [], "crosspoints": []},
    });
    let value = value.as_object().unwrap().clone();
    prop(&mut s, fade, CueProperty::KindFields { value });
    let fade_title = title_of(&s, fade);
    start_cue(&mut s, fade);
    s.advance(2.0);
    assert!(
        playing(&s, fade),
        "{:?} {:?}",
        s.store().state(fade),
        s.store().runtime_warnings
    );
    scrub_row(&mut s, &fade_title, 0.3, 0.75);
    near_time(&s, fade, 15.1);
    s.advance(5.2);
    assert_eq!(s.store().state(fade).state, WireCueState::Idle, "on time");
    // A post-wait: the row says so and moves in that.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start_cue(&mut s, tail);
    s.advance(12.0);
    assert_eq!(s.store().state(tail).state, WireCueState::PostWaiting);
    let cell = s.scrub_cell(tail_title);
    let words = s.active_words(tail_title);
    assert!(words.starts_with("Post-waiting  "), "{words}");
    assert!(words.ends_with("-00:18.02"), "{words}");
    // Where both times do not fit beside the word, the time left stands alone, whole.
    let edge = cell.left() - 17.0;
    s.button(egui::pos2(edge, 400.0), true);
    s.point(egui::pos2(edge + 60.0, 400.0));
    s.button(egui::pos2(edge + 60.0, 400.0), false);
    s.settle();
    assert_eq!(s.active_words(tail_title), "Post-waiting  -00:18.02");
    let cell = s.scrub_cell(tail_title);
    assert!(cell.width() < 220.0, "{cell:?}");
    s.point(Screen::along(cell, 0.5));
    line_near(&mut s, tail_title, 0.4);
    scrub_row(&mut s, tail_title, 0.5, 0.9);
    let words = s.active_words(tail_title);
    assert!(words.starts_with("Post-waiting  -00:0"), "{words}");
    s.advance(3.5);
    assert!(playing(&s, next), "the continue came at the moved end");
}

#[test]
fn scrubbing_flow_6_a_network_cue_that_sends_over_a_time_moves() {
    use openlab_core::protocol::TransportAction as T;
    let (mut s, socket) = network_cue();
    make_fade(&mut s, "/x #v#", "1D fade", "20");
    let id = s.window().selection.one().unwrap();
    let title = title_of(&s, id);
    transport(
        &mut s,
        T::Start {
            cue: id,
            audition: false,
        },
    );
    s.advance(2.0);
    show_active(&mut s, 1);
    received(&socket);
    scrub_row(&mut s, &title, 0.2, 0.75);
    near_time(&s, id, 15.1);
    s.advance(0.5);
    let sent = received(&socket);
    let last = sent.last().expect("it goes on sending");
    let value: f64 = last.rsplit(':').next().unwrap().parse().unwrap();
    assert!((value - 0.78).abs() < 0.03, "{last}");
    s.advance(5.0);
    assert_eq!(s.store().state(id).state, WireCueState::Idle, "on time");
}

/// A workspace with a display and a PNG still dropped on it; the still's id and title. `None`, the
/// test skipped, without the stage host.
fn with_still() -> Option<(Screen, CueId, String)> {
    let Some(host) = common::stage_host() else {
        common::skip("openlab-stage is not built beside the test engine");
        return None;
    };
    let mut s = Screen::workspace_with_display();
    let still = s.dir.path().join("card.png");
    if let Err(why) = common::make_still(&host, &still) {
        common::skip(&format!("no test still here: {why}"));
        return None;
    }
    s.drop_files(&[still]);
    s.until("the still", |s| !s.window().rows.all().is_empty());
    s.settle();
    let id = s.window().rows.all()[0].cue;
    let title = title_of(&s, id);
    Some((s, id, title))
}

#[test]
fn scrubbing_flow_6_a_still_with_a_length_moves() {
    let Some((mut s, id, title)) = with_still() else {
        return;
    };
    let length = ("duration".to_owned(), serde_json::json!(20.0));
    let value = serde_json::Map::from_iter([length]);
    prop(&mut s, id, CueProperty::KindFields { value });
    start_cue(&mut s, id);
    s.advance(2.0);
    show_active(&mut s, 1);
    scrub_row(&mut s, &title, 0.2, 0.75);
    near_time(&s, id, 15.1);
    s.advance(5.2);
    assert_eq!(s.store().state(id).state, WireCueState::Idle, "on time");
}

#[test]
fn scrubbing_flow_9_an_endless_still_has_no_line_and_a_press_sends_nothing() {
    let Some((mut s, id, title)) = with_still() else {
        return;
    };
    start_cue(&mut s, id);
    s.advance(2.0);
    show_active(&mut s, 1);
    takes_no_press(&mut s, id, &title);
}

#[test]
fn scrubbing_flow_9_a_microphone_has_no_line_and_a_press_sends_nothing() {
    let (mut s, id) = mic_on(2);
    let title = title_of(&s, id);
    start_cue(&mut s, id);
    s.advance(2.0);
    show_active(&mut s, 1);
    takes_no_press(&mut s, id, &title);
}

/// A press and release on the row of `id`, which has no length: no line, and the engine is sent
/// nothing.
fn takes_no_press(s: &mut Screen, id: CueId, title: &str) {
    assert_eq!(s.store().state(id).state, WireCueState::Running);
    let cell = s.scrub_cell(title);
    s.point(Screen::along(cell, 0.5));
    assert!(s.scrub_lines().is_empty());
    s.settle();
    s.button(Screen::along(cell, 0.75), true);
    assert!(s.scrub_lines().is_empty());
    s.button(Screen::along(cell, 0.75), false);
    assert_eq!(s.h.state().client.waiting(), 0, "nothing was sent");
    assert!(s.scrub_lines().is_empty());
}

#[test]
fn scrubbing_flow_7_a_timeline_and_a_playlist_row_move_their_children() {
    use openlab_core::protocol::TransportAction as T;
    let mut s = lengths_show();
    show_active(&mut s, 0);
    let child = |s: &Screen, n: u32| s.store().state(gl(n)).state;
    // The timeline is 10 s, its children 10 s and 5 s.
    start(&mut s, TIMELINE);
    s.advance(1.0);
    let title = title_of(&s, gl(TIMELINE));
    scrub_row(&mut s, &title, 0.2, 0.8);
    near_time(&s, gl(31), 8.1);
    assert_eq!(child(&s, 32), WireCueState::Idle, "done");
    scrub_row(&mut s, &title, 0.8, 0.3);
    near_time(&s, gl(31), 3.1);
    near_time(&s, gl(32), 3.1);
    // The playlist is 10 s then 5 s.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    start(&mut s, PLAYLIST);
    s.advance(1.0);
    let title = title_of(&s, gl(PLAYLIST));
    scrub_row(&mut s, &title, 0.2, 0.8);
    near_time(&s, gl(42), 2.1);
    assert_eq!(child(&s, 41), WireCueState::Idle, "done");
}

#[test]
fn scrubbing_flow_8_a_cue_that_ends_while_its_row_is_held_takes_no_other_with_it() {
    let mut s = Screen::workspace();
    s.add_waits(&[4.0, 60.0]);
    let [first, second] = [1, 2].map(cue_id);
    start_cue(&mut s, first);
    start_cue(&mut s, second);
    s.advance(3.0);
    show_active(&mut s, 2);
    let title = title_of(&s, first);
    let other = title_of(&s, second);
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.5), true);
    s.advance(2.0);
    s.until("the first has ended", |s| !playing(s, first));
    assert_eq!(s.scrub_cell(&other), cell, "the second moved up");
    assert!(s.scrub_lines().is_empty(), "the drag is over");
    s.point(Screen::along(cell, 0.9));
    assert!(s.scrub_lines().is_empty(), "no other row is taken hold of");
    let before = elapsed(&s, second);
    s.button(Screen::along(cell, 0.9), false);
    s.settle();
    s.advance(0.1);
    near_time(&s, second, before + 0.1);
}

#[test]
fn scrubbing_flow_9_rows_with_no_length_show_none_and_esc_ends_a_drag() {
    use openlab_core::protocol::TransportAction as T;
    let (mut s, id, title) = a_long_sound(5.0);
    // The pause button is the button's, whatever the row does.
    s.click(&format!("{}: {title}", strings::PAUSE));
    s.until("paused", |s| {
        s.store().state(id).state == WireCueState::Paused
    });
    s.click(&format!("{}: {title}", strings::RESUME));
    s.until("resumed", |s| playing(s, id));
    let pause = s.at(&format!("{}: {title}", strings::PAUSE)).center();
    s.button(pause, true);
    s.point(Screen::along(s.scrub_cell(&title), 0.9));
    let line = s.scrub_line(&title);
    assert!(
        line.is_none_or(|l| l < 0.2),
        "a button's press takes no hold: {line:?}"
    );
    s.button(Screen::along(s.scrub_cell(&title), 0.9), false);
    s.settle();
    s.advance(0.1);
    assert!(elapsed(&s, id) < 10.0);
    // Esc during a drag panics and ends it.
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.9), true);
    s.key(NONE, Key::Escape);
    assert_eq!(s.store().state(id).state, WireCueState::Stopping);
    assert!(s.scrub_lines().is_empty());
    s.button(Screen::along(cell, 0.9), false);
    s.settle();
    s.advance(0.1);
    assert!(elapsed(&s, id) < 20.0, "nothing moved");
    // A cue in its pre-wait: no line, and a press does nothing.
    transport(&mut s, T::HardStopAll);
    s.advance(0.3);
    prop(&mut s, id, CueProperty::PreWait { value: 20.0 });
    start_cue(&mut s, id);
    s.advance(2.0);
    assert_eq!(s.store().state(id).state, WireCueState::PreWaiting);
    let cell = s.scrub_cell(&title);
    scrub_row(&mut s, &title, 0.5, 0.9);
    s.point(cell.center());
    assert!(s.scrub_lines().is_empty());
    assert_eq!(s.store().state(id).state, WireCueState::PreWaiting);
    let waited = s.store().waits[&id].pre.as_ref().unwrap().elapsed;
    assert!((waited - 2.1).abs() < 0.4, "{waited}");
}

#[test]
fn scrubbing_flow_10_a_previewed_cue_has_a_row_that_says_so_and_moves() {
    let mut s = Screen::workspace();
    let (id, title) = playing_sounds(&mut s, &[60.0]).remove(0);
    select_row(&mut s, id);
    s.key(NONE, Key::V);
    s.until("the preview", |s| s.store().previewing.contains(&id));
    s.advance(6.0);
    show_active(&mut s, 1);
    let words = s.active_words(&title);
    assert!(words.starts_with("Previewing  00:0"), "{words}");
    assert!(words.contains("-00:5"), "{words}");
    let pause = format!("{}: {title}", strings::PAUSE);
    let greyed = s.h.get_by_label(&pause);
    assert!(
        greyed.accesskit_node().is_disabled(),
        "a preview has no pause"
    );
    scrub_row(&mut s, &title, 0.2, 0.7);
    near_time(&s, id, 42.1);
    assert_eq!(
        s.store().state(id).state,
        WireCueState::Idle,
        "only the preview"
    );
    s.click(&format!("{}: {title}", strings::PANIC_CUE));
    s.until("the preview stopped", |s| s.store().previewing.is_empty());
    assert!(s.shows(&strings::active_count_tab(0)));
}

#[test]
fn scrubbing_flow_11_it_works_in_show_mode_and_is_no_edit() {
    let (mut s, id, title) = a_long_sound(5.0);
    s.click("Show Mode");
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    let before = s.store().document.clone();
    let revision = s.store().revision();
    scrub_row(&mut s, &title, 0.2, 0.5);
    near_time(&s, id, 30.1);
    assert_eq!(s.store().document, before);
    assert_eq!(s.store().revision(), revision);
}

/// A window that loses the keys, or a list that goes from view, while a row is held tells nothing.
#[test]
fn a_held_row_is_let_go_of_silently_by_a_window_out_of_front_or_a_tab_gone() {
    use openlab_app::ui::window::SidebarTab;
    let (mut s, id, title) = a_long_sound(5.0);
    let cell = s.scrub_cell(&title);
    s.button(Screen::along(cell, 0.5), true);
    s.h.input_mut().focused = false;
    s.frame();
    s.h.input_mut().focused = true;
    s.frame();
    s.button(Screen::along(cell, 0.8), false);
    s.settle();
    s.advance(0.1);
    near_time(&s, id, 5.1);
    let key = s.window().key;
    s.button(Screen::along(cell, 0.5), true);
    for tab in [SidebarTab::Lists, SidebarTab::Active] {
        s.h.state_mut().window_mut(key).unwrap().sidebar_tab = tab;
        s.frame();
        s.frame();
    }
    s.button(Screen::along(cell, 0.8), false);
    s.settle();
    s.advance(0.1);
    near_time(&s, id, 5.2);
}
