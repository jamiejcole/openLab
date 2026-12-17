// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The inspector's tabs over the real engine: what is typed or dragged in a field, what the cue
//! then holds, and what the field shows after it and after undo.

mod common;

use common::Screen;
use eframe::egui::{self, Key, Modifiers, Rect, Role};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_core::{Cue, CueKind, GroupMode};

const PLAIN: Modifiers = Modifiers::NONE;
const CONTROL: Modifiers = Modifiers::COMMAND;

/// Where the widget of a role with this name is drawn.
fn widget(s: &Screen, role: Role, name: &str) -> Rect {
    s.h.get_by_role_and_label(role, name).rect()
}

/// What a field shows.
fn field(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::TextInput, name);
    node.accesskit_node().value().unwrap_or_default()
}

/// What a pop-up shows.
fn popup(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::ComboBox, name);
    node.accesskit_node().value().unwrap_or_default()
}

/// Types over what a field holds.
fn fill(s: &mut Screen, name: &str, text: &str) {
    let at = widget(s, Role::TextInput, name).center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    if text.is_empty() {
        s.key(PLAIN, Key::Backspace);
    }
    s.type_text(text);
    s.key(PLAIN, Key::Enter);
}

fn choose(s: &mut Screen, name: &str, item: &str) {
    let at = widget(s, Role::ComboBox, name).center();
    s.click_at(at, PLAIN);
    let item = s.h.get_by_role_and_label(Role::Button, item).rect();
    s.click_at(item.center(), PLAIN);
    s.settle();
}

fn press(s: &mut Screen, role: Role, name: &str) {
    let at = widget(s, role, name).center();
    s.click_at(at, PLAIN);
    s.settle();
}

fn undo(s: &mut Screen) {
    s.key(CONTROL, Key::Z);
}

/// A new cue of the toolbox's type, selected, with its tab open.
fn with_cue(s: &mut Screen, add: &str, tab: &str) {
    press(s, Role::Button, add);
    press(s, Role::Button, tab);
}

/// The one cue selected.
fn cue(s: &Screen) -> &Cue {
    let id = s.window().selection.one().expect("one cue is selected");
    s.store().cue(id).unwrap()
}

/// Selects rows by their place in the list, the first alone and the others with Ctrl.
fn select(s: &mut Screen, rows: &[usize]) {
    for (i, row) in rows.iter().enumerate() {
        let title = s.row_names()[*row].clone();
        let at = s.row(&title).center();
        s.click_at(at, if i == 0 { PLAIN } else { CONTROL });
    }
    s.settle();
}

/// The cue in a row of the list.
fn row(s: &Screen, at: usize) -> &Cue {
    s.store().cue(s.window().rows.all()[at].cue).unwrap()
}

fn ticked(s: &Screen, role: Role, name: &str) -> bool {
    let node = s.h.get_by_role_and_label(role, name);
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn a_groups_mode_is_chosen_and_undone() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Group", "Mode");
    press(&mut s, Role::RadioButton, "Playlist");
    press(&mut s, Role::CheckBox, "Play in a random order");
    let CueKind::Group { mode, .. } = cue(&s).kind else {
        panic!("not a group");
    };
    let shuffled = GroupMode::Playlist {
        loop_: false,
        shuffle: true,
    };
    assert_eq!(mode, shuffled);
    undo(&mut s);
    assert!(!ticked(&s, Role::CheckBox, "Play in a random order"));
    undo(&mut s);
    assert!(!ticked(&s, Role::RadioButton, "Playlist"));
}

#[test]
fn a_network_cues_message_is_typed_as_one_line_and_its_fade_chosen() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Network", "Settings");
    // Enter starts a new line in the message: a click elsewhere ends typing.
    let at = widget(&s, Role::TextInput, "Message").center();
    s.click_at(at, PLAIN);
    s.type_text(r#"/light 3 0.5 "two words" \T"#);
    press(&mut s, Role::Button, "Settings");
    let CueKind::Network { address, args, .. } = &cue(&s).kind else {
        panic!("not a network cue");
    };
    assert_eq!((address.as_str(), args.len()), ("/light", 4));
    assert_eq!(field(&s, "Message"), r#"/light 3 0.5 "two words" \T"#);

    // What cannot be read is refused, and the message stays.
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("/light \"open");
    press(&mut s, Role::Button, "Settings");
    assert_eq!(field(&s, "Message"), r#"/light 3 0.5 "two words" \T"#);
    assert!(s.shows("double quotes"));

    fill(&mut s, "Duration", "2");
    choose(&mut s, "Fade", "1D fade");
    choose(&mut s, "Messages a second", "60 fps");
    assert!(s.shows("Put #v# in the message"));
    let CueKind::Network { send, .. } = &cue(&s).kind else {
        panic!("not a network cue");
    };
    assert_eq!((send.duration, send.fps), (2.0, 60));
    undo(&mut s);
    assert_eq!(popup(&s, "Messages a second"), "30 fps");
}

#[test]
fn a_timecode_cues_times_are_typed_and_kept_at_another_rate() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Timecode", "Settings");
    fill(&mut s, "Start time", "0:59:00:10");
    fill(&mut s, "End time", "0:10:00:00");
    assert!(s.shows("The end cannot come before the start."));
    assert_eq!(field(&s, "End time"), "2:00:00:00");
    choose(&mut s, "Frame rate", "25 fps");
    assert_eq!(field(&s, "Start time"), "0:59:00:10");
    fill(&mut s, "Channel", "2");
    fill(&mut s, "End time", "");
    assert_eq!(field(&s, "End time"), "0:59:00:10");
    assert!(s.shows("It runs until it is stopped."));
    undo(&mut s);
    undo(&mut s);
    undo(&mut s);
    assert_eq!(popup(&s, "Frame rate"), "29.97 fps non-drop");
    assert_eq!(field(&s, "End time"), "2:00:00:00");
}

#[test]
fn the_cues_that_act_on_cues_have_their_settings() {
    let mut s = Screen::workspace();
    for add in ["Memo", "Memo", "Start", "Load", "Devamp", "Target"] {
        press(&mut s, Role::Button, add);
    }
    // Numbers are given in order: 1 to 6.
    select(&mut s, &[2]);
    fill(&mut s, "Target", "1");
    select(&mut s, &[3]);
    press(&mut s, Role::Button, "Load Time");
    fill(&mut s, "Load the target to", "-12.5");
    assert_eq!(field(&s, "Load the target to"), "-00:12.500");
    undo(&mut s);
    assert_eq!(field(&s, "Load the target to"), "00:00.000");

    select(&mut s, &[4]);
    press(&mut s, Role::Button, "Settings");
    choose(&mut s, "Leaves", "The cue's own loop");
    let stop = "Stop the target when it reaches the slice's end";
    press(&mut s, Role::CheckBox, stop);
    assert!(ticked(&s, Role::CheckBox, stop));
    undo(&mut s);
    assert!(!ticked(&s, Role::CheckBox, stop));
    assert_eq!(popup(&s, "Leaves"), "The cue's own loop");

    select(&mut s, &[5]);
    fill(&mut s, "Target", "3");
    press(&mut s, Role::Button, "New Target");
    fill(&mut s, "New target", "99");
    assert!(s.shows("No cue has that number."));
    fill(&mut s, "New target", "2");
    assert_eq!(field(&s, "New target"), "2");
    undo(&mut s);
    assert_eq!(field(&s, "New target"), "");
}

#[test]
fn an_edit_with_several_cues_selected_is_made_to_each_and_undone_at_once() {
    let mut s = Screen::workspace();
    for _ in 0..3 {
        press(&mut s, Role::Button, "Wait");
    }
    select(&mut s, &[1]);
    fill(&mut s, "Pre-Wait", "4");
    select(&mut s, &[0, 1]);
    assert!(s.shows("2 cues selected"));
    // Fields that differ are empty, and one left alone is not sent.
    assert_eq!(field(&s, "Pre-Wait"), "");
    let at = widget(&s, Role::TextInput, "Pre-Wait").center();
    s.click_at(at, PLAIN);
    fill(&mut s, "Duration", "9");
    press(&mut s, Role::CheckBox, "Flagged");
    for at in [0, 1] {
        assert_eq!(row(&s, at).kind, CueKind::Wait { duration: 9.0 });
        assert!(row(&s, at).flagged);
    }
    assert_eq!((row(&s, 0).pre_wait, row(&s, 1).pre_wait), (0.0, 4.0));
    assert!(!row(&s, 2).flagged);
    undo(&mut s);
    undo(&mut s);
    assert_ne!(row(&s, 0).kind, CueKind::Wait { duration: 9.0 });
    assert_eq!(row(&s, 0).kind, row(&s, 1).kind);
    // A cue of another type leaves what they share.
    press(&mut s, Role::Button, "Memo");
    select(&mut s, &[0, 3]);
    let at = widget(&s, Role::TextInput, "Name").center();
    s.click_at(at, PLAIN);
    s.type_text("Both");
    press(&mut s, Role::Button, "Triggers");
    assert_eq!(
        (row(&s, 0).name.as_str(), row(&s, 3).name.as_str()),
        ("Both", "Both")
    );
}
