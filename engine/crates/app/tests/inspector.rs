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

use common::{Look, Screen, cue_id};
use eframe::egui::{self, Key, Modifiers, Rect, Role};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::cues::Field;
use openlab_app::slices;
use openlab_app::ui::actions::Action;
use openlab_app::ui::window::MIN_SIZE;
use openlab_core::{
    Command, Cue, CueKind, CueListId, CueProperty, FadePath, GroupMode, MAX_PATH_POINTS, Pair,
    PathAxis, Position,
    protocol::{WireCueState, WireProblem},
};
use std::cell::RefCell;
use std::rc::Rc;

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
    let item =
        s.h.query_by_role_and_label(Role::Button, item)
            .or_else(|| s.h.query_by_role_and_label(Role::MenuItem, item))
            .unwrap_or_else(|| panic!("no item {item}"))
            .rect();
    s.click_at(item.center(), PLAIN);
    s.settle();
}

fn press(s: &mut Screen, role: Role, name: &str) {
    let at = widget(s, role, name).center();
    s.click_at(at, PLAIN);
    s.settle();
}

/// Ticks a property in the paste sheet, its list scrolled first until the tick is in view.
fn tick_to_paste(s: &mut Screen, name: &str) {
    for _ in 0..60 {
        let foot = widget(s, Role::Button, "Paste").top() - 14.0;
        let tick = widget(s, Role::CheckBox, name);
        if tick.bottom() < foot {
            break;
        }
        s.h.event(egui::Event::PointerMoved(egui::pos2(
            tick.left(),
            foot - 20.0,
        )));
        s.h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -40.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: PLAIN,
        });
        s.frame();
    }
    // The wheel lifted, as a trackpad's: the list takes clicks again once it is still.
    s.h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 0.0),
        phase: egui::TouchPhase::End,
        source: egui::MouseWheelSource::Wheel,
        modifiers: PLAIN,
    });
    s.settle();
    press(s, Role::CheckBox, name);
}

fn undo(s: &mut Screen) {
    s.key(CONTROL, Key::Z);
}

/// A new cue of the toolbox's type, selected, with its tab open.
fn with_cue(s: &mut Screen, add: &str, tab: &str) {
    press(s, Role::Button, add);
    press(s, Role::Tab, tab);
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
    press(&mut s, Role::Tab, "Playlist");
    press(&mut s, Role::CheckBox, strings::PLAYLIST_SHUFFLE);
    let CueKind::Group { mode, .. } = cue(&s).kind else {
        panic!("not a group");
    };
    let shuffled = GroupMode::Playlist {
        loop_: false,
        shuffle: true,
    };
    assert_eq!(mode, shuffled);
    // The picture beside the name is the mode's, as the row's is.
    press(&mut s, Role::Tab, "Basics");
    widget(&s, Role::Image, "Group, Playlist");
    press(&mut s, Role::Tab, "Playlist");
    undo(&mut s);
    assert!(!ticked(&s, Role::CheckBox, strings::PLAYLIST_SHUFFLE));
    press(&mut s, Role::Tab, "Mode");
    undo(&mut s);
    assert!(!ticked(&s, Role::RadioButton, "Playlist"));
}

#[test]
fn a_network_cues_message_is_typed_as_one_line_and_its_fade_chosen() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Network", "Settings");
    // A click elsewhere ends typing, as Enter does.
    let at = widget(&s, Role::TextInput, "Message").center();
    s.click_at(at, PLAIN);
    s.type_text(r#"/light 3 0.5 "two words" \T"#);
    press(&mut s, Role::Tab, "Settings");
    let CueKind::Network { address, args, .. } = &cue(&s).kind else {
        panic!("not a network cue");
    };
    assert_eq!((address.as_str(), args.len()), ("/light", 4));
    assert_eq!(field(&s, "Message"), r#"/light 3 0.5 "two words" \T"#);

    // What cannot be read is refused, and the message stays.
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("/light \"open");
    press(&mut s, Role::Tab, "Settings");
    assert_eq!(field(&s, "Message"), r#"/light 3 0.5 "two words" \T"#);
    assert!(s.shows("double quotes"));

    fill(&mut s, "Duration", "2");
    choose(&mut s, "Fade", "1D fade");
    choose(&mut s, "Messages a second", "60 fps");
    assert!(s.shows("with #v# where the fade's value goes"));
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
    fill(&mut s, strings::TIMECODE_START, "0:59:00.10");
    fill(&mut s, strings::TIMECODE_END, "0:10:00:00");
    assert!(s.shows("The end cannot come before the start."));
    assert_eq!(field(&s, strings::TIMECODE_END), "2:00:00:00");
    choose(&mut s, strings::FRAME_RATE, "25 fps");
    assert_eq!(field(&s, strings::TIMECODE_START), "0:59:00:10");
    fill(&mut s, strings::CHANNEL, "2");
    fill(&mut s, strings::TIMECODE_END, "");
    assert_eq!(field(&s, strings::TIMECODE_END), "0:59:00:10");
    undo(&mut s);
    undo(&mut s);
    undo(&mut s);
    assert_eq!(popup(&s, strings::FRAME_RATE), "29.97 fps non-drop");
    assert_eq!(field(&s, strings::TIMECODE_END), "2:00:00:00");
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
    press(&mut s, Role::Tab, "Load Time");
    fill(&mut s, strings::LOAD_TO, "-12.5");
    assert_eq!(field(&s, strings::LOAD_TO), "-00:12.500");
    undo(&mut s);
    assert_eq!(field(&s, strings::LOAD_TO), "00:00.000");

    select(&mut s, &[4]);
    press(&mut s, Role::Tab, "Devamp");
    choose(&mut s, "Leaves", "The cue's own loop");
    let stop = strings::DEVAMP_STOP;
    press(&mut s, Role::CheckBox, stop);
    assert!(ticked(&s, Role::CheckBox, stop));
    undo(&mut s);
    assert!(!ticked(&s, Role::CheckBox, stop));
    assert_eq!(popup(&s, "Leaves"), "The cue's own loop");

    select(&mut s, &[5]);
    fill(&mut s, "Target", "3");
    press(&mut s, Role::Tab, "New Target");
    fill(&mut s, strings::NEW_TARGET, "99");
    assert!(s.shows(strings::UNKNOWN_TARGET));
    fill(&mut s, strings::NEW_TARGET, "2");
    assert_eq!(field(&s, strings::NEW_TARGET), "2");
    undo(&mut s);
    assert_eq!(field(&s, strings::NEW_TARGET), "");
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
    assert_eq!(s.selected().len(), 2);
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
    press(&mut s, Role::Tab, "Triggers");
    assert_eq!(
        (row(&s, 0).name.as_str(), row(&s, 3).name.as_str()),
        ("Both", "Both")
    );
}

/// The list has a cell per cue, the inspector one field for them all.
#[test]
fn an_editing_key_with_several_cues_selected_opens_the_inspectors_field_for_them_all() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0, 3.0]);
    select(&mut s, &[0, 1]);
    press(&mut s, Role::Tab, "Triggers");
    for (key, typed) in [(Key::E, "7"), (Key::D, "9")] {
        s.key(PLAIN, key);
        assert!(s.window().editing.is_none(), "{key:?} opened a cell");
        s.type_text(typed);
        s.key(PLAIN, Key::Enter);
    }
    for at in [0, 1] {
        assert_eq!(row(&s, at).pre_wait, 7.0);
        assert_eq!(row(&s, at).kind, CueKind::Wait { duration: 9.0 });
    }
    assert_eq!(row(&s, 2).pre_wait, 0.0);
    // The number, name and target are each cue's own: nothing opens. One cue has its cell.
    s.key(PLAIN, Key::Q);
    assert!(s.window().editing.is_none());
    select(&mut s, &[2]);
    s.key(PLAIN, Key::E);
    assert!(s.window().editing.is_some());
}

/// What differs reads as mixed; what is off for them is empty.
#[test]
fn several_cues_waits_that_differ_read_mixed_and_a_target_none_shares_is_an_empty_box() {
    let mut s = Screen::workspace();
    for _ in 0..3 {
        press(&mut s, Role::Button, "Wait");
    }
    // A Wait cue's post-wait is its length: one typed sets it.
    select(&mut s, &[0]);
    fill(&mut s, "Post-Wait", "4");
    assert_eq!(row(&s, 0).kind, CueKind::Wait { duration: 4.0 });
    select(&mut s, &[1]);
    choose(&mut s, strings::CONTINUE, "Auto-follow");
    select(&mut s, &[0, 1]);
    // One that follows on has no post-wait of its own; the other's is still there to be typed.
    let words = |s: &Screen, name: &str| -> Vec<String> {
        let at = widget(s, Role::TextInput, name).expand(6.0);
        let drawn = s.drawn_words().into_iter();
        let inside = drawn.filter(|(_, p, _)| at.contains(*p));
        inside.map(|(word, _, _)| word).collect()
    };
    assert_eq!(words(&s, "Post-Wait"), [strings::MIXED]);
    fill(&mut s, "Post-Wait", "6");
    assert_eq!(row(&s, 0).kind, CueKind::Wait { duration: 6.0 });

    press(&mut s, Role::Button, "Fade");
    select(&mut s, &[2, 3]);
    let drawn = s.drawn_words();
    assert!(!drawn.iter().any(|(w, _, _)| w == strings::TAKES_NO_TARGET));
    assert_eq!(field(&s, strings::TARGET), "");
}

/// Two Audio cues of different files, both selected: their numbers and files are not one cue's,
/// so the number is empty and the file box says they differ, with no button to clear or choose.
#[test]
fn several_audio_cues_selected_show_no_number_and_mixed_files() {
    let mut s = Screen::workspace();
    let files = ["one.wav", "two.wav"].map(|name| s.dir.path().join(name));
    for file in &files {
        common::wav(file, 2.0);
    }
    s.drop_files(&files);
    s.until("their lengths", |s| s.store().durations.len() == 2);
    // A cue with no name of its own has its file's in the box; left as it is, it stays unnamed.
    let name = strings::field(openlab_app::cues::Field::Name);
    select(&mut s, &[0]);
    assert_eq!(field(&s, name), "one.wav");
    let at = widget(&s, Role::TextInput, name).center();
    s.click_at(at, PLAIN);
    s.key(PLAIN, Key::Enter);
    s.settle();
    assert_eq!(cue(&s).name, "");
    select(&mut s, &[0, 1]);
    assert_eq!(s.selected().len(), 2);
    let at = widget(&s, Role::TextInput, name).expand(6.0);
    let mut words = s.drawn_words().into_iter();
    assert!(words.any(|(w, p, _)| w == strings::MIXED && at.contains(p)));
    assert_eq!(
        field(&s, strings::field(openlab_app::cues::Field::Number)),
        ""
    );
    assert_eq!(field(&s, strings::TARGET), strings::MIXED);
    for name in [strings::CLEAR_TARGET, strings::REVEAL_FILE, strings::CHOOSE] {
        assert!(
            s.h.query_by_role_and_label(Role::Button, name).is_none(),
            "{name}"
        );
    }
    // The I/O tab keeps its two in their place, off.
    press(&mut s, Role::Tab, "I/O");
    for name in [strings::CLEAR_TARGET, strings::REVEAL_FILE] {
        let node = s.h.get_by_role_and_label(Role::Button, name);
        assert!(node.accesskit_node().is_disabled(), "{name}");
    }
    press(&mut s, Role::Tab, "Basics");
    // One cue again has its number and its buttons.
    select(&mut s, &[0]);
    assert_ne!(
        field(&s, strings::field(openlab_app::cues::Field::Number)),
        ""
    );
    assert!(
        s.h.query_by_role_and_label(Role::Button, strings::CHOOSE)
            .is_some()
    );
    // With a file, the file can be cleared and shown in the file browser, as on the Mac.
    for name in [strings::CLEAR_TARGET, strings::REVEAL_FILE] {
        let node = s.h.get_by_role_and_label(Role::Button, name);
        assert!(!node.accesskit_node().is_disabled(), "{name}");
    }
}

/// An Audio cue of a 2-second stereo file, selected.
fn audio_cue(s: &mut Screen) {
    audio_cue_of(s, 2.0);
}

fn audio_cue_of(s: &mut Screen, seconds: f64) {
    let file = s.dir.path().join("tone.wav");
    common::wav(&file, seconds);
    s.drop_files(&[file]);
    s.until("its length", |s| !s.store().durations.is_empty());
    let first = s.row_names()[0].clone();
    let at = s.row(&first).center();
    s.click_at(at, PLAIN);
}

fn levels(s: &Screen) -> openlab_core::CueLevels {
    cue(s).kind.levels().cloned().expect("a cue with levels")
}

/// Types in a level's box: a double-click opens it with its level selected, so typing replaces it.
fn type_level(s: &mut Screen, name: &str, text: &str) {
    let at = widget(s, Role::SpinButton, name).center();
    s.double_click_at(at);
    s.type_text(text);
    s.key(PLAIN, Key::Enter);
    s.settle();
}

fn level_box(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::SpinButton, name);
    node.accesskit_node().value().unwrap_or_default().to_owned()
}

/// How full an output's meter bar in the Levels tab is, from 0 (empty) to 1.
fn meter(s: &Screen, output: u32) -> f64 {
    let name = format!("Meter, output {output}");
    let node =
        s.h.query_all_by_label_contains(&name)
            .next()
            .expect("a meter");
    node.accesskit_node().numeric_value().unwrap_or(-1.0)
}

/// How many meter bars the Levels tab draws.
fn meters(s: &Screen) -> usize {
    s.h.query_all_by_label_contains("Meter, output").count()
}

#[test]
fn an_audio_cues_levels_tab_meters_the_sound_and_lets_it_fall_when_the_cue_stops() {
    let mut s = Screen::workspace();
    let second = s.dir.path().join("second.wav");
    common::wav(&second, 2.0);
    s.drop_files(&[second]);
    s.until("its length", |s| !s.store().durations.is_empty());
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    assert_eq!(meter(&s, 1), 0.0);
    // GO plays the first cue and takes the selection on; the operator goes back to it.
    s.key(PLAIN, Key::Space);
    s.advance(0.5);
    let first = s.row_names()[0].clone();
    let at = s.row(&first).center();
    s.click_at(at, PLAIN);
    s.until("the meter moves", |s| meter(s, 1) > 0.0);
    // A tone at full level is well up the scale, not a flicker.
    assert!(meter(&s, 1) > 0.3, "{}", meter(&s, 1));

    // A first Esc fades the cue out, a second stops it at once; the engine then reports nothing
    // for it, and the bar runs down on the app's own clock.
    s.key(PLAIN, Key::Escape);
    s.advance(0.1);
    s.key(PLAIN, Key::Escape);
    s.advance(0.1);
    let before = meter(&s, 1);
    for _ in 0..30 {
        s.frame();
    }
    let after = meter(&s, 1);
    assert!(after < before, "{after} is not below {before}");
    for _ in 0..150 {
        s.frame();
    }
    assert_eq!(meter(&s, 1), 0.0);

    // Sounding again and selected, then another cue is selected while it stops: coming back to
    // it shows silence at once, not the level it last drew.
    s.click_at(at, PLAIN);
    s.key(PLAIN, Key::Space);
    s.advance(0.5);
    s.click_at(at, PLAIN);
    s.until("the meter moves again", |s| meter(s, 1) > 0.0);
    let other = s.row_names()[1].clone();
    let elsewhere = s.row(&other).center();
    s.click_at(elsewhere, PLAIN);
    s.key(PLAIN, Key::Escape);
    s.advance(0.1);
    s.key(PLAIN, Key::Escape);
    s.advance(0.5);
    for _ in 0..200 {
        s.frame();
    }
    s.click_at(at, PLAIN);
    s.frame();
    assert_eq!(meter(&s, 1), 0.0);
}

#[test]
fn an_audio_cues_levels_are_typed_ganged_dragged_and_undone() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    assert_eq!(level_box(&s, "Main level"), "0.0");
    // A number with no sign is below 0 dB.
    type_level(&mut s, "Output 1 level", "6");
    assert_eq!(levels(&s).outputs[0].db, -6.0);
    assert_eq!(level_box(&s, "Output 1 level"), "-6.0");
    type_level(&mut s, "File channel 2 to output 1", "+3");
    assert!(
        levels(&s)
            .crosspoints
            .iter()
            .any(|c| (c.input, c.output, c.db) == (1, 0, 3.0))
    );

    assert!(meters(&s) > 0, "meters are drawn outside gang mode");
    press(&mut s, Role::Button, "Gangs");
    assert_eq!(meters(&s), 0, "gang mode hides the meters");
    type_level(&mut s, "Output 1 level", "a");
    type_level(&mut s, "Output 2 level", "A");
    assert_eq!(levels(&s).gangs, [vec![0, 1]]);
    assert_eq!(level_box(&s, "Output 2 level"), "A");
    press(&mut s, Role::Button, "Gangs");
    assert!(meters(&s) > 0, "the meters come back with gang mode off");

    // A drag on a fader is one undo step, and moves its gang by as much.
    let fader = widget(&s, Role::Slider, "Output 2 level fader");
    let from = fader.center();
    s.drag(from, from + egui::vec2(0.0, 30.0));
    let moved = levels(&s);
    let fall = moved.outputs[1].db;
    assert!(fall < 0.0, "{fall}");
    assert!(
        (moved.outputs[0].db - (-6.0 + fall)).abs() < 1e-9,
        "{moved:?}"
    );
    undo(&mut s);
    assert_eq!(level_box(&s, "Output 2 level"), "0.0");
    assert_eq!(level_box(&s, "Output 1 level"), "-6.0");

    // The patch's editor opens alone: the settings window stays closed.
    press(&mut s, Role::Button, strings::LEVEL_EDIT_PATCH);
    let patch = s.store().workspace().patches[0].name.clone();
    assert!(s.shows(&strings::settings::patch_editor_title(&patch)));
    assert!(!s.window().settings_open);
    s.click(strings::settings::DONE);
    s.settle();
    press(&mut s, Role::Button, "Set All Silent");
    assert_eq!(level_box(&s, "Main level"), "-inf");
    press(&mut s, Role::Button, "Set Default Levels");
    assert_eq!(level_box(&s, "File channel 2 to output 2"), "0.0");
    assert_eq!(level_box(&s, "File channel 2 to output 1"), "");
}

/// A fader under the pointer, as AppKit's slider: a press on the track brings the knob there with
/// the button still down, a knob taken off its middle does not jump, a modifier makes it no finer
/// and a double click is only two presses (0 dB is typed); each press is one step of undo.
#[test]
fn a_level_fader_follows_the_pointer_from_the_press_and_is_one_undo_step() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    type_level(&mut s, "Output 1 level", "-20");
    let fader = widget(&s, Role::Slider, "Output 1 level fader");
    let db = |s: &Screen| levels(s).outputs[0].db;
    let x = fader.center().x;
    let at = |y: f32| egui::pos2(x, y);

    // The track near its foot: the level comes down at the press, and follows from there.
    let foot = fader.bottom() - 12.0;
    s.button(at(foot), true);
    s.settle();
    let pressed = db(&s);
    assert!(pressed < -40.0, "at the press: {pressed}");
    let chosen =
        s.h.get_by_role_and_label(Role::SpinButton, "Output 1 level");
    assert_eq!(
        chosen.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    s.point(at(foot - 30.0));
    s.settle();
    let dragged = db(&s);
    assert!(dragged > pressed + 5.0, "{pressed} to {dragged}");
    s.button(at(foot - 30.0), false);
    s.settle();
    assert_eq!(db(&s), dragged);
    undo(&mut s);
    assert_eq!(db(&s), -20.0, "one step");
    s.key(CONTROL | Modifiers::SHIFT, Key::Z);
    s.settle();
    assert_eq!(db(&s), dragged);

    // The knob taken 5 points off its middle: nothing moves until the pointer does, and then by
    // as much as the pointer, whatever key is held.
    let knob = foot - 30.0;
    s.button(at(knob + 5.0), true);
    s.settle();
    assert_eq!(db(&s), dragged, "a knob taken stays");
    s.point(at(knob - 5.0));
    s.settle();
    let up = db(&s) - dragged;
    s.h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    s.point(at(knob - 15.0));
    s.settle();
    s.h.event(egui::Event::ModifiersChanged(PLAIN));
    let more = db(&s) - dragged - up;
    assert!(up > 0.0 && (more - up).abs() < 0.3, "{up} then {more}");
    s.button(at(knob - 15.0), false);
    s.settle();
    undo(&mut s);
    assert_eq!(db(&s), dragged);

    // Two clicks near the foot leave the level there; 0 dB is typed in its box.
    s.double_click_at(at(foot));
    s.settle();
    assert_eq!(db(&s), pressed);
    type_level(&mut s, "Output 1 level", "0");
    assert_eq!(db(&s), 0.0);
    undo(&mut s);
    assert_eq!(db(&s), pressed);
}

/// The operator's typing: a double-click, the level, Return. The engine has the level typed, not
/// the old one with it after.
#[test]
fn a_level_typed_after_a_double_click_replaces_the_old_one() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    type_level(&mut s, "Main level", "-12");
    assert_eq!(levels(&s).master_db, -12.0);
    type_level(&mut s, "Main level", "-6");
    assert_eq!(levels(&s).master_db, -6.0);
    // Words are silence, as in the macOS app.
    type_level(&mut s, "Main level", "loud");
    assert_eq!(levels(&s).master_db, openlab_core::SILENCE_DB);

    press(&mut s, Role::Button, "Fade");
    s.settle();
    press(&mut s, Role::Tab, "Levels");
    for (text, db) in [("-20", -20.0), ("-12", -12.0)] {
        type_level(&mut s, "Main level", text);
        match &cue(&s).kind {
            CueKind::Fade { levels, .. } => assert_eq!(levels.master_db, Some(db)),
            _ => panic!("not a fade"),
        }
    }
}

/// Tab and Shift-Tab go to a field with its text selected, so typing replaces it.
#[test]
fn tab_goes_to_the_next_field_with_its_text_to_type_over() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Wait", "Basics");
    fill(&mut s, strings::PRE_WAIT, "1");
    fill(&mut s, strings::DURATION, "5");
    let at = widget(&s, Role::TextInput, strings::PRE_WAIT).center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("2");
    s.key(PLAIN, Key::Tab);
    s.type_text("3");
    s.key(Modifiers::SHIFT, Key::Tab);
    s.type_text("4");
    s.key(PLAIN, Key::Enter);
    s.settle();
    assert_eq!(field(&s, strings::DURATION), "00:03.000");
    assert_eq!(cue(&s).pre_wait, 4.0);
}

#[test]
fn a_cues_trim_is_typed_within_the_highest_level() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Trim");
    type_level(&mut s, "Main level", "+4");
    assert_eq!(levels(&s).trim_db, 4.0);
    type_level(&mut s, "Output 2 level", "+40");
    assert!(s.shows("A trim cannot be above"));
    assert_eq!(level_box(&s, "Output 2 level"), "0.0");
    undo(&mut s);
    assert_eq!(level_box(&s, "Main level"), "0.0");
}

#[test]
fn a_fade_takes_its_targets_levels_and_a_click_turns_one_off() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    type_level(&mut s, "Main level", "10");
    press(&mut s, Role::Button, "Fade");
    s.settle();
    press(&mut s, Role::Tab, "Levels");
    // A new Fade aims at the cue selected before it.
    let fade = |s: &Screen| match &cue(s).kind {
        CueKind::Fade { levels, .. } => levels.clone(),
        _ => panic!("not a fade"),
    };
    assert_eq!(level_box(&s, "Main level"), "");
    press(&mut s, Role::Button, strings::LEVEL_FROM_TARGET);
    assert_eq!(fade(&s).master_db, Some(-10.0));
    assert_eq!(level_box(&s, "File channel 1 to output 1"), "0.0");
    // One click, and no second: the Fade leaves that level alone.
    let at = widget(&s, Role::SpinButton, "File channel 1 to output 1").center();
    s.click_at(at, PLAIN);
    s.until("the click to count", |s| fade(s).crosspoints.len() == 1);
    assert_eq!(level_box(&s, "File channel 1 to output 1"), "");
    undo(&mut s);
    assert_eq!(fade(&s).crosspoints.len(), 2);
    undo(&mut s);
    assert_eq!(fade(&s).master_db, None);
}

/// Tools > Take Levels from Target, by the menu and its key: the Levels tab's button, one undo; off
/// for a cue that is no Fade and in Show Mode.
#[test]
fn the_tools_menu_takes_a_fades_levels_from_its_target() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Levels");
    type_level(&mut s, "Main level", "10");
    let taken = |s: &Screen| match &row(s, 1).kind {
        CueKind::Fade { levels, .. } => levels.master_db,
        _ => panic!("not a fade"),
    };
    press(&mut s, Role::Button, "Fade");
    s.settle();
    s.menu(m::TOOLS, m::TAKE_LEVELS);
    s.until("the target's level", |s| taken(s) == Some(-10.0));
    undo(&mut s);
    assert_eq!(taken(&s), None);
    select(&mut s, &[0]);
    s.key(CONTROL | Modifiers::SHIFT, Key::T);
    select(&mut s, &[0, 1]);
    s.key(CONTROL | Modifiers::SHIFT, Key::T);
    assert_eq!(taken(&s), None, "one Fade at a time");
    select(&mut s, &[1]);
    s.key(CONTROL | Modifiers::SHIFT, Key::T);
    s.until("its key", |s| taken(s) == Some(-10.0));
    undo(&mut s);
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.key(CONTROL | Modifiers::SHIFT, Key::T);
    assert_eq!(taken(&s), None, "a show is not edited");
}

/// Tools > Take Geometry from Target, by the menu and its key: the Geometry tab's button, one undo.
#[test]
fn the_tools_menu_takes_a_fades_geometry_from_its_target() {
    use strings::menu as m;
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    press(&mut s, Role::Button, "Layer \u{2212}");
    fill(&mut s, "Opacity, percent", "40");
    press(&mut s, Role::Button, "Fade");
    s.settle();
    let before = row(&s, 1).kind.clone();
    s.menu(m::TOOLS, m::TAKE_GEOMETRY);
    s.until("the target's picture", |s| row(s, 1).kind != before);
    let taken = row(&s, 1).kind.clone();
    undo(&mut s);
    assert_eq!(row(&s, 1).kind, before);
    s.key(CONTROL | Modifiers::ALT, Key::V);
    s.until("its key", |s| row(s, 1).kind == taken);
    undo(&mut s);
    press(&mut s, Role::Tab, "Geometry");
    press(&mut s, Role::Button, strings::TAKE_GEOMETRY);
    s.until("as the button does", |s| row(s, 1).kind == taken);
}

/// A Fade's Preview button switches the live preview; it never runs the Fade, which a show would hear.
#[test]
fn a_fades_preview_button_switches_the_live_preview_and_runs_nothing() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    let fade = cue(&s).id;
    press(&mut s, Role::Tab, "Levels");
    press(&mut s, Role::Button, strings::LEVEL_FROM_TARGET);
    for (tab, on) in [("Levels", true), ("Curve", false), ("Audio FX", true)] {
        press(&mut s, Role::Tab, tab);
        press(&mut s, Role::Button, strings::PREVIEW);
        s.settle();
        s.advance(0.2);
        assert_eq!(s.store().state(fade).state, WireCueState::Idle, "{tab}");
        s.until("the live preview switched", |s| {
            s.store().document.live_fade_preview == on
        });
    }
    s.menu(strings::menu::TOOLS, strings::menu::LIVE_FADE_PREVIEW);
    s.until("the live preview switched", |s| {
        !s.store().document.live_fade_preview
    });
}

/// With the inspector dragged to its least, the Curve tab's left column scrolls to its last control,
/// the Preview button.
#[test]
fn a_fades_curve_column_scrolls_to_preview_in_the_least_inspector() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, "Curve shape", "Custom");
    let top = widget(&s, Role::Tab, "Curve").top();
    // With room for the whole column, its foot is the graphs'.
    let graph = s.h.get_by_label(strings::CURVE_RISING).rect();
    let preview = widget(&s, Role::Button, strings::PREVIEW);
    assert!(
        (preview.bottom() - graph.bottom()).abs() < 0.1,
        "{preview:?} beside {graph:?}"
    );
    let x = s.h.ctx.content_rect().center().x;
    // The divider is just over the strip of tabs.
    let edge = s.h.ctx.content_rect().height() - 36.0 - openlab_app::ui::window::INSPECTOR_HEIGHT;
    assert!(edge < top);
    s.drag(egui::pos2(x, edge), egui::pos2(x, edge + 300.0));
    let foot = s.h.ctx.content_rect().height() - 36.0;
    let button = |s: &Screen| widget(s, Role::Button, strings::PREVIEW);
    assert!(
        button(&s).bottom() > foot,
        "{:?} is past {foot}",
        button(&s)
    );
    let over = widget(&s, Role::ComboBox, "Curve shape").center();
    s.h.event(egui::Event::PointerMoved(over));
    // The wheel lifted, as a trackpad's: the column takes clicks again once it is still.
    for (dy, phase) in [
        (-200.0, egui::TouchPhase::Move),
        (0.0, egui::TouchPhase::End),
    ] {
        s.h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase,
            source: egui::MouseWheelSource::Wheel,
            modifiers: PLAIN,
        });
        for _ in 0..20 {
            s.frame();
        }
    }
    assert!(
        button(&s).bottom() <= foot,
        "{:?} is past {foot}",
        button(&s)
    );
    s.click_at(button(&s).center(), PLAIN);
    s.settle();
    s.until("the live preview switched", |s| {
        s.store().document.live_fade_preview
    });
}

fn fade_curve(s: &Screen) -> openlab_core::FadeCueCurve {
    match &cue(s).kind {
        CueKind::Fade { curve, .. } => curve.clone(),
        _ => panic!("not a fade"),
    }
}

#[test]
fn a_fades_curve_is_drawn_by_hand_mirrored_and_its_points_removed() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, "Curve shape", "Custom");
    let graph = widget(&s, Role::Image, "Curve of a level going up");
    // A drag from an empty place adds a point there and carries it: one undo step.
    let from = graph.lerp_inside(egui::vec2(0.25, 0.5));
    s.drag(from, graph.lerp_inside(egui::vec2(0.5, 0.25)));
    let curve = fade_curve(&s);
    let [point] = curve.rising.points.as_slice() else {
        panic!("{curve:?}");
    };
    assert!(
        (point.t - 0.5).abs() < 0.02 && (point.v - 0.75).abs() < 0.02,
        "{point:?}"
    );
    assert!((curve.falling.points[0].t - 0.5).abs() < 0.02);
    undo(&mut s);
    assert!(fade_curve(&s).rising.points.is_empty());
    s.click_at(from, PLAIN);
    s.settle();
    assert_eq!(fade_curve(&s).rising.points.len(), 1);
    // Delete takes the point, and the Fade stays.
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert!(fade_curve(&s).rising.points.is_empty());
    assert!(matches!(cue(&s).kind, CueKind::Fade { .. }));

    choose(&mut s, "Curve shape", "Parametric");
    fill(&mut s, "Strength", "500");
    assert!(s.shows("Type a strength from 0.01 to 100."));
    fill(&mut s, "Strength", "2,5");
    assert_eq!(fade_curve(&s).falling.parameter, 2.5);
    assert_eq!(field(&s, "Strength"), "2.5");
}

/// A drag whose release the graph never saw (Show Mode took the inspector away) is not taken up
/// again, by that Fade's graph or by another's.
#[test]
fn a_cut_off_drag_of_a_fades_curve_never_writes_into_another_fade() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, "Curve shape", "Custom");
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, "Curve shape", "Custom");
    let graph = widget(&s, Role::Image, "Curve of a level going up");
    s.h.drag_at(graph.lerp_inside(egui::vec2(0.3, 0.6)));
    s.frame();
    s.h.hover_at(graph.lerp_inside(egui::vec2(0.3, 0.3)));
    s.frame();
    let key = s.window().key;
    for on in [true, false] {
        s.h.state_mut()
            .client
            .tell(key, openlab_core::protocol::Request::SetShowMode { on });
        s.until("the mode", |s| s.store().document.show_mode == on);
        if on {
            s.h.drop_at(graph.lerp_inside(egui::vec2(0.3, 0.3)));
            s.frame();
        }
    }
    s.settle();
    s.settle();
    let held = fade_curve(&s);
    // The button is up: a pointer passing over the graph moves nothing.
    s.h.hover_at(graph.lerp_inside(egui::vec2(0.8, 0.2)));
    s.frame();
    s.settle();
    assert_eq!(fade_curve(&s), held);
    s.key(PLAIN, Key::ArrowUp);
    s.settle();
    let other = fade_curve(&s);
    let graph = widget(&s, Role::Image, "Curve of a level going up");
    s.h.hover_at(graph.lerp_inside(egui::vec2(0.6, 0.4)));
    s.frame();
    s.settle();
    assert_eq!(fade_curve(&s), other);
}

fn timing(s: &Screen) -> slices::Seen {
    slices::seen(&cue(s).kind).expect("a cue with timing")
}

/// Why a typed value was refused stands at the inspector's foot until it no longer applies: the
/// next edit, or another cue chosen.
#[test]
fn a_refusal_goes_with_the_next_edit_or_another_cue() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    fill(&mut s, strings::PLAY_TIMES, "0");
    let line = s.at(strings::BAD_COUNT);
    let field = widget(&s, Role::TextInput, strings::PLAY_TIMES);
    assert!(line.top() > field.bottom(), "{line:?} under the tab");
    fill(&mut s, strings::PLAY_TIMES, "2");
    assert!(!s.shows(strings::BAD_COUNT), "a count that is taken");
    fill(&mut s, strings::PLAY_TIMES, "0");
    assert!(s.shows(strings::BAD_COUNT));
    press(&mut s, Role::Button, "Wait");
    s.settle();
    assert!(!s.shows(strings::BAD_COUNT), "another cue");
}

/// Set to loop for ever and back to playing a number of times, a cue has the count it had: on its
/// own, and each its own with several selected.
#[test]
fn a_cue_keeps_its_play_count_through_an_infinite_loop() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    fill(&mut s, strings::PLAY_TIMES, "3");
    let times = |n: u32| openlab_core::PlayCount::Times(n.try_into().unwrap());
    let last = |s: &Screen, at: usize| slices::seen(&row(s, at).kind).unwrap().last;
    assert_eq!(last(&s, 0), times(3));
    press(&mut s, Role::RadioButton, strings::PLAY_ENDLESS);
    assert_eq!(last(&s, 0), openlab_core::PlayCount::Endless);
    assert_eq!(
        field(&s, strings::PLAY_TIMES),
        "3",
        "kept, greyed, for later"
    );
    press(&mut s, Role::RadioButton, strings::PLAY_TIMES);
    assert_eq!(last(&s, 0), times(3));

    // A copy with another count: looped together and played again, each has its own.
    s.copy();
    s.paste();
    s.until("the copy", |s| s.row_names().len() == 2);
    select(&mut s, &[1]);
    fill(&mut s, strings::PLAY_TIMES, "2");
    select(&mut s, &[0, 1]);
    press(&mut s, Role::RadioButton, strings::PLAY_ENDLESS);
    assert_eq!(last(&s, 1), openlab_core::PlayCount::Endless);
    press(&mut s, Role::RadioButton, strings::PLAY_TIMES);
    assert_eq!((last(&s, 0), last(&s, 1)), (times(3), times(2)));
}

/// A Video cue whose movie has sound shows that sound's waveform, as an Audio cue does.
#[test]
fn a_video_cue_with_sound_shows_its_waveform() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let movie = s.dir.path().join("talk.mov");
    if let Err(why) = common::make_movie(&host, &movie, "h264+pcm:2:48000", 50, 25) {
        return common::skip(&format!("no test movie here: {why}"));
    }
    s.drop_files(&[movie]);
    s.until("the movie's length", |s| s.store().durations.len() == 1);
    select(&mut s, &[0]);
    press(&mut s, Role::Tab, "Timing & Loops");
    let wave = widget(&s, Role::Image, "Waveform");
    s.until("the sound's waveform", |s| {
        common::wave_columns(s, wave) > 200
    });
}

/// Two Video cues' I/O tab: the picture and sound formats they share are said, those that differ
/// are mixed.
#[test]
fn several_video_cues_say_the_formats_they_share() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let movies = [("a.mov", 50), ("b.mov", 25)].map(|(name, fps)| {
        let movie = s.dir.path().join(name);
        common::make_movie(&host, &movie, "h264+pcm:2:48000", 2 * fps, fps).map(|_| movie)
    });
    let [Ok(first), Ok(second)] = movies else {
        return common::skip(&format!("no test movies here: {movies:?}"));
    };
    s.drop_files(&[first, second]);
    s.until("both files read", |s| {
        let read = &s.store().durations;
        read.len() == 2 && read.values().all(|d| d.picture.is_some())
    });
    select(&mut s, &[0, 1]);
    press(&mut s, Role::Tab, "I/O");
    let beside = |s: &Screen, title: &str| {
        let words = s.drawn_words();
        let at = words.iter().find(|(w, ..)| w == title).map(|w| w.1);
        let at = at.unwrap_or_else(|| panic!("no {title} in {words:?}"));
        let on_row = |p: egui::Pos2| (p.y - at.y).abs() < 6.0 && p.x > at.x;
        let mut row = words.iter().filter(|(w, p, _)| w != title && on_row(*p));
        row.next().map(|(w, ..)| w.clone())
    };
    let sound = beside(&s, strings::SOUND_FORMAT);
    assert_eq!(sound.as_deref(), Some("PCM, 2 channels, 48 kHz"));
    let picture = beside(&s, strings::VIDEO_FORMAT);
    assert_eq!(picture.as_deref(), Some(strings::MIXED));
}

#[test]
fn an_audio_cues_trims_slices_and_fades_are_typed_and_dragged_on_its_waveform() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    fill(&mut s, "Start time", "0.5");
    assert_eq!(timing(&s).start, 0.5);
    // At or past the file's end is no end trim.
    fill(&mut s, "End time", "5");
    assert_eq!(timing(&s).end, None);
    fill(&mut s, "End time", "0.52");
    assert!(s.shows("The start must be at least 0.05 s before the end."));
    assert_eq!(field(&s, "End time"), "00:02.000");

    let wave = widget(&s, Role::Image, "Waveform");
    // The picture's stretch is the 2-second file, under a ruler.
    let x = |t: f32| wave.left() + t / 2.0 * wave.width();
    let y = wave.center().y + 20.0;
    s.click_at(egui::pos2(x(1.0), y), PLAIN);
    press(&mut s, Role::Button, "New Slice");
    let marks = timing(&s).slices;
    assert_eq!(marks.len(), 1);
    assert!((marks[0].time - 1.0).abs() < 0.01, "{marks:?}");
    assert!(s.shows(strings::SLICES_NOTE));
    // A double-click on a slice's count, under it along the foot of the picture, opens its
    // count to type there.
    s.double_click_at(egui::pos2(x(0.75), wave.bottom() - 8.0));
    s.settle();
    s.type_text("3");
    s.key(PLAIN, Key::Enter);
    s.settle();
    let three = openlab_core::PlayCount::Times(3.try_into().unwrap());
    assert_eq!(timing(&s).slices[0].play_count, three);

    // A trim let go somewhere new: one edit.
    s.drag(egui::pos2(x(0.5), y), egui::pos2(x(0.7), y));
    assert!(
        (timing(&s).start - 0.7).abs() < 0.01,
        "{}",
        timing(&s).start
    );
    undo(&mut s);
    assert_eq!(timing(&s).start, 0.5);
    // A marker dragged off the picture is gone.
    let at = timing(&s).slices[0].time as f32;
    s.drag(
        egui::pos2(x(at), y),
        egui::pos2(x(at), wave.bottom() + 80.0),
    );
    assert!(timing(&s).slices.is_empty());

    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    let seen = timing(&s);
    assert_eq!(
        (seen.fade_in.duration, seen.fade_out.duration),
        (0.375, 0.375)
    );
    choose(&mut s, "Fade shape", "Custom");
    assert_eq!(
        timing(&s).shape.flatten().map(|s| s.rising.kind),
        Some(openlab_core::CurveType::Custom)
    );
}

#[test]
fn a_fade_handle_dragged_when_the_fades_outrun_the_end_trim_is_kept_inside_what_plays() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    let seen = timing(&s);
    assert_eq!((seen.fade_in.duration, seen.fade_out.duration), (0.5, 0.5));
    // The end trimmed short of both fades: they now overlap past what plays.
    fill(&mut s, "End time", "0.3");
    assert_eq!(timing(&s).end, Some(0.3));

    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 2.0 * wave.width();
    // The fade-in handle sits on the waveform's top edge, under the ruler.
    let handle = egui::pos2(x(0.5), wave.top() + 16.0 + 8.0);
    s.drag(handle, handle + egui::vec2(wave.width() / 8.0, 0.0));
    // There is no room left beside the fade-out, so the fade-in goes to nothing.
    let seen = timing(&s);
    assert_eq!((seen.fade_in.duration, seen.fade_out.duration), (0.0, 0.5));
}

#[test]
fn a_point_put_on_a_built_in_fade_is_chosen_and_delete_removes_it() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    assert_eq!(timing(&s).fade_in.duration, 0.5);
    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 2.0 * wave.width();
    // Under the ruler, inset from the picture's top and foot: the straight fade-in is halfway
    // up a quarter of a second in.
    let (top, bottom) = (wave.top() + 18.0 + 3.0, wave.bottom() - 3.0);
    let on_line = egui::pos2(x(0.25), (top + bottom) / 2.0);
    s.drag(on_line, on_line + egui::vec2(0.0, -10.0));
    let points = |s: &Screen| {
        timing(s)
            .shape
            .flatten()
            .map_or(0, |shape| shape.rising.points.len())
    };
    assert_eq!(points(&s), 1);
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(points(&s), 0);
    // Nothing is chosen now: Delete again changes nothing.
    let before = timing(&s);
    let rows = s.row_names().len();
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(timing(&s), before);
    assert_eq!(s.row_names().len(), rows);
}

/// Opens a menu of the menu bar and closes it with Escape.
fn open_and_close_menu(s: &mut Screen) {
    let at = widget(s, Role::Button, strings::menu::VIEW).center();
    s.click_at(at, PLAIN);
    s.settle();
    s.key(PLAIN, Key::Escape);
    s.settle();
}

#[test]
fn a_chosen_point_of_a_fades_curve_keeps_delete_over_a_menu() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, "Curve shape", "Custom");
    let graph = widget(&s, Role::Image, "Curve of a level going up");
    s.click_at(graph.lerp_inside(egui::vec2(0.25, 0.5)), PLAIN);
    s.settle();
    let at = widget(&s, Role::ComboBox, "Curve shape").center();
    s.click_at(at, PLAIN);
    s.settle();
    s.key(PLAIN, Key::Escape);
    s.settle();
    let rows = s.row_names().len();
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(s.row_names().len(), rows, "the cue stays");
    assert!(fade_curve(&s).rising.points.is_empty());
}

#[test]
fn a_chosen_point_of_a_built_in_fade_keeps_delete_over_a_menu() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    let wave = widget(&s, Role::Image, "Waveform");
    let (top, bottom) = (wave.top() + 18.0 + 3.0, wave.bottom() - 3.0);
    let on_line = egui::pos2(wave.left() + 0.125 * wave.width(), (top + bottom) / 2.0);
    s.drag(on_line, on_line + egui::vec2(0.0, -10.0));
    let points = |s: &Screen| {
        timing(s)
            .shape
            .flatten()
            .map_or(0, |shape| shape.rising.points.len())
    };
    assert_eq!(points(&s), 1);
    open_and_close_menu(&mut s);
    let rows = s.row_names().len();
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(s.row_names().len(), rows, "the cue stays");
    assert_eq!(points(&s), 0);
}

fn picture(s: &Screen) -> openlab_core::VideoGeometry {
    openlab_app::geometry::geometry(&cue(s).kind)
        .cloned()
        .expect("a cue with a picture")
}

#[test]
fn the_layer_stepper_moves_the_picture_down_and_up_a_layer() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    assert_eq!(picture(&s).layer, openlab_core::MAX_CUE_LAYER);
    assert_eq!(field(&s, "Layer"), strings::LAYER_TOP);
    // At the top, up does nothing; down takes it one below, and the field says so.
    press(&mut s, Role::Button, "Layer +");
    s.settle();
    assert_eq!(picture(&s).layer, openlab_core::MAX_CUE_LAYER);
    press(&mut s, Role::Button, "Layer \u{2212}");
    s.until("a layer down", |s| picture(s).layer == 999);
    assert_eq!(field(&s, "Layer"), "999");
    press(&mut s, Role::Button, "Layer +");
    s.until("back on top", |s| picture(s).layer == 1000);
    undo(&mut s);
    assert_eq!(picture(&s).layer, 999);
}

#[test]
fn a_text_cues_place_on_its_stage_is_typed_turned_dragged_and_reset() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "I/O");
    // The stage says where it goes, as the Mac's pop-up.
    assert_eq!(popup(&s, "Stage"), "Stage 1 (Output 1: no display)");
    assert!(s.shows("1920 \u{d7} 1080"));
    choose(&mut s, "Stage", "No stage");
    assert!(matches!(cue(&s).kind, CueKind::Text { stage: None, .. }));
    undo(&mut s);
    assert_eq!(popup(&s, "Stage"), "Stage 1 (Output 1: no display)");

    press(&mut s, Role::Tab, "Geometry");
    choose(&mut s, "Placement", "Custom");
    assert!(!picture(&s).fill_stage);
    fill(&mut s, "Opacity, percent", "12.5");
    assert_eq!(picture(&s).opacity, 0.13);
    fill(&mut s, "Opacity, percent", "101");
    assert!(s.shows("Opacity is from 0 to 100 %."));
    assert_eq!(field(&s, "Opacity, percent"), "13");
    // A turn typed past a whole one reads back within a half turn.
    fill(&mut s, "Angle about Z", "400");
    assert_eq!(field(&s, "Angle about Z"), "40");
    fill(&mut s, "Scale up", "2");
    assert_eq!((picture(&s).scale.x, picture(&s).scale.y), (2.0, 2.0));

    // The picture dragged on its stage moves it, in one step.
    let stage = widget(&s, Role::Image, "The picture on its stage; drag to move it");
    let from = stage.center();
    // The stage takes four fifths of the preview's height or width.
    let pixel = (stage.width() / 1920.0).min(stage.height() / 1080.0) * 0.8;
    s.drag(from, from + egui::vec2(480.0 * pixel, 0.0));
    let moved = picture(&s).translation;
    assert!(
        (moved.x - 480.0).abs() < 4.0 && moved.y.abs() < 4.0,
        "{moved:?}"
    );
    undo(&mut s);
    assert_eq!(picture(&s).translation.x, 0.0);
    press(&mut s, Role::Button, "Reset the rotation");
    assert_eq!(field(&s, "Angle about Z"), "0");
}

/// Presses at `from` and moves by `by` in two steps, the button still down.
fn hold(s: &mut Screen, from: egui::Pos2, by: egui::Vec2) {
    s.h.event(egui::Event::PointerMoved(from));
    s.h.drag_at(from);
    s.frame();
    for part in [0.5, 1.0] {
        s.h.hover_at(from + by * part);
        s.settle();
    }
}

/// A Geometry number dragged up and down changes while it is dragged, on the stage too, as one
/// undo step; pressed and let go it takes typing over all it holds. The picture dragged in the
/// preview moves as it goes, and a wheel over it scales it.
#[test]
fn geometry_numbers_and_the_picture_are_dragged_live() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    choose(&mut s, "Placement", "Custom");
    let at = |s: &Screen, name: &str| widget(s, Role::TextInput, name).center();
    let let_go = |s: &mut Screen, at: egui::Pos2| {
        s.h.drop_at(at);
        s.frame();
        s.settle();
    };
    let (across, up) = ("Position across, pixels", egui::vec2(0.0, -40.0));
    let from = at(&s, across);
    hold(&mut s, from, up);
    assert_eq!(picture(&s).translation.x, 40.0, "before it is let go");
    assert_eq!(field(&s, across), "40");
    let_go(&mut s, from + up);
    assert_eq!(picture(&s).translation.x, 40.0);
    undo(&mut s);
    assert_eq!(picture(&s).translation.x, 0.0, "one undo step");
    // With the lock both sides follow; the drag back to where it began leaves it so.
    let from = at(&s, "Scale up");
    hold(&mut s, from, egui::vec2(0.0, -50.0));
    assert_eq!((picture(&s).scale.x, picture(&s).scale.y), (1.5, 1.5));
    s.h.hover_at(from);
    s.frame();
    let_go(&mut s, from);
    assert_eq!((picture(&s).scale.x, picture(&s).scale.y), (1.0, 1.0));
    // A press alone: what is typed replaces the number.
    let from = at(&s, across);
    s.click_at(from, PLAIN);
    s.type_text("25");
    s.key(PLAIN, Key::Enter);
    assert_eq!(picture(&s).translation.x, 25.0);

    let stage = widget(&s, Role::Image, "The picture on its stage; drag to move it");
    let from = stage.center();
    hold(&mut s, from, egui::vec2(20.0, 0.0));
    let moved = picture(&s).translation.x;
    assert!(moved > 25.0, "before it is let go: {moved}");
    let_go(&mut s, from + egui::vec2(20.0, 0.0));
    assert_eq!(picture(&s).translation.x, moved);

    // A notch of the wheel up over it makes it a little smaller, as the Mac's; one after a pause
    // is an undo step of its own.
    s.h.event(egui::Event::PointerMoved(from));
    let notch = |s: &mut Screen| {
        s.h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: PLAIN,
        });
        s.settle();
    };
    notch(&mut s);
    let scale = picture(&s).scale;
    assert!((scale.x - 0.987).abs() < 1e-9, "{scale:?}");
    assert_eq!(scale.x, scale.y);
    let now = s.h.ctx.input(|i| i.time);
    s.h.input_mut().time = Some(now + 1.0);
    notch(&mut s);
    assert!(picture(&s).scale.x < 0.98);
    undo(&mut s);
    assert_eq!(picture(&s).scale, scale, "the first notch stays");
}

#[test]
fn the_geometry_preview_draws_a_text_cues_words_and_names_a_picture_not_read() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    let stage = widget(&s, Role::Image, "The picture on its stage; drag to move it");
    let words = match &cue(&s).kind {
        CueKind::Text { style, .. } => style.text.clone(),
        _ => panic!("a Text cue"),
    };
    // The words themselves fill the stage, not a label naming the cue.
    let big = s
        .drawn_words()
        .into_iter()
        .find(|(t, at, h)| *t == words && stage.contains(*at) && *h > stage.height() / 4.0);
    assert!(big.is_some(), "{:?}", s.drawn_words());

    // A Video cue with no file yet: the stage's own shape, named, as the Mac draws it.
    with_cue(&mut s, "Video", "Geometry");
    let stage = widget(&s, Role::Image, "The picture on its stage; drag to move it");
    let name = openlab_app::cues::label(s.store(), cue(&s)).into_owned();
    let named = s
        .drawn_words()
        .into_iter()
        .any(|(t, at, _)| t == name && stage.contains(at));
    assert!(named, "{name:?} {:?}", s.drawn_words());
}

/// The file's picture drawn in the preview at `preview`: where, and the part of it shown.
fn frame_in(s: &Screen, preview: Rect) -> Option<(Rect, Rect)> {
    use eframe::egui::{Shape, TextureId};
    let shapes = &s.h.output().shapes;
    shapes.iter().find_map(|c| match &c.shape {
        Shape::Mesh(m) if m.texture_id != TextureId::default() => {
            let mut part = Rect::NOTHING;
            m.vertices.iter().for_each(|v| part.extend_with(v.uv));
            preview
                .contains_rect(c.clip_rect)
                .then(|| (m.calc_bounds(), part))
        }
        _ => None,
    })
}

/// A Video cue's picture in its Geometry tab is its file's own, a movie's first frame or the
/// still, placed, cropped and turned as the stage has it; the Fade aimed at it draws the same.
/// A file that goes is drawn as its outline and name again.
#[test]
fn a_video_cues_geometry_preview_draws_its_files_first_frame() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    let (movie, still) = (s.dir.path().join("rain.mov"), s.dir.path().join("moon.png"));
    if let Err(why) = common::make_movie(&host, &movie, "h264", 50, 25) {
        return common::skip(&format!("no test movie here: {why}"));
    }
    let made = std::process::Command::new(&host)
        .args(["--make-test-media", "png"])
        .arg(&still)
        .status();
    assert!(made.unwrap().success());
    s.drop_files(&[movie.clone(), still]);
    s.until("both files read", |s| {
        let read = &s.store().durations;
        read.len() == 2 && read.values().all(|d| d.picture.is_some())
    });
    let named = |s: &Screen, preview: Rect, name: &str| {
        (s.drawn_words().iter()).any(|(t, at, _)| t.contains(name) && preview.contains(*at))
    };
    let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    for (at, name) in [(1, "moon"), (0, "rain")] {
        select(&mut s, &[at]);
        press(&mut s, Role::Tab, "Geometry");
        let preview = widget(&s, Role::Image, strings::STAGE_PREVIEW);
        s.until("its picture", |s| frame_in(s, preview).is_some());
        let (place, part) = frame_in(&s, preview).unwrap();
        assert_eq!(part, whole, "{name}");
        let shape = place.width() / place.height();
        assert!((shape - 1.8).abs() < 0.01, "{name}: 288 by 160, {shape}");
        assert!(!named(&s, preview, name), "a drawn picture is not named");
    }
    let preview = widget(&s, Role::Image, strings::STAGE_PREVIEW);
    choose(&mut s, "Placement", "Custom");
    let before = frame_in(&s, preview).unwrap().0;
    fill(&mut s, "Crop from the left, pixels", "144");
    let (cropped, part) = frame_in(&s, preview).unwrap();
    assert_eq!((part.left(), part.right()), (0.5, 1.0), "its right half");
    assert!((cropped.width() - before.width() / 2.0).abs() < 0.5);

    // The Fade aimed at it shows the same picture at once.
    press(&mut s, Role::Button, "Fade");
    press(&mut s, Role::Tab, "Geometry");
    let preview = widget(&s, Role::Image, strings::FADE_PREVIEW);
    assert!(frame_in(&s, preview).is_some());
    assert!(!named(&s, preview, "rain"));

    std::fs::rename(&movie, movie.with_extension("gone")).unwrap();
    s.until("its outline, named", |s| {
        frame_in(s, preview).is_none() && named(s, preview, "rain")
    });
}

#[test]
fn a_text_cues_words_size_and_alignment_are_typed_and_undone() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    let at = widget(&s, Role::TextInput, "Text cue's text").center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("Act One");
    // Leaving the text sends it: the font button opens the font's name and size.
    press(&mut s, Role::Button, strings::FONT_BUTTON);
    let size = widget(&s, Role::TextInput, strings::FONT_SIZE).center();
    s.click_at(size, PLAIN);
    let style = |s: &Screen| match &cue(s).kind {
        CueKind::Text { style, .. } => (**style).clone(),
        _ => panic!("a Text cue"),
    };
    s.until("the words are in", |s| style(s).text == "Act One");
    fill(&mut s, strings::FONT_SIZE, "2000");
    assert!(s.shows("A font size is from 1 to 1000 pixels."));
    fill(&mut s, strings::FONT_SIZE, "48");
    assert_eq!(style(&s).font_size, 48.0);
    // The four alignments are one segmented control.
    press(&mut s, Role::Tab, "Align right");
    assert_eq!(style(&s).align, openlab_core::TextAlign::Right);
    assert!(ticked(&s, Role::Tab, "Align right"));
    fill(&mut s, strings::TEXT_WIDTH, "600");
    assert_eq!(style(&s).width, Some(600.0));
    // The picture's size beside it follows.
    assert!(s.shows("600\u{d7}"));
    // An auto width shows the field empty, with auto as its hint.
    fill(&mut s, strings::TEXT_WIDTH, "auto");
    assert_eq!(style(&s).width, None);
    assert_eq!(field(&s, strings::TEXT_WIDTH), "");
    undo(&mut s);
    assert_eq!(style(&s).width, Some(600.0));
    // Wider than any picture a stage plays: said in the size's place.
    fill(&mut s, strings::TEXT_WIDTH, "1000000");
    assert!(s.shows(strings::PICTURE_SIZE_INVALID));
    undo(&mut s);
    assert!(!s.shows(strings::PICTURE_SIZE_INVALID));
    // Esc is the panic and ends the typing; the words typed so far stay, as on the Mac.
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("Act Two");
    s.key(PLAIN, Key::Escape);
    s.until("the words are kept", |s| style(s).text == "Act Two");
}

/// A Text cue in a font this computer lacks names it beside the picture's size. The stage host,
/// which draws it, is what says so.
#[test]
fn a_font_this_computer_lacks_is_named_on_the_text_tab() {
    if common::stage_host().is_none() {
        return common::skip("openlab-stage is not built beside the test engine");
    }
    let mut s = Screen::workspace_with_display();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    press(&mut s, Role::Button, strings::FONT_BUTTON);
    fill(&mut s, strings::FONT, "NoSuchFont-Bold");
    let said = strings::font_missing("NoSuchFont-Bold");
    s.until("the font is named", |s| s.shows(&said));
    // Beside the size, clear of the line spacing's controls.
    let spacing = widget(&s, Role::TextInput, strings::LINE_SPACING);
    assert!(s.at(&said).right() < spacing.left());
}

/// The Text tab's bar as the Mac's: the stepper moves the line spacing a tenth, the background
/// well's clear button takes the background away (and is off with none), and the preview zoom
/// changes only what is drawn.
#[test]
fn the_text_bar_steps_the_spacing_clears_the_background_and_zooms_only_the_view() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    let style = |s: &Screen| match &cue(s).kind {
        CueKind::Text { style, .. } => (**style).clone(),
        _ => panic!("a Text cue"),
    };
    assert_eq!(field(&s, strings::LINE_SPACING), "1");
    press(
        &mut s,
        Role::Button,
        &format!("{} +", strings::LINE_SPACING),
    );
    assert!((style(&s).line_spacing - 1.1).abs() < 1e-9);
    assert_eq!(field(&s, strings::LINE_SPACING), "1.1");

    assert!(style(&s).background.is_none());
    let clear =
        s.h.get_by_role_and_label(Role::Button, strings::NO_BACKGROUND);
    assert!(clear.accesskit_node().is_disabled(), "nothing to clear");
    let cue_id = cue(&s).id;
    let key = s.window().key;
    let command = openlab_app::cues::change(cue(&s), |kind| {
        if let CueKind::Text { style, .. } = kind {
            style.background = Some("#336699".to_owned());
        }
    })
    .unwrap();
    s.h.state_mut().client.edit(key, command, None);
    s.settle();
    assert_eq!(style(&s).background.as_deref(), Some("#336699"));
    press(&mut s, Role::Button, strings::NO_BACKGROUND);
    assert!(style(&s).background.is_none());
    assert_eq!(cue(&s).id, cue_id);

    let before = style(&s);
    assert_eq!(popup(&s, strings::TEXT_PREVIEW), "100%");
    choose(&mut s, strings::TEXT_PREVIEW, "200%");
    assert_eq!(popup(&s, strings::TEXT_PREVIEW), "200%");
    assert_eq!(style(&s), before, "a zoom sends nothing");
}

/// An Audio cue's output-format line reads the outputs and rate of the device its patch plays on
/// here, as the Mac's.
#[test]
fn an_audio_cues_output_format_is_its_patchs_device() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Audio", "I/O");
    s.until("the device's outputs and rate", |s| {
        s.advance(0.1);
        s.shows("2 outputs, 48 kHz")
    });
}

/// The stage row's Monitor opens the stage's monitor window and Edit… its editor, as the Mac's;
/// with no stage chosen both are off.
#[test]
fn the_stage_rows_monitor_and_edit_open_the_stages_monitor_and_editor() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Video", "I/O");
    choose(&mut s, "Stage", "No stage");
    for name in [strings::STAGE_MONITOR, strings::EDIT_STAGE] {
        let node = s.h.get_by_role_and_label(Role::Button, name);
        assert!(node.accesskit_node().is_disabled(), "{name} is off");
    }
    undo(&mut s);

    press(&mut s, Role::Button, strings::STAGE_MONITOR);
    // The engine says so in its next video outputs, which wait for its clock.
    s.until("the monitor is open", |s| {
        s.advance(0.5);
        s.store().stages.iter().any(|e| e.monitor)
    });
    press(&mut s, Role::Button, strings::EDIT_STAGE);
    // The editor alone: the settings window stays as it was.
    let title = strings::settings::stage_editor_title("Stage 1");
    s.until("the stage editor", |s| s.shows(&title));
    assert!(!s.window().settings_open);
}

#[test]
fn a_video_cues_clock_stage_and_hold_are_chosen_and_its_trims_kept_in_order() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Video", "I/O");
    // The format's row, with the clock in it, is left out until there is a file.
    assert!(!s.shows(strings::VIDEO_FORMAT));
    let media = |value: Option<&str>| Command::SetCueProperty {
        id: cue(&s).id,
        property: CueProperty::Media {
            value: value.map(openlab_core::MediaRef::new),
        },
    };
    let (gone, none) = (media(Some("gone.mov")), media(None));
    s.edit(gone);
    assert!(s.shows(strings::VIDEO_FORMAT));
    assert_eq!(popup(&s, "Stage"), "Stage 1 (Output 1: no display)");
    choose(&mut s, "Clock", strings::CLOCK_AUDIO);
    let clock = |s: &Screen| match &cue(s).kind {
        CueKind::Video { sound, .. } => sound.clock,
        _ => panic!("a Video cue"),
    };
    assert_eq!(clock(&s), openlab_core::VideoClock::Audio);
    undo(&mut s);
    assert_eq!(clock(&s), openlab_core::VideoClock::Video);
    s.edit(none);

    press(&mut s, Role::Tab, "Timing & Loops");
    assert!(s.shows("No file"));
    // With no file only the end trim bounds the start.
    fill(&mut s, "Start time", "1");
    assert_eq!(timing(&s).start, 1.0);
    fill(&mut s, "End time", "1.02");
    assert!(s.shows("The start must be at least 0.05 s before the end."));
    assert_eq!(timing(&s).end, None);
    press(&mut s, Role::CheckBox, strings::HOLD_AT_END);
    assert_eq!(timing(&s).hold, Some(true));
    press(&mut s, Role::Tab, "Geometry");
    choose(&mut s, "Style", "Stretch");
    assert_eq!(picture(&s).fill_style, openlab_core::FillStyle::Stretch);
}

#[test]
fn a_fade_takes_its_targets_picture_and_moves_only_what_is_ticked() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    choose(&mut s, "Placement", "Custom");
    fill(&mut s, "Position across, pixels", "200");
    press(&mut s, Role::Button, "Fade");
    s.settle();
    // Aimed at a cue with a picture and no sound: no levels, a Geometry tab.
    assert!(s.h.query_by_role_and_label(Role::Tab, "Levels").is_none());
    press(&mut s, Role::Tab, "Geometry");
    let values = |s: &Screen| match &cue(s).kind {
        CueKind::Fade { geometry, .. } => **geometry,
        _ => panic!("not a fade"),
    };
    press(&mut s, Role::Button, "Take Geometry from Target");
    assert_eq!(values(&s).translation.x, 200.0);
    assert_eq!(field(&s, "Position across, pixels"), "200");
    press(&mut s, Role::CheckBox, "Fade the opacity");
    fill(&mut s, "Opacity, percent", "40");
    let now = values(&s);
    assert!(now.fade_opacity && !now.fade_translation);
    assert_eq!(now.opacity, 0.4);
    let from = widget(&s, Role::TextInput, "Opacity, percent").center();
    s.drag(from, from + egui::vec2(0.0, 10.0));
    assert_eq!(values(&s).opacity, 0.3);
    // A single-axis turn takes more than a whole turn.
    choose(&mut s, "How the rotation turns the picture", "Turn about Z");
    fill(&mut s, "Degrees to turn about the axis", "720");
    assert_eq!(values(&s).rotation, 720.0);
    undo(&mut s);
    assert_eq!(values(&s).rotation, 0.0);
    press(&mut s, Role::Button, "Reset the position");
    assert_eq!(values(&s).translation.x, 0.0);
    // The lock ties the two scales from now on; closing it changes neither.
    let locked = values(&s).scale_locked;
    if locked {
        press(&mut s, Role::Button, strings::SCALE_LOCK);
    }
    fill(&mut s, "Scale up", "2");
    press(&mut s, Role::Button, strings::SCALE_LOCK);
    let now = values(&s);
    assert!(now.scale_locked);
    assert_eq!((now.scale.x, now.scale.y), (1.0, 2.0));
}

/// A destination the workspace no longer has is said, and chosen, in the pop-up, not left blank
/// (InspectorNetwork.swift, `renderNetwork`).
#[test]
fn a_network_cues_deleted_destination_is_named() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Network", "Settings");
    let id = s.store().workspace().network_patches[0].id;
    s.edit(Command::RemoveNetworkPatch {
        id,
        even_if_used: true,
    });
    assert_eq!(popup(&s, strings::DESTINATION), strings::DESTINATION_GONE);
    choose(&mut s, strings::DESTINATION, strings::DESTINATION_NONE);
    assert_eq!(popup(&s, strings::DESTINATION), strings::DESTINATION_NONE);
}

/// In Show Mode a popped-out inspector still opens a cue's stage and its monitor, which change no
/// cue; the stage itself is locked (InspectorIO.swift, `renderStageRow`).
#[test]
fn the_stage_can_be_watched_in_show_mode() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Video", "I/O");
    press(&mut s, Role::Button, strings::POP_OUT);
    s.menu(strings::menu::VIEW, strings::menu::SHOW_MODE);
    s.until("Show Mode", |s| s.store().document.show_mode);
    assert!(!enabled(&s, Role::ComboBox, strings::STAGE));
    assert!(enabled(&s, Role::Button, strings::STAGE_MONITOR));
    assert!(enabled(&s, Role::Button, strings::EDIT_STAGE));
}

/// A Fade on a Text cue, its Geometry tab's Path chosen.
fn path_fade(s: &mut Screen) {
    with_cue(s, "Text", "Geometry");
    choose(s, "Placement", "Custom");
    press(s, Role::Button, "Fade");
    press(s, Role::Tab, "Geometry");
    press(s, Role::Tab, strings::FADE_ALONG_PATH);
}

/// The selected Fade's path, as the engine has it.
fn path(s: &Screen) -> FadePath {
    match &cue(s).kind {
        CueKind::Fade { path, .. } => (**path).clone(),
        _ => panic!("not a fade"),
    }
}

/// A place on the path's canvas, by shares of its width and height.
fn on_canvas(s: &Screen, x: f32, y: f32) -> egui::Pos2 {
    let canvas = widget(s, Role::Image, strings::PATH_CANVAS);
    canvas.min + canvas.size() * egui::vec2(x, y)
}

fn click_canvas(s: &mut Screen, (x, y): (f32, f32), modifiers: Modifiers) {
    let at = on_canvas(s, x, y);
    s.click_at(at, modifiers);
    s.settle();
}

fn drag_canvas(s: &mut Screen, from: (f32, f32), to: (f32, f32)) {
    let (from, to) = (on_canvas(s, from.0, from.1), on_canvas(s, to.0, to.1));
    s.drag(from, to);
}

/// Three points drawn and the select tool taken again; the last is chosen.
const THREE: [(f32, f32); 3] = [(0.35, 0.3), (0.65, 0.25), (0.5, 0.7)];

fn draw_three(s: &mut Screen) {
    press(s, Role::Button, strings::PATH_DRAW);
    for at in THREE {
        click_canvas(s, at, PLAIN);
    }
    press(s, Role::Button, strings::PATH_SELECT);
}

/// Where these words are drawn.
fn drawn_at(s: &Screen, words: &str) -> Rect {
    let drawn = s.drawn();
    let at = drawn.iter().find(|(w, _)| w == words);
    at.unwrap_or_else(|| panic!("{words} is not drawn")).1
}

fn chosen_points(s: &Screen) -> Option<(String, String)> {
    s.h.query_by_role_and_label(Role::TextInput, strings::PATH_POINT_X)?;
    Some((
        field(s, strings::PATH_POINT_X),
        field(s, strings::PATH_POINT_Y),
    ))
}

fn enabled(s: &Screen, role: Role, name: &str) -> bool {
    let node = s.h.get_by_role_and_label(role, name);
    !node.accesskit_node().is_disabled()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.11
}

/// Path puts the canvas and the path's settings where the values were and turns off the Curve and
/// Levels tabs, which a path does not follow; Curve brings all of it back as it was.
#[test]
fn the_curve_and_path_switch_changes_the_geometry_tab_and_back() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Geometry");
    press(&mut s, Role::Button, "Fade");
    press(&mut s, Role::Tab, "Geometry");
    press(&mut s, Role::CheckBox, "Fade the opacity");
    fill(&mut s, "Opacity, percent", "40");
    assert!(enabled(&s, Role::Tab, "Curve"));

    press(&mut s, Role::Tab, strings::FADE_ALONG_PATH);
    assert!(path(&s).on);
    assert!(s.h.query_by_label("Opacity, percent").is_none());
    widget(&s, Role::Image, strings::PATH_CANVAS);
    assert_eq!(popup(&s, strings::PATH_MOVES), "Position");
    assert_eq!(field(&s, strings::PATH_WIDTH), "1920");
    assert_eq!(field(&s, strings::PATH_HEIGHT), "1080");
    for kept in [strings::STOP_TARGET, strings::PREVIEW] {
        assert!(s.shows(kept), "{kept}");
    }
    assert!(!enabled(&s, Role::Tab, "Curve"));
    press(&mut s, Role::Tab, "Curve");
    widget(&s, Role::Image, strings::PATH_CANVAS);
    fill(&mut s, strings::DURATION, "3");
    assert_eq!(field(&s, strings::DURATION), "00:03.000");

    press(&mut s, Role::Tab, strings::FADE_ALONG_CURVE);
    assert!(!path(&s).on);
    assert_eq!(field(&s, "Opacity, percent"), "40");
    assert!(enabled(&s, Role::Tab, "Curve"));
    undo(&mut s);
    assert!(path(&s).on);
    widget(&s, Role::Image, strings::PATH_CANVAS);
}

/// At the least window and a wide one, in light and dark, the tools, the pop-up of the axes and
/// the help button stand on the canvas clear of the box, and the canvas between the columns.
#[test]
fn the_paths_tools_stand_beside_the_box_at_every_size() {
    for size in [MIN_SIZE, egui::vec2(1760.0, 900.0)] {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let look = Look {
                size: size.into(),
                theme,
                pictures: false,
                scale: 1.0,
            };
            let mut s = Screen::with(look, tempfile::tempdir().unwrap());
            s.click("New Workspace");
            s.until("the workspace", |s| !s.h.state().windows().is_empty());
            path_fade(&mut s);
            let canvas = widget(&s, Role::Image, strings::PATH_CANVAS);
            let corner = drawn_at(&s, "(960.0, 540.0)");
            let other = drawn_at(&s, "(-960.0, -540.0)");
            assert!(canvas.contains_rect(corner) && canvas.contains_rect(other));
            for tool in [
                strings::PATH_SELECT,
                strings::PATH_DRAW,
                strings::PATH_CIRCLE,
                strings::PATH_FLIP_VERTICAL,
                strings::PATH_FLIP_HORIZONTAL,
                strings::PATH_TURN,
                strings::PATH_REVERSE,
                strings::PATH_HELP,
            ] {
                let at = widget(&s, Role::Button, tool);
                assert!(canvas.contains_rect(at), "{tool} at {size}: {at}");
                assert!(at.right() < other.left(), "{tool} at {size}");
            }
            let origin = widget(&s, Role::ComboBox, strings::PATH_ORIGIN);
            assert!(origin.bottom() < corner.top(), "at {size}");
            assert!(canvas.contains_rect(origin));
            let width = widget(&s, Role::TextInput, strings::PATH_WIDTH);
            assert!(width.left() > canvas.right() && width.right() < size.x);
        }
    }
}

/// A new Fade's path has no points: the Fade cannot run until it has two, there is no merge to
/// show, and the tools that change points are off.
#[test]
fn a_new_path_is_empty_and_the_fade_broken_until_it_has_two_points() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    let broken = |s: &Screen| {
        let problems = s.store().problems(cue(s).id);
        problems.contains(&WireProblem::PathTooShort)
    };
    s.until("the path said to be empty", |s| broken(s));
    assert_eq!(field(&s, strings::PATH_MERGE), strings::PATH_NO_MERGE);
    for off in [strings::PATH_TURN, strings::PATH_REVERSE] {
        assert!(!enabled(&s, Role::Button, off), "{off}");
    }
    press(&mut s, Role::Button, strings::PATH_DRAW);
    click_canvas(&mut s, THREE[0], PLAIN);
    assert!(enabled(&s, Role::Button, strings::PATH_TURN));
    assert_eq!(field(&s, strings::PATH_MERGE), strings::PATH_NO_MERGE);
    click_canvas(&mut s, THREE[1], PLAIN);
    s.until("the path can be followed", |s| !broken(s));
    assert_eq!(field(&s, strings::PATH_MERGE), "0");
}

/// Points are drawn at the end, a double click ends the drawing, Alt-click puts one in on the
/// path; they are chosen by a click and a box, dragged, typed, stepped, nudged and deleted.
#[test]
fn a_paths_points_are_drawn_and_edited() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    press(&mut s, Role::Button, strings::PATH_DRAW);
    for at in &THREE[..2] {
        click_canvas(&mut s, *at, PLAIN);
    }
    let end = on_canvas(&s, THREE[2].0, THREE[2].1);
    s.double_click_at(end);
    s.settle();
    let drawn = path(&s).points;
    assert_eq!(drawn.len(), 3, "the second click of the pair adds none");
    assert!(drawn[0].x < 0.0 && drawn[0].y > 0.0 && drawn[1].x > 0.0);
    assert!(drawn[2].y < 0.0);
    // A press on a tool is not one on the canvas under it.
    press(&mut s, Role::Button, strings::PATH_DRAW);
    press(&mut s, Role::Button, strings::PATH_SELECT);
    assert_eq!(path(&s).points, drawn);
    // The select tool is taken: a click on nothing adds none and leaves none chosen.
    assert!(ticked(&s, Role::Button, strings::PATH_SELECT));
    assert!(chosen_points(&s).is_some());
    click_canvas(&mut s, (0.9, 0.5), PLAIN);
    assert_eq!(chosen_points(&s), None);
    assert_eq!(path(&s).points, drawn);

    press(&mut s, Role::Button, strings::PATH_DRAW);
    click_canvas(&mut s, (0.5, 0.29), Modifiers::ALT);
    let more = path(&s).points;
    assert_eq!(more.len(), 4);
    let (a, b, new) = (more[0], more[2], more[1]);
    assert_eq!((a, b), (drawn[0], drawn[1]), "put in between the two");
    let along = (new.x - a.x) / (b.x - a.x);
    assert!(
        near(a.y + (b.y - a.y) * along, new.y),
        "on the line: {new:?}"
    );
    undo(&mut s);
    assert_eq!(path(&s).points, drawn);

    press(&mut s, Role::Button, strings::PATH_SELECT);
    drag_canvas(&mut s, THREE[1], (THREE[1].0, 0.5));
    let moved = path(&s).points;
    assert!(near(moved[1].x, drawn[1].x) && moved[1].y < drawn[1].y);
    assert_eq!((moved[0], moved[2]), (drawn[0], drawn[2]));
    fill(&mut s, strings::PATH_POINT_X, "123.5");
    assert_eq!(path(&s).points[1].x, 123.5);
    fill(&mut s, strings::PATH_POINT_X, "far");
    assert_eq!(path(&s).points[1].x, 123.5);
    assert!(s.shows(strings::PATH_BAD_POINT));

    // A box round the first two; what they do not share reads mixed, and typing sets both.
    drag_canvas(&mut s, (0.25, 0.1), (0.62, 0.6));
    let mixed = strings::PATH_MIXED.to_owned();
    assert_eq!(chosen_points(&s), Some((mixed.clone(), mixed)));
    fill(&mut s, strings::PATH_POINT_Y, "-40");
    let set = path(&s).points;
    assert_eq!((set[0].y, set[1].y, set[2]), (-40.0, -40.0, drawn[2]));

    // The keys, which the canvas has after a press in it.
    click_canvas(&mut s, (0.9, 0.5), PLAIN);
    s.key(PLAIN, Key::ArrowRight);
    s.key(PLAIN, Key::ArrowRight);
    assert_eq!(field(&s, strings::PATH_POINT_X), "123.5");
    s.key(PLAIN, Key::ArrowUp);
    s.key(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowLeft);
    let nudged = path(&s).points[1];
    assert_eq!((nudged.x, nudged.y), (113.5, -39.0));
    s.key(PLAIN, Key::Delete);
    assert_eq!(path(&s).points, [set[0], set[2]]);
    s.key(CONTROL, Key::A);
    s.key(PLAIN, Key::Backspace);
    assert!(path(&s).points.is_empty());
    assert_eq!(s.row_names().len(), 2, "no cue is deleted");
    undo(&mut s);
    assert_eq!(path(&s).points, [set[0], set[2]]);
}

/// The circle tool draws a closed ring; the flips, the quarter turn, with Alt the other way, and
/// the reverse change the chosen points, or all while none is; help tells of them.
#[test]
fn a_paths_shape_tools_draw_a_ring_and_change_the_points() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    click_canvas(&mut s, (0.9, 0.5), PLAIN);
    let drawn = path(&s).points;
    let middle = |of: &[Pair]| {
        let (least, most) = openlab_app::fade_path::bounds(of.iter().copied()).unwrap();
        ((least.x + most.x) / 2.0, (least.y + most.y) / 2.0)
    };
    let (x, y) = middle(&drawn);
    press(&mut s, Role::Button, strings::PATH_FLIP_VERTICAL);
    for (now, was) in path(&s).points.iter().zip(&drawn) {
        assert!(near(now.y, 2.0 * y - was.y) && now.x == was.x);
    }
    press(&mut s, Role::Button, strings::PATH_FLIP_VERTICAL);
    press(&mut s, Role::Button, strings::PATH_FLIP_HORIZONTAL);
    assert!(near(path(&s).points[0].x, 2.0 * x - drawn[0].x));
    press(&mut s, Role::Button, strings::PATH_FLIP_HORIZONTAL);
    press(&mut s, Role::Button, strings::PATH_TURN);
    let turned = path(&s).points[0];
    assert!(near(turned.x, x + drawn[0].y - y) && near(turned.y, y - drawn[0].x + x));
    let turn = widget(&s, Role::Button, strings::PATH_TURN).center();
    s.click_at(turn, Modifiers::ALT);
    s.settle();
    for (now, was) in path(&s).points.iter().zip(&drawn) {
        assert!(near(now.x, was.x) && near(now.y, was.y), "{now:?} {was:?}");
    }
    let before = path(&s).points;
    press(&mut s, Role::Button, strings::PATH_REVERSE);
    let back: Vec<Pair> = before.iter().rev().copied().collect();
    assert_eq!(path(&s).points, back);

    press(&mut s, Role::Button, strings::PATH_CIRCLE);
    drag_canvas(&mut s, (0.45, 0.5), (0.6, 0.5));
    let ring = path(&s).points;
    assert_eq!(ring.len(), 25);
    assert_eq!(ring.first(), ring.last());
    undo(&mut s);
    assert_eq!(path(&s).points, back, "one undo step");

    press(&mut s, Role::Button, strings::PATH_HELP);
    assert!(s.shows(strings::PATH_HELP_TITLE));
    click_canvas(&mut s, (0.9, 0.5), PLAIN);
    assert!(!s.shows(strings::PATH_HELP_TITLE));
}

/// The canvas's size and where its axes cross change the box and no point; a number out of range
/// is refused; the zoom changes only the view; the reset takes every point.
#[test]
fn a_paths_canvas_is_sized_zoomed_and_reset() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    let points = path(&s).points;
    fill(&mut s, strings::PATH_WIDTH, "2000");
    fill(&mut s, strings::PATH_HEIGHT, "1000");
    drawn_at(&s, "(1000.0, 500.0)");
    choose(&mut s, strings::PATH_ORIGIN, "Top left");
    drawn_at(&s, "(2000.0, 0.0)");
    drawn_at(&s, "(0.0, -1000.0)");
    assert_eq!(path(&s).points, points);
    fill(&mut s, strings::PATH_WIDTH, "0");
    assert_eq!(field(&s, strings::PATH_WIDTH), "2000");
    assert!(s.shows(strings::PATH_BAD_SIZE));
    fill(&mut s, strings::PATH_MERGE, "250");
    assert_eq!(field(&s, strings::PATH_MERGE), "0");
    fill(&mut s, strings::PATH_MERGE, "25");
    assert_eq!(path(&s).merge, 0.25);
    press(&mut s, Role::CheckBox, strings::PATH_SMOOTH);
    press(&mut s, Role::CheckBox, strings::PATH_LOOP);
    let now = path(&s);
    assert!(now.smooth && now.looped);

    choose(&mut s, strings::PATH_ORIGIN, "Centre");
    let tall =
        |s: &Screen| drawn_at(s, "(-1000.0, -500.0)").top() - drawn_at(s, "(1000.0, 500.0)").top();
    let fitted = tall(&s);
    press(&mut s, Role::Button, strings::PATH_ZOOM_OUT);
    assert!(tall(&s) < fitted * 0.85);
    press(&mut s, Role::Button, strings::PATH_ZOOM_IN);
    assert!((tall(&s) - fitted).abs() < 1.0);
    // A notch of the wheel with Alt held zooms a little, as the Mac's.
    let over = on_canvas(&s, 0.5, 0.5);
    s.h.event(egui::Event::PointerMoved(over));
    s.h.event_modifiers(
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::ALT,
        },
        Modifiers::ALT,
    );
    s.settle();
    let grown = tall(&s) / fitted;
    assert!((1.01..1.04).contains(&grown), "{grown}");
    assert_eq!(path(&s).points, points);
    press(&mut s, Role::Button, strings::PATH_RESET);
    assert!(path(&s).points.is_empty());
    assert_eq!(field(&s, strings::PATH_MERGE), strings::PATH_NO_MERGE);
    undo(&mut s);
    assert_eq!(path(&s).points, points);
}

/// The two axes are each put on a value, and Position puts both back.
#[test]
fn a_paths_axes_are_chosen_one_by_one() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    assert!(s.h.query_by_label(strings::PATH_X_AXIS).is_none());
    choose(&mut s, strings::PATH_MOVES, "Chosen values");
    assert_eq!(popup(&s, strings::PATH_X_AXIS), "Position x");
    choose(&mut s, strings::PATH_X_AXIS, "Scale x");
    choose(&mut s, strings::PATH_Y_AXIS, "Scale y");
    assert_eq!(
        (path(&s).x, path(&s).y),
        (PathAxis::ScaleX, PathAxis::ScaleY)
    );
    // Another cue and back: still chosen one by one, as its axes are not both of the position.
    select(&mut s, &[0]);
    select(&mut s, &[1]);
    assert_eq!(popup(&s, strings::PATH_MOVES), "Chosen values");
    choose(&mut s, strings::PATH_MOVES, "Position");
    let position = (PathAxis::TranslationX, PathAxis::TranslationY);
    assert_eq!((path(&s).x, path(&s).y), position);
    assert!(s.h.query_by_label(strings::PATH_X_AXIS).is_none());
    choose(&mut s, strings::PATH_MOVES, "Nothing");
    assert_eq!((path(&s).x, path(&s).y), (PathAxis::None, PathAxis::None));
}

/// Each drag of a point is one undo step, however many moves it made.
#[test]
fn two_drags_of_a_paths_points_are_two_undo_steps() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    let drawn = path(&s).points;
    drag_canvas(&mut s, THREE[0], (0.4, 0.5));
    let first = path(&s).points;
    drag_canvas(&mut s, (0.4, 0.5), (0.3, 0.6));
    let second = path(&s).points;
    assert!(first != drawn && second != first);
    undo(&mut s);
    assert_eq!(path(&s).points, first);
    undo(&mut s);
    assert_eq!(path(&s).points, drawn);
    s.key(CONTROL | Modifiers::SHIFT, Key::Z);
    assert_eq!(path(&s).points, first);
}

/// Each edit of the points sends all of them: made before the engine has answered the one before,
/// it keeps that one, and the canvas shows both.
#[test]
#[cfg_attr(windows, ignore = "stopping the engine's process needs Unix signals")]
fn points_drawn_before_the_engine_answers_are_all_kept() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    press(&mut s, Role::Button, strings::PATH_DRAW);
    let places = THREE.map(|(x, y)| on_canvas(&s, x, y));
    let paused = s.pause_engine();
    for at in places {
        s.click_at(at, PLAIN);
    }
    s.key_unanswered(PLAIN, Key::ArrowUp);
    assert!(
        path(&s).points.is_empty(),
        "the engine has answered nothing"
    );
    assert!(chosen_points(&s).is_some(), "the last is drawn and chosen");
    drop(paused);
    s.settle();
    s.until("every point is in", |s| path(s).points.len() == 3);
    let shown = chosen_points(&s).unwrap().1;
    assert_eq!(shown, format!("{:.1}", path(&s).points[2].y));
}

/// A point at a far value is kept; one more than a path may hold is refused in words, at the end
/// and on the path.
#[test]
fn a_path_holds_its_most_points_and_no_more() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    fill(&mut s, strings::PATH_POINT_X, "100000");
    assert_eq!(path(&s).points[2].x, 100_000.0);
    fill(&mut s, strings::PATH_POINT_X, "10000001");
    assert_eq!(path(&s).points[2].x, 100_000.0);

    let full: Vec<Pair> = (0..MAX_PATH_POINTS)
        .map(|i| Pair {
            x: i as f64 - 500.0,
            y: 0.0,
        })
        .collect();
    let command = openlab_app::cues::change(cue(&s), |kind| {
        if let CueKind::Fade { path, .. } = kind {
            path.points.clone_from(&full);
        }
    });
    s.edit(command.unwrap());
    press(&mut s, Role::Button, strings::PATH_DRAW);
    for modifiers in [PLAIN, Modifiers::ALT] {
        click_canvas(&mut s, (0.8, 0.8), modifiers);
        assert_eq!(path(&s).points, full);
        assert!(s.shows(strings::PATH_TOO_MANY));
    }
}

/// In Show Mode the popped-out inspector still draws the path, and nothing on it can be changed.
#[test]
fn a_path_is_drawn_and_locked_in_show_mode() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    // With the draw tool in hand, which a press on the canvas would add a point with.
    press(&mut s, Role::Button, strings::PATH_DRAW);
    press(&mut s, Role::Button, strings::POP_OUT);
    let before = path(&s);
    s.menu(strings::menu::VIEW, strings::menu::SHOW_MODE);
    s.until("Show Mode", |s| s.store().document.show_mode);
    for tool in [
        strings::PATH_SELECT,
        strings::PATH_DRAW,
        strings::PATH_TURN,
        strings::PATH_RESET,
        strings::PATH_ZOOM_IN,
    ] {
        assert!(!enabled(&s, Role::Button, tool), "{tool}");
    }
    for role_name in [
        (Role::ComboBox, strings::PATH_MOVES),
        (Role::ComboBox, strings::PATH_ORIGIN),
        (Role::TextInput, strings::PATH_WIDTH),
        (Role::TextInput, strings::PATH_POINT_X),
        (Role::CheckBox, strings::PATH_SMOOTH),
        (Role::Tab, strings::FADE_ALONG_CURVE),
    ] {
        assert!(!enabled(&s, role_name.0, role_name.1), "{role_name:?}");
    }
    click_canvas(&mut s, (0.8, 0.6), PLAIN);
    press(&mut s, Role::Tab, strings::FADE_ALONG_CURVE);
    s.key(PLAIN, Key::Delete);
    assert_eq!(path(&s), before);
    drawn_at(&s, "(960.0, 540.0)");
    s.menu(strings::menu::VIEW, strings::menu::EDIT_MODE);
    s.until("Edit Mode", |s| !s.store().document.show_mode);
    click_canvas(&mut s, (0.8, 0.6), PLAIN);
    assert_eq!(path(&s).points.len(), 4);
}

/// GO on a Fade with a path: it runs its duration and goes on while a point is moved, repeats
/// while Repeat is ticked, and stops its target when done where that is ticked.
#[test]
fn a_fade_runs_its_path_repeats_it_and_stops_its_target_when_done() {
    if common::stage_host().is_none() {
        return common::skip("openlab-stage is not built beside the test engine");
    }
    let mut s = Screen::workspace_with_display();
    path_fade(&mut s);
    draw_three(&mut s);
    fill(&mut s, strings::DURATION, "2");
    let ids: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    let live = |s: &Screen, at: usize| s.store().state(ids[at]).state != WireCueState::Idle;
    let run = |s: &mut Screen, at: usize| {
        select(s, &[at]);
        s.key(PLAIN, Key::Space);
        s.until("it runs", |s| live(s, at));
    };
    run(&mut s, 0);
    run(&mut s, 1);
    s.advance(1.0);
    select(&mut s, &[1]);
    let drawn = path(&s).points;
    drag_canvas(&mut s, THREE[2], (0.6, 0.6));
    assert_ne!(path(&s).points, drawn);
    assert!(live(&s, 1), "an edit leaves the run alone");
    s.advance(1.5);
    s.until("the fade is done", |s| !live(s, 1));
    assert!(live(&s, 0));

    press(&mut s, Role::CheckBox, strings::PATH_LOOP);
    run(&mut s, 1);
    s.advance(5.0);
    assert!(live(&s, 1), "it goes round until it is stopped");
    // The panic, twice: all stops at once.
    s.key(PLAIN, Key::Escape);
    s.key(PLAIN, Key::Escape);
    s.until("all is stopped", |s| !live(s, 0) && !live(s, 1));

    select(&mut s, &[1]);
    press(&mut s, Role::CheckBox, strings::PATH_LOOP);
    press(&mut s, Role::CheckBox, strings::STOP_TARGET);
    run(&mut s, 0);
    run(&mut s, 1);
    s.advance(2.5);
    s.until("both are done", |s| !live(s, 0) && !live(s, 1));
}

/// A still on the stage in custom placement and a Fade of 2 seconds aimed at it, on its path. The
/// still shows 288 by 160 pixels, a colour in each quarter.
fn fade_of_a_still(s: &mut Screen, host: &std::path::Path) {
    let still = s.dir.path().join("moon.png");
    let made = std::process::Command::new(host)
        .args(["--make-test-media", "png"])
        .arg(&still)
        .status();
    assert!(made.unwrap().success());
    s.drop_files(&[still]);
    s.until("the still is read", |s| {
        s.store().durations.values().any(|d| d.picture.is_some())
    });
    select(s, &[0]);
    press(s, Role::Tab, "Geometry");
    choose(s, "Placement", "Custom");
    press(s, Role::Button, "Fade");
    press(s, Role::Tab, "Geometry");
    press(s, Role::Tab, strings::FADE_ALONG_PATH);
    fill(s, strings::DURATION, "2");
}

/// Starts the cue in the row `at` and lets `seconds` of the device's time pass.
fn start(s: &mut Screen, at: usize, seconds: f64) {
    let id = s.window().rows.all().iter().map(|r| r.cue).nth(at).unwrap();
    select(s, &[at]);
    s.key(PLAIN, Key::Space);
    s.until("it runs", |s| {
        s.store().state(id).state != WireCueState::Idle
    });
    s.advance(seconds);
}

/// The still stands with its middle at `x`, `y` from the stage's (y up) on display V1.
fn still_stands_at(s: &mut Screen, (x, y): (f64, f64)) {
    // The middle of the red quarter, of the yellow one, and just past the right edge.
    let points = [(-72.0, 32.0), (72.0, -48.0), (164.0, 0.0)]
        .map(|(across, up)| {
            [
                ((960.0 + x + across) / 1920.0) as f32,
                ((540.0 - y - up) / 1080.0) as f32,
            ]
        })
        .to_vec();
    let body = s
        .request(openlab_core::protocol::Request::DisplayProbe {
            display: "V1".into(),
            points,
        })
        .unwrap();
    let Some(openlab_core::protocol::ResultData::StageProbe { colours, .. }) = body.data else {
        panic!("no colours");
    };
    for (got, want) in colours.iter().zip([[255, 0, 0], [255, 255, 0], [0, 0, 0]]) {
        let near = got
            .iter()
            .zip(want)
            .all(|(g, w): (&u8, u8)| g.abs_diff(w) <= 24);
        assert!(near, "at {x}, {y}: {colours:?}");
    }
}

/// Two points inside the stage.
const LINE: [(f32, f32); 2] = [(0.45, 0.35), (0.55, 0.65)];

fn draw_line(s: &mut Screen) -> [(f64, f64); 2] {
    press(s, Role::Button, strings::PATH_DRAW);
    for at in LINE {
        click_canvas(s, at, PLAIN);
    }
    press(s, Role::Button, strings::PATH_SELECT);
    let points = path(s).points;
    assert_eq!(points.len(), 2);
    let ends = [&points[0], &points[1]].map(|p| (p.x, p.y));
    let ((ax, ay), (bx, by)) = (ends[0], ends[1]);
    assert!(
        (bx - ax).hypot(by - ay) > 300.0,
        "far enough apart: {ends:?}"
    );
    ends
}

/// A Fade puts its target's picture on its path and takes it along: at its start, half way
/// after half its duration, and left at its end. A relative one adds the path to where the
/// picture is.
#[test]
fn a_fade_takes_the_picture_along_its_path_absolute_and_relative() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    fade_of_a_still(&mut s, &host);
    let [from, to] = draw_line(&mut s);
    let half = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
    start(&mut s, 0, 0.5);
    still_stands_at(&mut s, (0.0, 0.0));
    start(&mut s, 1, 0.02);
    still_stands_at(&mut s, from);
    s.advance(0.98);
    still_stands_at(&mut s, half);
    s.advance(1.5);
    still_stands_at(&mut s, to);
    s.key(PLAIN, Key::Escape);
    s.key(PLAIN, Key::Escape);
    s.advance(0.5);

    // From where the picture is put now.
    select(&mut s, &[0]);
    fill(&mut s, "Position across, pixels", "250");
    fill(&mut s, "Position up, pixels", "-100");
    select(&mut s, &[1]);
    choose(&mut s, strings::FADE_MODE, "Relative");
    let moved = |(x, y): (f64, f64)| (x + 250.0, y - 100.0);
    start(&mut s, 0, 0.5);
    still_stands_at(&mut s, (250.0, -100.0));
    start(&mut s, 1, 1.0);
    still_stands_at(&mut s, moved(half));
    s.advance(1.5);
    still_stands_at(&mut s, moved(to));
}

/// A path changed while its Fade runs leaves that run alone and is what the next run follows.
#[test]
fn a_path_edited_during_a_run_is_followed_by_the_next() {
    let Some(host) = common::stage_host() else {
        return common::skip("openlab-stage is not built beside the test engine");
    };
    let mut s = Screen::workspace_with_display();
    fade_of_a_still(&mut s, &host);
    let [_, to] = draw_line(&mut s);
    start(&mut s, 0, 0.5);
    start(&mut s, 1, 1.0);
    select(&mut s, &[1]);
    drag_canvas(&mut s, LINE[1], (0.45, 0.65));
    s.settle();
    let end = path(&s).points[1];
    assert!((end.x - to.0).abs() > 200.0, "moved: {end:?} from {to:?}");
    s.advance(1.5);
    still_stands_at(&mut s, to);
    start(&mut s, 1, 2.5);
    still_stands_at(&mut s, (end.x, end.y));
}

/// A path saved with its show comes back whole: its points, canvas and settings, drawn the same.
#[test]
fn a_path_survives_save_and_reopen() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    fill(&mut s, strings::PATH_WIDTH, "2000");
    fill(&mut s, strings::PATH_MERGE, "25");
    choose(&mut s, strings::PATH_ORIGIN, "Top left");
    press(&mut s, Role::CheckBox, strings::PATH_SMOOTH);
    press(&mut s, Role::CheckBox, strings::PATH_LOOP);
    let kept = path(&s);
    assert!(kept.on && kept.smooth && kept.looped);
    let file = s.dir.path().join("path.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CONTROL, Key::S);
    s.until("saved", |s| {
        s.store().document.path.is_some() && !s.store().document.dirty
    });
    s.key(CONTROL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    s.hand_over(vec![file]);
    s.until("open again", |s| !s.h.state().windows().is_empty());
    s.settle();
    select(&mut s, &[1]);
    press(&mut s, Role::Tab, "Geometry");
    assert_eq!(path(&s), kept);
    assert_eq!(field(&s, strings::PATH_MERGE), "25");
    assert!(ticked(&s, Role::CheckBox, strings::PATH_LOOP));
    drawn_at(&s, "(2000.0, 0.0)");
}

/// A click in a point's own field while it is typed in places the caret there: what is typed is
/// neither stored nor refused before the typing ends.
#[test]
fn a_click_in_a_points_field_leaves_its_typing_be() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    draw_three(&mut s);
    click_canvas(&mut s, THREE[2], PLAIN);
    let before = path(&s);
    let at = widget(&s, Role::TextInput, strings::PATH_POINT_X).center();
    for typed in ["-", "55"] {
        s.click_at(at, PLAIN);
        s.key(CONTROL, Key::A);
        s.type_text(typed);
        s.click_at(at, PLAIN);
        s.settle();
        assert_eq!(field(&s, strings::PATH_POINT_X), typed);
        assert_eq!(path(&s), before, "{typed} is still being typed");
        assert!(!s.shows(strings::NOT_A_NUMBER));
    }
    s.key(PLAIN, Key::End);
    s.type_text("9");
    s.key(PLAIN, Key::Enter);
    s.settle();
    assert_eq!(path(&s).points[2].x, 559.0);
    // A press on the canvas ends the typing: the value is the points' chosen until then.
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text("60");
    click_canvas(&mut s, THREE[0], PLAIN);
    let points = path(&s).points;
    assert_eq!(points[2].x, 60.0);
    assert_eq!(points[0], before.points[0]);
}

/// With its target deleted a Fade still shows its path, to be edited.
#[test]
fn a_path_is_edited_with_no_target() {
    let mut s = Screen::workspace();
    path_fade(&mut s);
    select(&mut s, &[0]);
    s.key(PLAIN, Key::Delete);
    s.until("the target gone", |s| s.row_names().len() == 1);
    select(&mut s, &[0]);
    press(&mut s, Role::Tab, "Geometry");
    draw_three(&mut s);
    assert_eq!(path(&s).points.len(), 3);
}

/// An unnamed Fade is named after the cue it is aimed at; aimed at a patch, it has no name of
/// that cue's, which it would not fade. With its target deleted it has every tab a Fade can have.
#[test]
fn a_fades_name_and_tabs_follow_what_it_is_aimed_at() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    let shown = |s: &Screen| openlab_app::cues::name(s.store(), cue(s)).into_owned();
    assert!(shown(&s).contains("tone"), "{}", shown(&s));
    let has = |s: &Screen, tab: &str| s.h.query_by_role_and_label(Role::Tab, tab).is_some();
    assert!(!has(&s, "Geometry"), "aimed at a sound");
    choose(&mut s, "Target type", "Patch");
    assert_eq!(cue(&s).kind.target_type(), openlab_core::TargetType::Patch);
    assert_eq!(shown(&s), "");
    assert!(!s.row_names()[1].contains("tone"), "{:?}", s.row_names());
    undo(&mut s);

    select(&mut s, &[0]);
    s.key(PLAIN, Key::Delete);
    s.until("the target gone", |s| s.row_names().len() == 1);
    select(&mut s, &[0]);
    for tab in ["Geometry", "Levels", "Audio FX"] {
        assert!(has(&s, tab), "{tab}");
    }
}

#[test]
fn the_properties_ticked_go_from_the_copied_cue_onto_the_selected_ones_in_one_step() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", "Basics");
    fill(&mut s, "Pre-Wait", "2");
    press(&mut s, Role::Tab, "Geometry");
    fill(&mut s, "Opacity, percent", "30");
    s.until("the opacity is in", |s| picture(s).opacity == 0.3);
    let first = cue(&s).id;
    s.copy();
    press(&mut s, Role::Button, "Text");
    s.settle();
    let second = cue(&s).id;
    assert_ne!(first, second);
    s.menu("Edit", "Paste Properties\u{2026}");
    s.paste();
    assert!(s.shows("Paste properties of"));
    // Only what both can take is offered: no Audio levels for a Text cue.
    assert!(!s.shows("Main, output and routing levels"));
    tick_to_paste(&mut s, "Pre-wait");
    tick_to_paste(&mut s, "Placement, size, turn, crop and opacity");
    press(&mut s, Role::Button, "Paste");
    let pasted = |s: &Screen| {
        let c = s.store().cue(second).unwrap();
        (
            c.pre_wait,
            openlab_app::geometry::geometry(&c.kind).unwrap().opacity,
        )
    };
    s.until("pasted", |s| pasted(s).0 == 2.0);
    assert_eq!(pasted(&s), (2.0, 0.3));
    undo(&mut s);
    assert_eq!(pasted(&s), (0.0, 1.0));
}

/// The fade in and out shape goes between a sound cue and a Fade, either way: a Fade's onto the
/// built-in fades, unlocked and their lengths kept, and theirs onto a Fade, its scale kept.
#[test]
fn a_fade_shape_is_pasted_from_a_fade_onto_a_sound_and_from_a_sound_onto_a_fade() {
    use openlab_core::{AudioDomain, CurvePoint, CurveShape, CurveType, FadeCueCurve};
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    let sound = cue(&s).id;
    press(&mut s, Role::Button, "Fade");
    let drawn = cue(&s).id;
    press(&mut s, Role::Button, "Fade");
    let plain = cue(&s).id;
    let side = |kind, v| CurveShape {
        kind,
        points: vec![CurvePoint { t: 0.5, v }],
        ..CurveShape::default()
    };
    let shapes = (side(CurveType::Custom, 0.2), side(CurveType::Linear, 0.7));
    let curve = FadeCueCurve {
        audio_domain: AudioDomain::Decibel,
        rising: shapes.0.clone(),
        falling: shapes.1.clone(),
    };
    let fields = |name: &str, value| [(name.to_owned(), value)].into_iter().collect();
    s.edit(Command::SetCueProperty {
        id: drawn,
        property: CueProperty::KindFields {
            value: fields("curve", serde_json::to_value(&curve).unwrap()),
        },
    });
    let paste = |s: &mut Screen, from: usize, to: usize| {
        select(s, &[from]);
        s.copy();
        select(s, &[to]);
        s.menu("Edit", "Paste Properties\u{2026}");
        s.paste();
        tick_to_paste(s, "Fade in and out shape");
        press(s, Role::Button, "Paste");
        s.settle();
    };
    let built_in = |s: &Screen| match &s.store().cue(sound).unwrap().kind {
        CueKind::Audio {
            fade_shape,
            fade_in,
            ..
        } => (fade_shape.clone(), fade_in.duration),
        _ => panic!("not a sound"),
    };
    let length = built_in(&s).1;
    paste(&mut s, 1, 0);
    let (shape, now) = built_in(&s);
    let shape = shape.expect("a shape of its own");
    assert_eq!((&shape.rising, &shape.falling), (&shapes.0, &shapes.1));
    assert!(!shape.lock);
    assert_eq!(now, length);

    let of_plain = |s: &Screen| match &s.store().cue(plain).unwrap().kind {
        CueKind::Fade { curve, .. } => curve.clone(),
        _ => panic!("not a fade"),
    };
    let domain = of_plain(&s).audio_domain;
    assert_ne!(domain, AudioDomain::Decibel);
    paste(&mut s, 0, 2);
    let now = of_plain(&s);
    assert_eq!((&now.rising, &now.falling), (&shapes.0, &shapes.1));
    assert_eq!(now.audio_domain, domain);
}

#[test]
fn a_midi_cue_is_listed_selected_and_its_missing_patch_told() {
    let mut s = Screen::workspace();
    let key = s.window().key;
    let list = s.window().list;
    let kind = CueKind::Midi {
        patch: None,
        message: Box::default(),
    };
    s.h.state_mut().client.edit(
        key,
        Command::AddCue {
            at: Position {
                list,
                parent: None,
                index: 0,
            },
            cue: common::cue(1, kind),
            auto_number: true,
        },
        None,
    );
    s.settle();
    assert_eq!(s.row_names(), ["1 · cue 1"]);
    select(&mut s, &[0]);
    s.settle();
    assert_eq!(s.selected(), ["1 · cue 1"]);
    assert!(matches!(cue(&s).kind, CueKind::Midi { .. }));
    // Why it is broken is told in the warnings, as the macOS app tells it.
    s.key(CONTROL, Key::B);
    assert!(s.shows("No MIDI patch is chosen"));
}

// MIDI: the Windows half of each flow of the MIDI issue, on the real engine's virtual devices.

use openlab_app::strings::{self, settings as words};
use openlab_core::{
    ByteMatch, MidiCommand, MidiPatch, MidiPatchId, MscCommand, MscMessage, SecondTrigger,
    TriggerChannel,
};

const SYNTH: &str = "Synth";
const KEYS: &str = "Keys";

fn state_of(s: &Screen, n: u128) -> WireCueState {
    s.store().state(common::cue_id(n)).state
}

/// The state of the one MIDI cue the workspace holds.
fn midi_state(s: &Screen) -> WireCueState {
    let cues = &s.store().workspace().cue_lists[0].cues;
    let id = cues
        .iter()
        .find(|c| matches!(c.kind, CueKind::Midi { .. }))
        .map(|c| c.id)
        .expect("a MIDI cue");
    s.store().state(id).state
}

fn until_midi(s: &mut Screen, want: WireCueState) {
    s.until("the MIDI cue reaches its state", |s| {
        s.advance(0.05);
        midi_state(s) == want
    });
}

/// Shows the first cue again after a GO moved the selection on.
fn select_first(s: &mut Screen) {
    let title = s.row_names()[0].clone();
    let at = s.row(&title).center();
    s.click_at(at, PLAIN);
    s.settle();
}

fn until_state(s: &mut Screen, n: u128, want: WireCueState) {
    s.until("the cue reaches its state", |s| {
        s.advance(0.05);
        state_of(s, n) == want
    });
}

/// A patch to the output `device`, added to the workspace.
fn midi_patch(s: &mut Screen, device: &str) -> MidiPatchId {
    s.plug(device, true);
    let key = s.window().key;
    let id = MidiPatchId(uuid::Uuid::new_v4());
    let patch = MidiPatch {
        id,
        name: device.to_owned(),
        device: Some(device.to_owned()),
    };
    let add = Command::AddMidiPatch { index: 0, patch };
    s.h.state_mut().client.edit(key, add, None);
    s.settle();
    id
}

/// A new MIDI cue on a patch to `device`, selected, with its Settings tab open.
fn midi_cue(s: &mut Screen, device: &str) {
    midi_patch(s, device);
    with_cue(s, "MIDI", "Settings");
}

fn messages(s: &mut Screen) -> Vec<Vec<u8>> {
    s.sent().into_iter().map(|(_, bytes)| bytes).collect()
}

fn the_message(s: &Screen) -> openlab_core::MidiCue {
    let CueKind::Midi { message, .. } = &cue(s).kind else {
        panic!("not a MIDI cue");
    };
    (**message).clone()
}

fn set_cue(s: &mut Screen, n: u128, property: CueProperty) {
    let key = s.window().key;
    s.h.state_mut().client.edit(
        key,
        openlab_app::cues::set(common::cue_id(n), property),
        None,
    );
    s.settle();
}

#[test]
fn midi_cue_voice_messages() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    midi_cue(&mut s, SYNTH);
    assert_eq!(popup(&s, "Patch"), SYNTH);
    fill(&mut s, "Channel", "3");
    fill(&mut s, "First byte", "64");
    fill(&mut s, "Second byte", "50");
    // Send Now sends it once and leaves the playhead and the cue's state alone.
    let list = s.window().list;
    let standing_by = s.store().playhead(list);
    press(&mut s, Role::Button, strings::MIDI_SEND);
    assert_eq!(messages(&mut s), [vec![0x92, 64, 50]]);
    for (item, expect) in [
        ("Note off", vec![0x82, 64, 50]),
        ("Program change", vec![0xC2, 64]),
        ("Control change", vec![0xB2, 64, 50]),
        ("Key pressure", vec![0xA2, 64, 50]),
        ("Channel pressure", vec![0xD2, 64]),
        ("Note on", vec![0x92, 64, 50]),
    ] {
        choose(&mut s, "Command", item);
        press(&mut s, Role::Button, strings::MIDI_SEND);
        assert_eq!(messages(&mut s), [expect], "{item}");
    }
    choose(&mut s, "Command", "Pitch bend");
    press(&mut s, Role::Button, strings::MIDI_SEND);
    assert_eq!(messages(&mut s), [vec![0xE2, 0x00, 0x40]]);
    assert_eq!(midi_state(&s), WireCueState::Idle);
    assert_eq!(s.store().playhead(list), standing_by);
    // A number out of range is said and the cue keeps its value.
    fill(&mut s, "Channel", "17");
    assert!(s.shows(strings::MIDI_REFUSED_CHANNEL));
    assert_eq!(field(&s, "Channel"), "3");
    // GO sends the same.
    choose(&mut s, "Command", "Note on");
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    assert_eq!(messages(&mut s), [vec![0x92, 64, 50]]);
    // With the patch left unset the cue is broken and GO sends nothing.
    let at = s.row("2 \u{b7} MIDI Note on").center();
    s.click_at(at, PLAIN);
    s.settle();
    choose(&mut s, "Patch", strings::MIDI_NO_PATCH);
    assert!(s.shows("No MIDI patch is chosen"));
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    assert!(s.sent().is_empty());
}

/// The patch pop-up opens the MIDI patches in the settings, and makes a patch for an output no
/// patch sends to yet, chosen for the cue as one undo step.
#[test]
fn midi_patch_popup_opens_the_patches_and_adds_one_for_a_device() {
    let mut s = Screen::workspace();
    midi_cue(&mut s, SYNTH);
    s.plug(KEYS, true);
    choose(&mut s, strings::MIDI_PATCH, strings::MIDI_EDIT_PATCHES);
    assert!(s.window().settings_open);
    assert!(s.shows(words::NEW_MIDI_PATCH));
    s.key(PLAIN, Key::Escape);
    s.settle();
    let at = widget(&s, Role::ComboBox, strings::MIDI_PATCH).center();
    s.click_at(at, PLAIN);
    let sub = s.h.get_by_label(strings::MIDI_NEW_PATCH).rect().center();
    s.click_at(sub, PLAIN);
    let device = s.h.get_by_label(KEYS).rect().center();
    s.click_at(device, PLAIN);
    s.settle();
    assert_eq!(popup(&s, strings::MIDI_PATCH), KEYS);
    assert_eq!(s.store().workspace().midi_patches.len(), 2);
    undo(&mut s);
    assert_eq!(s.store().workspace().midi_patches.len(), 1);
    assert_eq!(popup(&s, strings::MIDI_PATCH), SYNTH);
}

/// The inspector's pop-ups are drawn as every other menu: a check mark before the chosen name, the
/// names, headings, commands and submenus under one another, blue only where the pointer is.
#[test]
fn a_pop_ups_choice_has_a_check_mark_and_its_items_line_up() {
    let mut s = Screen::workspace();
    midi_cue(&mut s, SYNTH);
    s.click_at(
        widget(&s, Role::ComboBox, strings::MIDI_PATCH).center(),
        PLAIN,
    );
    s.settle();
    let chosen = s.menu_row(SYNTH);
    assert_eq!((chosen.mark(), chosen.fill.a()), (3, 0), "{chosen:?}");
    for item in [strings::MIDI_EDIT_PATCHES, strings::MIDI_NEW_PATCH] {
        let row = s.menu_row(item);
        assert_eq!(row.mark(), 0);
        assert!(
            (row.name() - chosen.name()).abs() < 1.5,
            "{item}: {row:?} {chosen:?}"
        );
    }
    s.point(chosen.row.center());
    s.settle();
    let colours = openlab_app::ui::theme::Look::of(true);
    let blue = colours.selection;
    assert_eq!(s.menu_row(SYNTH).fill, blue);
    s.key(PLAIN, Key::Escape);

    press(&mut s, Role::Tab, "Basics");
    let colour = widget(&s, Role::ComboBox, strings::COLOUR).center();
    s.click_at(colour, PLAIN);
    s.settle();
    let none = s.menu_row(strings::colour(openlab_core::CueColor::None));
    let red = s.menu_row(strings::colour(openlab_core::CueColor::Red));
    assert_eq!((none.mark(), red.mark()), (3, 0));
    assert!((none.name() - red.name()).abs() < 1.5);
    s.point(red.row.center());
    s.settle();
    let red = s.menu_row(strings::colour(openlab_core::CueColor::Red));
    assert_eq!((red.fill, red.words[0].2), (blue, colours.on_selection));
}

#[test]
fn midi_controller_fade_over_time() {
    let mut s = Screen::workspace();
    midi_cue(&mut s, SYNTH);
    choose(&mut s, "Command", "Control change");
    fill(&mut s, "First byte", "7");
    fill(&mut s, "Second byte", "0");
    press(&mut s, Role::CheckBox, strings::MIDI_FADE);
    fill(&mut s, strings::MIDI_FADE_TIME, "2");
    fill(&mut s, strings::MIDI_FADE_TO, "100");
    let m = the_message(&s);
    assert!(m.fade && m.duration == 2.0 && m.fade_to == 100);
    s.key(PLAIN, Key::Space);
    let mut values = Vec::new();
    fn take(s: &mut Screen, values: &mut Vec<u8>) {
        for bytes in messages(s) {
            assert_eq!(bytes[..2], [0xB0, 7]);
            values.push(bytes[2]);
        }
    }
    s.advance(0.5);
    take(&mut s, &mut values);
    until_midi(&mut s, WireCueState::Running);
    // Pause holds the sent value; resume carries on.
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::action(openlab_app::ui::actions::Action::PauseAll));
    s.advance(0.1);
    take(&mut s, &mut values);
    let held = values.len();
    s.advance(1.0);
    take(&mut s, &mut values);
    assert_eq!(values.len(), held);
    s.click(strings::action(openlab_app::ui::actions::Action::ResumeAll));
    for _ in 0..8 {
        s.advance(0.25);
        take(&mut s, &mut values);
    }
    assert_eq!(midi_state(&s), WireCueState::Idle);
    assert_eq!(values.first(), Some(&0));
    assert_eq!(values.last(), Some(&100));
    assert!(values.windows(2).all(|w| w[0] <= w[1]), "{values:?}");
    // With the fade off one message goes out and the cue has no duration.
    select_first(&mut s);
    press(&mut s, Role::CheckBox, strings::MIDI_FADE);
    assert!(openlab_app::cues::duration(s.store().workspace(), cue(&s), None).is_none());
    press(&mut s, Role::Button, strings::MIDI_SEND);
    assert_eq!(messages(&mut s), [vec![0xB0, 7, 0]]);
}

#[test]
fn midi_msc_cue() {
    let mut s = Screen::workspace();
    midi_cue(&mut s, SYNTH);
    choose(&mut s, strings::MIDI_MESSAGE, "Show Control (MSC)");
    fill(&mut s, strings::MIDI_DEVICE, "3");
    fill(&mut s, strings::MIDI_Q_NUMBER, "12");
    fill(&mut s, strings::MIDI_Q_LIST, "2");
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    let want = MscMessage {
        device_id: 3,
        format: 0x01,
        command: MscCommand::Go,
        number: Some("12".to_owned()),
        list: Some("2".to_owned()),
        path: None,
    };
    assert_eq!(messages(&mut s), [want.bytes()]);
    select_first(&mut s);
    // Device 127 is every device; 128 is refused with a reason and the field keeps the value.
    fill(&mut s, strings::MIDI_DEVICE, "127");
    fill(&mut s, strings::MIDI_DEVICE, "128");
    assert!(s.shows(strings::MIDI_REFUSED_DEVICE));
    assert_eq!(field(&s, strings::MIDI_DEVICE), "127");
    // The commands and the general formats are offered.
    let at = widget(&s, Role::ComboBox, strings::MIDI_COMMAND).center();
    s.click_at(at, PLAIN);
    for command in MscCommand::ALL {
        let name = strings::midi_msc_command(command);
        assert!(
            s.h.query_all_by_role_and_label(Role::Button, name)
                .next()
                .is_some(),
            "{name}"
        );
    }
    s.key(PLAIN, Key::Escape);
    let at = widget(&s, Role::ComboBox, strings::MIDI_FORMAT).center();
    s.click_at(at, PLAIN);
    for name in [
        "Lighting",
        "Sound",
        "Machinery",
        "Video",
        "Projection",
        "Process control",
        "Pyrotechnics",
        "All types",
    ] {
        assert!(
            s.h.query_all_by_role_and_label(Role::Button, name)
                .next()
                .is_some(),
            "{name}"
        );
    }
}

#[test]
fn midi_sysex_text_checked() {
    let mut s = Screen::workspace();
    midi_cue(&mut s, SYNTH);
    choose(&mut s, strings::MIDI_MESSAGE, "System exclusive (SysEx)");
    let type_sysex = |s: &mut Screen, text: &str| {
        let at = widget(s, Role::TextInput, strings::MIDI_SYSEX).center();
        s.click_at(at, PLAIN);
        s.key(CONTROL, Key::A);
        s.key(PLAIN, Key::Backspace);
        s.type_text(text);
        press(s, Role::Tab, "Settings");
    };
    type_sysex(&mut s, "43 10 3E 0D");
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    assert_eq!(messages(&mut s), [vec![0xF0, 0x43, 0x10, 0x3E, 0x0D, 0xF7]]);
    select_first(&mut s);
    for (text, said) in [
        ("43 1", "one digit"),
        ("43 G0", "not hex digits"),
        ("", "is empty"),
        ("43 90", "80 or above"),
        (&"00 ".repeat(1025), "longer than 1024"),
    ] {
        type_sysex(&mut s, text);
        s.until("the cue is broken", |s| {
            s.advance(0.05);
            midi_state(s) == WireCueState::Broken
        });
        assert!(s.shows(said), "{said}");
    }
}

#[test]
fn midi_device_unplugged_while_a_show_runs() {
    let mut s = Screen::workspace();
    s.add_waits(&[60.0]);
    s.key(PLAIN, Key::Space);
    midi_cue(&mut s, SYNTH);
    s.until("the cue is whole", |s| {
        s.advance(0.05);
        midi_state(s) != WireCueState::Broken
    });
    s.unplug(SYNTH);
    s.until("the cue is broken", |s| {
        s.advance(0.05);
        midi_state(s) == WireCueState::Broken
    });
    // The problem names the device; the rest of the show runs.
    assert!(s.shows("Synth, is not connected"));
    assert_eq!(state_of(&s, 1), WireCueState::Running);
    // The patch shows its mark in the settings.
    s.key(CONTROL, Key::Comma);
    // The MIDI category's one page.
    let at =
        s.h.query_all_by_label(words::GROUP_MIDI)
            .find(|n| n.accesskit_node().role() == Role::ListItem)
            .unwrap()
            .rect()
            .center();
    s.click_at(at, PLAIN);
    s.settle();
    assert!(s.shows(words::MIDI_BROKEN));
    s.click(words::DONE);
    s.settle();
    // GO on it sends nothing and the show goes on; a warning row is logged.
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    assert!(s.sent().is_empty());
    assert_eq!(state_of(&s, 1), WireCueState::Running);
    assert!(
        s.store()
            .log
            .iter()
            .any(|(_, e)| e.level == openlab_core::protocol::LogLevel::Warn)
    );
    // The device comes back: the mark clears with no restart, and the next GO sends.
    s.plug(SYNTH, true);
    s.until("the cue is whole again", |s| {
        s.advance(0.5);
        midi_state(s) != WireCueState::Broken
    });
    let at = s.row("2 \u{b7} MIDI Note on").center();
    s.click_at(at, PLAIN);
    s.settle();
    s.key(PLAIN, Key::Space);
    s.advance(0.1);
    assert_eq!(messages(&mut s), [vec![0x90, 60, 64]]);
}

/// Selects the cue in a row by its title, with the Triggers tab open.
fn show_triggers(s: &mut Screen, title: &str) {
    let at = s.row(title).center();
    s.click_at(at, PLAIN);
    s.settle();
    press(s, Role::Tab, "Triggers");
}

fn trigger(s: &Screen, n: u128) -> openlab_core::MidiTrigger {
    s.store().cue(common::cue_id(n)).unwrap().triggers.midi
}

/// A time of day is read from the right, so `10:30` is ten minutes thirty past midnight and `5` is
/// five seconds past, on the half of the day a 12-hour face shows; typing one leaves the trigger
/// off, as it was.
#[test]
fn a_time_of_day_is_read_from_the_right_and_does_not_switch_its_trigger_on() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Wait", "Triggers");
    let time = |s: &Screen| {
        let clock = &cue(s).triggers.wall_clock;
        (clock.hours, clock.minutes, clock.seconds)
    };
    fill(&mut s, strings::CLOCK, "10:30");
    assert_eq!(time(&s), (0, 10, 30));
    assert_eq!(field(&s, strings::CLOCK), "00:10:30");
    assert!(!cue(&s).triggers.wall_clock.enabled);
    press(&mut s, Role::CheckBox, strings::CLOCK_ON);
    assert_eq!(time(&s), (0, 10, 30));
    fill(&mut s, strings::CLOCK, "5");
    assert_eq!(time(&s), (0, 0, 5));
    fill(&mut s, strings::CLOCK, "25:00:00");
    assert!(s.shows(strings::BAD_CLOCK));
    assert_eq!(time(&s), (0, 0, 5));
    choose(&mut s, strings::CLOCK_FACE, strings::CLOCK_PM);
    assert_eq!(field(&s, strings::CLOCK), "12:00:05");
    fill(&mut s, strings::CLOCK, "7:25:00");
    assert_eq!(time(&s), (19, 25, 0));
    assert_eq!(field(&s, strings::CLOCK), "7:25:00");
    // Twelve is noon or midnight by the half shown; an hour past it is refused on this face.
    fill(&mut s, strings::CLOCK, "12:00:00");
    assert_eq!(time(&s), (12, 0, 0));
    fill(&mut s, strings::CLOCK, "13:00:00");
    assert!(s.shows(strings::BAD_CLOCK));
    assert_eq!(time(&s), (12, 0, 0));
    choose(&mut s, strings::CLOCK_FACE, strings::CLOCK_AM);
    assert_eq!(time(&s), (0, 0, 0));
    fill(&mut s, strings::CLOCK, "12:30:00");
    assert_eq!(time(&s), (0, 30, 0));
    fill(&mut s, strings::CLOCK, "7:25:00");
    assert_eq!(time(&s), (7, 25, 0));
    assert!(cue(&s).triggers.wall_clock.enabled);
}

/// Several Fades, each with its own target's values, have only the tabs every cue has, as the
/// macOS app's.
#[test]
fn several_fades_show_the_tabs_every_cue_has() {
    let mut s = Screen::workspace();
    for _ in 0..2 {
        press(&mut s, Role::Button, "Fade");
    }
    let own = |s: &Screen| {
        let shown = |name| s.h.query_by_role_and_label(Role::Tab, name).is_some();
        ["Triggers", "Curve", "Levels", "Geometry", "Audio FX"].map(shown)
    };
    select(&mut s, &[0]);
    assert_eq!(own(&s), [true; 5]);
    select(&mut s, &[0, 1]);
    assert_eq!(own(&s), [true, false, false, false, false]);
}

#[test]
fn midi_cue_trigger_fires_once() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.plug(KEYS, false);
    show_triggers(&mut s, "2 \u{b7} cue 2");
    press(&mut s, Role::CheckBox, strings::MIDI_TRIGGER_ON);
    choose(
        &mut s,
        strings::MIDI_TRIGGER_CHANNEL,
        strings::MIDI_ANY_CHANNEL,
    );
    fill(&mut s, strings::MIDI_TRIGGER_BYTE_1, "1");
    fill(&mut s, strings::MIDI_TRIGGER_BYTE_2, "127");
    let t = trigger(&s, 2);
    assert!(t.enabled);
    assert_eq!(t.channel, TriggerChannel::Any);
    assert_eq!((t.byte1, t.byte2), (ByteMatch::Is(1), ByteMatch::Is(127)));
    // Cue 1 stands by and the show is idle: the note starts cue 2 and nothing else moves.
    let at = s.row("1 \u{b7} cue 1").center();
    s.click_at(at, PLAIN);
    s.settle();
    s.play(KEYS, &[0x94, 1, 127]);
    until_state(&mut s, 2, WireCueState::Running);
    assert_eq!(state_of(&s, 1), WireCueState::Idle);
    assert_eq!(s.standby().as_deref(), Some("1 \u{b7} cue 1"));
    let starts = s
        .store()
        .log
        .iter()
        .filter(|(_, e)| {
            e.kind == openlab_core::protocol::LogKind::CueStart && e.cue == Some(common::cue_id(2))
        })
        .count();
    assert_eq!(starts, 1);
}

/// Types over what a field holds and leaves it typed, as an operator does before clicking away.
fn type_over(s: &mut Screen, name: &str, text: &str) {
    let at = widget(s, Role::TextInput, name).center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text(text);
}

#[test]
fn midi_trigger_byte_typed_then_the_on_box_clicked_keeps_both() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    // The click on the box ends the typing in the same frame: both edits hold.
    type_over(&mut s, strings::MIDI_TRIGGER_BYTE_1, "5");
    press(&mut s, Role::CheckBox, strings::MIDI_TRIGGER_ON);
    let t = trigger(&s, 1);
    assert_eq!(t.byte1, ByteMatch::Is(5));
    assert!(t.enabled);
}

#[test]
fn duck_level_typed_then_the_duck_box_clicked_keeps_both() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    type_over(&mut s, strings::DUCK_LEVEL, "-12");
    press(&mut s, Role::CheckBox, strings::DUCK_OTHERS);
    let duck = s.store().cue(common::cue_id(1)).unwrap().duck_others;
    assert_eq!(duck.db, -12.0);
    assert!(duck.enabled);
}

#[test]
fn a_duck_level_above_zero_says_boost_as_it_is_typed_and_after() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    press(&mut s, Role::CheckBox, strings::DUCK_OTHERS);
    let says =
        |s: &Screen, words: &str| (s.h.query_by_role_and_label(Role::CheckBox, words)).is_some();
    assert!(says(&s, strings::DUCK_OTHERS));
    type_over(&mut s, strings::DUCK_LEVEL, "6");
    s.frame();
    assert!(says(&s, strings::BOOST_OTHERS), "while it is typed");
    s.key(PLAIN, Key::Enter);
    assert!(says(&s, strings::BOOST_OTHERS));
    type_over(&mut s, strings::DUCK_LEVEL, "-3");
    s.frame();
    assert!(says(&s, strings::DUCK_OTHERS));
}

/// In a narrow window a box's title that does not fit ends in an ellipsis, inside its column.
#[test]
fn a_boxs_title_ends_in_an_ellipsis_when_it_does_not_fit() {
    let mut s = Screen::workspace();
    s.h.set_size(egui::vec2(640.0, 500.0));
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    let start: String = strings::DUCK_OTHERS.chars().take(5).collect();
    let drawn = s.drawn().into_iter().find(|(t, _)| t.starts_with(&start));
    let (text, at) = drawn.expect("the box's title");
    assert!(text.ends_with('\u{2026}'), "{text} {at:?}");
    assert!(at.right() <= 640.0, "{at:?}");
}

/// A cue with no name shows its kind, dim, in its empty Name field.
#[test]
fn an_unnamed_cues_name_field_shows_its_kind() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Mic", "Basics");
    let at = widget(&s, Role::TextInput, strings::NAME);
    assert_eq!(field(&s, strings::NAME), "");
    let drawn = s.drawn();
    let hint = |(text, rect): &(String, Rect)| text == "Mic" && at.contains(rect.center());
    assert!(drawn.iter().any(hint), "{drawn:?}");
}

/// Only Shift-Return types a new line in a cue's notes, in the window's top and in the inspector.
#[test]
fn return_and_tab_end_typing_in_a_cues_notes_and_esc_drops_it() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let notes = |s: &Screen| s.store().cue(cue_id(1)).unwrap().notes.clone();
    s.click_at(s.row("1 \u{b7} cue 1").center(), PLAIN);
    s.settle();
    let mut held = String::new();
    for (name, end) in [
        ("Notes of the cue standing by", Key::Enter),
        (strings::NOTES, Key::Tab),
    ] {
        let at = widget(&s, Role::TextInput, name).left_top() + egui::vec2(8.0, 8.0);
        s.click_at(at, PLAIN);
        s.key(CONTROL, Key::A);
        s.type_text("one");
        s.key(Modifiers::SHIFT, Key::Enter);
        s.type_text(name);
        s.key(PLAIN, end);
        held = format!("one\n{name}");
        assert_eq!(notes(&s), held);
        // The list has the keys again: a letter is a command, not text.
        s.key(PLAIN, Key::F);
        assert_eq!(notes(&s), held);
    }
    assert!(!s.store().cue(cue_id(1)).unwrap().flagged, "flagged twice");
    let at = widget(&s, Role::TextInput, strings::NOTES).left_top() + egui::vec2(8.0, 8.0);
    s.click_at(at, PLAIN);
    s.type_text("dropped");
    s.key(PLAIN, Key::Escape);
    assert_eq!(notes(&s), held);
    assert_eq!(field(&s, strings::NOTES), held);
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn midi_trigger_byte_typed_then_the_on_box_clicked_before_a_slow_engine_answers_keeps_both() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    type_over(&mut s, strings::MIDI_TRIGGER_BYTE_1, "5");
    let paused = s.pause_engine();
    // Tab ends the typing in one frame and the box is clicked in a later one, both before the
    // engine answers the byte: the tick is built on the byte sent, not on the one stored.
    s.key_unanswered(PLAIN, Key::Tab);
    let at = widget(&s, Role::CheckBox, strings::MIDI_TRIGGER_ON).center();
    s.click_at(at, PLAIN);
    assert_eq!(s.window().sent.len(), 2);
    drop(paused);
    s.settle();
    let t = trigger(&s, 1);
    assert_eq!(t.byte1, ByteMatch::Is(5));
    assert!(t.enabled);
    assert_eq!(field(&s, strings::MIDI_TRIGGER_BYTE_1), "5");
    assert!(s.window().sent.is_empty());
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_trigger_tick_undone_before_a_slow_engine_answers_stays_undone() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    let paused = s.pause_engine();
    // The tick is held unanswered, then undone: the byte typed next is built on the stored
    // trigger, not on the held tick, so the undo is not taken back by it.
    let at = widget(&s, Role::CheckBox, strings::MIDI_TRIGGER_ON).center();
    s.click_at(at, PLAIN);
    s.key_unanswered(CONTROL, Key::Z);
    assert!(s.window().sent.is_empty());
    let at = widget(&s, Role::TextInput, strings::MIDI_TRIGGER_BYTE_1).center();
    s.click_at(at, PLAIN);
    s.key_unanswered(CONTROL, Key::A);
    s.type_text("5");
    s.key_unanswered(PLAIN, Key::Tab);
    drop(paused);
    s.settle();
    let t = trigger(&s, 1);
    assert_eq!(t.byte1, ByteMatch::Is(5));
    assert!(!t.enabled);
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_trigger_edit_the_engine_refuses_is_not_built_on() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    let stored = trigger(&s, 1);
    let paused = s.pause_engine();
    // The cue is deleted first, and the edits after it go on the same connection: the window
    // does not know of the delete yet and sends them, and the engine refuses both.
    let key = s.window().key;
    let (delete, _) = openlab_app::cues::delete(s.store(), &[common::cue_id(1)]).unwrap();
    s.h.state_mut().client.edit(key, delete, None);
    let at = widget(&s, Role::TextInput, strings::MIDI_TRIGGER_BYTE_1).center();
    s.click_at(at, PLAIN);
    s.key_unanswered(CONTROL, Key::A);
    s.type_text("5");
    s.key_unanswered(PLAIN, Key::Tab);
    let at = widget(&s, Role::CheckBox, strings::MIDI_TRIGGER_ON).center();
    s.click_at(at, PLAIN);
    assert_eq!(s.window().sent.len(), 2);
    drop(paused);
    s.settle();
    assert!(s.store().cue(common::cue_id(1)).is_none());
    assert!(s.window().sent.is_empty());
    // Undo brings the cue back as it was stored: the field shows that, and the next tick starts
    // from it and not from the refused byte.
    undo(&mut s);
    assert_eq!(trigger(&s, 1), stored);
    show_triggers(&mut s, "1 \u{b7} cue 1");
    assert_eq!(
        field(&s, strings::MIDI_TRIGGER_BYTE_1),
        stored.byte1.to_string()
    );
    press(&mut s, Role::CheckBox, strings::MIDI_TRIGGER_ON);
    let t = trigger(&s, 1);
    assert_eq!(t.byte1, stored.byte1);
    assert!(t.enabled);
}

/// A list's MIDI trigger is captured as a cue's; its Triggers tab left, the wait ends.
#[test]
fn midi_capture_a_lists_trigger() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.plug(KEYS, false);
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    let list = s.store().workspace().cue_lists[0].clone();
    press(&mut s, Role::ListItem, &list.name);
    press(
        &mut s,
        Role::Tab,
        strings::tab(openlab_app::ui::inspector::Tab::Triggers),
    );
    let midi = |s: &Screen| s.store().list(list.id).unwrap().settings.triggers.midi;
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    assert!(s.window().midi_wait.is_some());
    s.play(KEYS, &[0x91, 64, 100]);
    s.until("the trigger is taken", |s| {
        s.advance(0.05);
        midi(s).enabled
    });
    assert_eq!(midi(&s).byte1, ByteMatch::Is(64));
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    press(
        &mut s,
        Role::Tab,
        strings::tab(openlab_app::ui::inspector::Tab::Basics),
    );
    assert!(s.window().midi_wait.is_none());
}

#[test]
fn midi_capture_a_trigger() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.plug(KEYS, false);
    show_triggers(&mut s, "2 \u{b7} cue 2");
    let idle = widget(&s, Role::Button, strings::MIDI_CAPTURE);
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    assert!(s.window().midi_wait.is_some());
    // The button keeps its place and size as it waits, as the Mac's holds the wider title.
    assert_eq!(widget(&s, Role::Button, strings::MIDI_CAPTURE), idle);
    s.play(KEYS, &[0x91, 64, 100]);
    s.until("the trigger is taken", |s| {
        s.advance(0.05);
        trigger(s, 2).enabled
    });
    let t = trigger(&s, 2);
    assert_eq!(t.command, MidiCommand::NoteOn);
    assert_eq!(t.channel, TriggerChannel::Channel(2));
    assert_eq!((t.byte1, t.byte2), (ByteMatch::Is(64), ByteMatch::Is(100)));
    assert!(s.window().midi_wait.is_none());
    assert_eq!(field(&s, strings::MIDI_TRIGGER_BYTE_1), "64");
    // A second click cancels with no change.
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    assert!(s.window().midi_wait.is_some());
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    assert!(s.window().midi_wait.is_none());
    s.play(KEYS, &[0x90, 70, 70]);
    s.advance(0.1);
    assert_eq!(trigger(&s, 2), t);
    // Showing another cue ends the wait, and the message it would have taken changes nothing.
    press(&mut s, Role::Button, strings::MIDI_CAPTURE);
    let at = s.row("1 \u{b7} cue 1").center();
    s.click_at(at, PLAIN);
    s.settle();
    assert!(s.window().midi_wait.is_none());
    s.play(KEYS, &[0x90, 71, 71]);
    s.advance(0.1);
    assert_eq!(trigger(&s, 2), t);
    assert_eq!(trigger(&s, 1), openlab_core::MidiTrigger::default());
}

#[test]
fn midi_trigger_in_show_mode_and_while_playing() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0, 30.0]);
    s.plug(KEYS, false);
    let mut triggers = s.store().cue(common::cue_id(2)).unwrap().triggers.clone();
    triggers.midi.enabled = true;
    triggers.midi.byte1 = ByteMatch::Is(62);
    set_cue(&mut s, 2, CueProperty::Triggers { value: triggers });
    set_cue(
        &mut s,
        2,
        CueProperty::SecondTrigger {
            value: SecondTrigger::Stop,
        },
    );
    s.click(strings::action(openlab_app::ui::actions::Action::ShowMode));
    s.key(PLAIN, Key::Space);
    until_state(&mut s, 1, WireCueState::Running);
    // The note starts cue 2 with no dialog; the same note again applies its second trigger.
    s.play(KEYS, &[0x90, 62, 64]);
    until_state(&mut s, 2, WireCueState::Running);
    assert!(s.h.state().question().is_none());
    s.play(KEYS, &[0x90, 62, 64]);
    s.until("cue 2 stops", |s| {
        s.advance(0.5);
        matches!(state_of(s, 2), WireCueState::Stopping | WireCueState::Idle)
    });
    assert_eq!(state_of(&s, 1), WireCueState::Running);
}

#[test]
fn midi_save_and_load() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let patch = midi_patch(&mut s, SYNTH);
    let msg = openlab_core::MidiCue {
        command: MidiCommand::ControlChange,
        channel: 4,
        byte1: 7,
        byte2: 99,
        ..Default::default()
    };
    let add = Command::AddCue {
        at: Position {
            list: s.window().list,
            parent: None,
            index: 1,
        },
        cue: common::cue(
            2,
            CueKind::Midi {
                patch: Some(patch),
                message: Box::new(msg),
            },
        ),
        auto_number: true,
    };
    let key = s.window().key;
    s.h.state_mut().client.edit(key, add, None);
    s.settle();
    show_triggers(&mut s, "1 \u{b7} cue 1");
    press(&mut s, Role::CheckBox, strings::MIDI_TRIGGER_ON);
    choose(&mut s, strings::MIDI_TRIGGER_MESSAGE, "Program change");
    fill(&mut s, strings::MIDI_TRIGGER_BYTE_1, "9");
    let mut controls = openlab_core::MidiControls {
        musical: true,
        msc: true,
        msc_device_id: 5,
        channel: Some(3),
        ..Default::default()
    };
    controls.controls.push(openlab_core::MidiControl {
        action: openlab_core::OscControlAction::Go,
        command: MidiCommand::NoteOn,
        byte1: ByteMatch::Is(60),
        byte2: ByteMatch::Any,
    });
    let setting = openlab_core::WorkspaceSetting::MidiControls {
        value: Box::new(controls.clone()),
    };
    s.h.state_mut()
        .client
        .edit_settings(key, Command::SetWorkspaceSetting { setting }, None);
    s.settle();
    let before = (
        s.store().workspace().midi_patches.clone(),
        s.store().workspace().settings.midi_controls.clone(),
        s.store().cue(common::cue_id(2)).unwrap().kind.clone(),
        trigger(&s, 1),
    );
    // Saved, closed and opened again, with the device gone from this computer.
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CONTROL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    s.key(CONTROL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
    s.unplug(SYNTH);
    s.hand_over(vec![file]);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    let after = (
        s.store().workspace().midi_patches.clone(),
        s.store().workspace().settings.midi_controls.clone(),
        s.store().cue(common::cue_id(2)).unwrap().kind.clone(),
        trigger(&s, 1),
    );
    assert_eq!(before, after);
    // The patch keeps its saved device and the cue says why it is broken.
    assert_eq!(
        s.store().workspace().midi_patches[0].device.as_deref(),
        Some(SYNTH)
    );
    s.until("the cue is broken", |s| {
        s.advance(0.05);
        state_of(s, 2) == WireCueState::Broken
    });
    let at = s.row("2 \u{b7} cue 2").center();
    s.click_at(at, PLAIN);
    s.settle();
    s.key(CONTROL, Key::B);
    assert!(s.shows("is not connected"));
}

/// The rate and pitch of the one cue selected.
fn rate_of(s: &Screen) -> (f64, bool) {
    let seen = timing(s);
    (seen.rate, seen.keep_pitch)
}

#[test]
fn the_rate_field_and_keep_pitch_are_on_the_time_and_loops_tab() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    assert_eq!(field(&s, "Playback rate"), "1");
    assert!(!ticked(&s, Role::CheckBox, "Keep pitch"));
    // A Video cue with no file has them too, beside its hold box.
    press(&mut s, Role::Button, "Video");
    s.settle();
    press(&mut s, Role::Tab, "Timing & Loops");
    assert_eq!(field(&s, "Playback rate"), "1");
    assert!(!ticked(&s, Role::CheckBox, "Keep pitch"));
    assert!(s.shows(strings::HOLD_AT_END));
}

#[test]
fn faster_and_slower_set_the_rate_and_the_lists_length_follows_it() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    let id = cue(&s).id;
    let length = |s: &Screen| s.store().durations[&id].duration.unwrap();
    assert!((length(&s) - 2.0).abs() < 0.01);
    fill(&mut s, "Playback rate", "2");
    assert_eq!(rate_of(&s), (2.0, false));
    s.until("the halved length", |s| (length(s) - 1.0).abs() < 0.01);
    fill(&mut s, "Playback rate", "0.5");
    s.until("the doubled length", |s| (length(s) - 4.0).abs() < 0.01);
    assert_eq!(field(&s, "Playback rate"), "0.5");
    press(&mut s, Role::CheckBox, "Keep pitch");
    assert_eq!(rate_of(&s), (0.5, true));
    // Rate and length come back together.
    undo(&mut s);
    undo(&mut s);
    s.until("the length back", |s| (length(s) - 1.0).abs() < 0.01);
    assert_eq!(rate_of(&s), (2.0, false));
}

#[test]
fn a_bad_rate_is_refused_and_one_out_of_range_is_held() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    fill(&mut s, "Playback rate", "2");
    for bad in ["0", "-1", "abc", "1e2", ""] {
        fill(&mut s, "Playback rate", bad);
        assert!(s.shows(openlab_app::strings::BAD_RATE), "{bad:?}");
        assert_eq!(rate_of(&s).0, 2.0, "{bad:?}");
        assert_eq!(field(&s, "Playback rate"), "2", "{bad:?}");
    }
    fill(&mut s, "Playback rate", "0.01");
    assert_eq!(rate_of(&s).0, 0.03);
    fill(&mut s, "Playback rate", "40");
    assert_eq!(rate_of(&s).0, 33.0);
    assert_eq!(field(&s, "Playback rate"), "33");
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn the_fade_rate_box_ticked_then_a_rate_typed_before_a_slow_engine_answers_keeps_both() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    press(&mut s, Role::Tab, "Audio FX");
    let paused = s.pause_engine();
    // The rate is sent with the box's setting beside it: it is built on the tick sent, not on
    // the box as stored, or it would send the box off again.
    let at = widget(&s, Role::CheckBox, strings::FADE_RATE).center();
    s.click_at(at, PLAIN);
    let at = widget(&s, Role::TextInput, "Rate to fade to").center();
    s.click_at(at, PLAIN);
    s.key_unanswered(CONTROL, Key::A);
    s.type_text("2");
    s.key_unanswered(PLAIN, Key::Enter);
    drop(paused);
    s.settle();
    match &cue(&s).kind {
        CueKind::Fade { rate, .. } => assert_eq!((rate.on, rate.to), (true, 2.0)),
        _ => panic!("not a fade"),
    }
    assert!(s.window().sent.is_empty());
    // Back at the rate and the box a new Fade has, the two are stored so.
    fill(&mut s, "Rate to fade to", "1");
    press(&mut s, Role::CheckBox, strings::FADE_RATE);
    match &cue(&s).kind {
        CueKind::Fade { rate, .. } => assert_eq!((rate.on, rate.to), (false, 1.0)),
        _ => panic!("not a fade"),
    }
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_fade_rate_typed_then_its_box_unticked_before_a_slow_engine_answers_keeps_the_rate() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    press(&mut s, Role::Tab, "Audio FX");
    press(&mut s, Role::CheckBox, strings::FADE_RATE);
    let paused = s.pause_engine();
    // The untick is built on the rate as stored, which takes it back to the default: it must
    // send the box alone, not the stored rate over the one just typed.
    let at = widget(&s, Role::TextInput, "Rate to fade to").center();
    s.click_at(at, PLAIN);
    s.key_unanswered(CONTROL, Key::A);
    s.type_text("3");
    s.key_unanswered(PLAIN, Key::Enter);
    let at = widget(&s, Role::CheckBox, strings::FADE_RATE).center();
    s.click_at(at, PLAIN);
    drop(paused);
    s.settle();
    match &cue(&s).kind {
        CueKind::Fade { rate, .. } => assert_eq!((rate.on, rate.to), (false, 3.0)),
        _ => panic!("not a fade"),
    }
}

#[test]
fn a_fade_cue_fades_the_rate_of_its_target() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    press(&mut s, Role::Tab, "Audio FX");
    let fade = |s: &Screen| match &cue(s).kind {
        CueKind::Fade { rate, .. } => **rate,
        _ => panic!("not a fade"),
    };
    assert_eq!(field(&s, "Rate to fade to"), "1");
    press(&mut s, Role::CheckBox, strings::FADE_RATE);
    fill(&mut s, "Rate to fade to", "2");
    assert_eq!((fade(&s).on, fade(&s).to), (true, 2.0));
    fill(&mut s, "Rate to fade to", "0");
    assert!(s.shows(openlab_app::strings::BAD_RATE));
    assert_eq!(fade(&s).to, 2.0);
    fill(&mut s, "Rate to fade to", "99");
    assert_eq!(fade(&s).to, 33.0);
    fill(&mut s, "Rate to fade to", "2");
    // A Fade aimed at a Text cue has no such tab.
    press(&mut s, Role::Button, "Text");
    s.settle();
    let text = cue(&s).id;
    press(&mut s, Role::Button, "Fade");
    s.settle();
    assert!(matches!(
        &cue(&s).kind,
        CueKind::Fade { target: Some(t), .. } if *t == text
    ));
    assert!(s.h.query_by_role_and_label(Role::Tab, "Audio FX").is_none());
}

#[test]
fn a_fade_aimed_at_an_output_patch_has_no_audio_fx_tab() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Button, "Fade");
    s.settle();
    assert!(s.h.query_by_role_and_label(Role::Tab, "Audio FX").is_some());
    press(&mut s, Role::Tab, "Basics");
    choose(&mut s, "Target type", "Patch");
    assert_eq!(cue(&s).kind.target_type(), openlab_core::TargetType::Patch);
    assert!(s.h.query_by_role_and_label(Role::Tab, "Audio FX").is_none());
}

#[test]
fn a_still_picture_has_no_rate_to_set() {
    let mut s = Screen::workspace();
    press(&mut s, Role::Button, "Video");
    s.settle();
    let id = cue(&s).id;
    s.edit(Command::SetCueProperty {
        id,
        property: CueProperty::Media {
            value: Some(openlab_core::MediaRef::new("still.png")),
        },
    });
    s.settle();
    // The stage host that probes pictures does not run here: the engine's report is stood in
    // for by the message it would send.
    let key = s.h.state().windows()[0].key;
    let store = &mut s.h.state_mut().client.doc_mut(key).unwrap().store;
    store.durations.insert(
        id,
        openlab_core::protocol::CueMediaDuration {
            cue: id,
            file: None,
            trimmed: None,
            duration: None,
            channels: None,
            picture: Some(openlab_core::video_probe::ProbeReport::Still {
                format: openlab_core::video_probe::StillFormat::Png,
                width: 4,
                height: 4,
            }),
            audio_file: None,
            audio_tracks: Vec::new(),
            audio_track: None,
        },
    );
    s.settle();
    let duration = strings::field(openlab_app::cues::Field::Duration);
    assert_eq!(field(&s, duration), "00:00.000", "none set");
    press(&mut s, Role::Tab, "I/O");
    assert!(s.shows("PNG image, 4 \u{d7} 4"));
    press(&mut s, Role::Tab, "Timing & Loops");
    let rate = s.h.get_by_role_and_label(Role::TextInput, "Playback rate");
    assert!(rate.accesskit_node().is_disabled());
    let keep = s.h.get_by_role_and_label(Role::CheckBox, "Keep pitch");
    assert!(keep.accesskit_node().is_disabled());
    // Its tab is the picture's note and its fades, typed: no trims, counts or slices.
    for gone in ["Start time", "End time", "Delete Slices"] {
        assert!(!s.shows(gone), "{gone} is drawn for a still");
    }
    fill(&mut s, openlab_app::strings::STILL_FADE_IN, "2");
    let fade_in = |s: &Screen| match &cue(s).kind {
        CueKind::Video { timing, .. } => timing.fade_in.duration,
        _ => panic!("a Video cue"),
    };
    s.until("the fade-in typed", |s| fade_in(s) == 2.0);
}

#[test]
fn a_rate_and_keep_pitch_are_copied_with_the_time_properties_between_audio_and_video() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    press(&mut s, Role::Tab, "Timing & Loops");
    fill(&mut s, "Playback rate", "1.5");
    press(&mut s, Role::CheckBox, "Keep pitch");
    s.copy();
    press(&mut s, Role::Button, "Video");
    s.settle();
    let video = cue(&s).id;
    s.menu("Edit", "Paste Properties\u{2026}");
    s.paste();
    tick_to_paste(&mut s, "Playback rate");
    tick_to_paste(&mut s, "Keep pitch");
    press(&mut s, Role::Button, "Paste");
    let rated = |s: &Screen| match &s.store().cue(video).unwrap().kind {
        CueKind::Video { timing, .. } => (timing.rate, timing.preserve_pitch),
        _ => panic!("a Video cue"),
    };
    s.until("pasted", |s| rated(s).0 == 1.5);
    assert_eq!(rated(&s), (1.5, true));
    undo(&mut s);
    assert_eq!(rated(&s), (1.0, false));
}

#[test]
fn the_inspector_pops_out_to_a_window_of_its_own_and_back() {
    let mut s = Screen::workspace();
    for _ in 0..2 {
        press(&mut s, Role::Button, "Wait");
    }
    select(&mut s, &[0]);
    assert!(!s.shows(&strings::inspector_window_count(1)));
    press(&mut s, Role::Button, strings::POP_OUT);
    s.settle();
    // The one inspector is now in its window, counting the selection, and still edits the cue.
    assert!(s.shows(&strings::inspector_window_count(1)));
    assert!(
        s.h.query_by_role_and_label(Role::Button, strings::POP_IN)
            .is_some()
    );
    assert!(
        s.h.query_by_role_and_label(Role::Button, strings::POP_OUT)
            .is_none()
    );
    assert_eq!(
        s.h.query_all_by_role_and_label(Role::TextInput, "Pre-Wait")
            .count(),
        1
    );
    // Three quarters as wide as the workspace window, from 800 to 1200 points, as the Mac's,
    // and it stays that wide as it is drawn again.
    let wide = |s: &Screen| {
        let tabs = s.h.get_by_role_and_label(Role::Tab, "Basics").rect();
        let pop =
            s.h.get_by_role_and_label(Role::Button, strings::POP_IN)
                .rect();
        // The tab strip is 4 points in from the left, the button 8 in from the right.
        pop.right() + 8.0 - (tabs.left() - 4.0)
    };
    let want = (s.h.ctx.content_rect().width() * 0.75).clamp(800.0, 1200.0);
    assert!((wide(&s) - want).abs() < 3.0, "{} {want}", wide(&s));
    for _ in 0..20 {
        s.frame();
    }
    assert!((wide(&s) - want).abs() < 3.0, "{} {want}", wide(&s));
    fill(&mut s, "Pre-Wait", "3");
    assert_eq!(cue(&s).pre_wait, 3.0);
    // The window is the workspace's own: the workspace's menus still reach the list.
    s.menu(strings::menu::EDIT, "Select All");
    assert_eq!(s.selected().len(), 2);
    assert!(s.shows(&strings::inspector_window_count(2)));

    press(&mut s, Role::Button, strings::POP_IN);
    s.settle();
    assert!(!s.shows(&strings::inspector_window_count(2)));
    assert!(
        s.h.query_by_role_and_label(Role::Button, strings::POP_OUT)
            .is_some()
    );
    assert_eq!(
        s.h.query_all_by_role_and_label(Role::TextInput, "Pre-Wait")
            .count(),
        1
    );
}

/// The I/O tab's stage pop-up, as the Mac's: under the stages it opens the Video settings, and
/// adds a stage that the cue is put on, one undo step.
#[test]
fn the_stage_pop_up_adds_a_stage_and_opens_the_video_settings() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Video", "I/O");
    let stages = s.store().workspace().stages.len();
    let stage = |s: &Screen| match &cue(s).kind {
        CueKind::Video { stage, .. } => *stage,
        _ => panic!("a Video cue"),
    };
    let before = stage(&s);
    let open = |s: &mut Screen| {
        let at = widget(s, Role::ComboBox, strings::STAGE);
        s.click_at(at.center(), PLAIN);
        s.settle();
    };
    open(&mut s);
    assert!(s.shows(strings::STAGES_HEADING));
    let sub = s.at(strings::STAGE_ADDED_FOR_CUE).center();
    s.h.hover_at(sub);
    s.until("the submenu", |s| {
        s.shows(strings::settings::ADD_EMPTY_STAGE)
    });
    s.click(strings::settings::ADD_EMPTY_STAGE);
    s.settle();
    assert_eq!(s.store().workspace().stages.len(), stages + 1);
    let added = s.store().workspace().stages.last().map(|s| s.id);
    assert_eq!(stage(&s), added);
    undo(&mut s);
    assert_eq!(s.store().workspace().stages.len(), stages);
    assert_eq!(stage(&s), before);

    open(&mut s);
    s.click(strings::STAGE_SETTINGS);
    s.settle();
    assert!(s.window().settings_open);
    assert_eq!(
        s.window().settings_page,
        openlab_app::ui::settings::Page::Video
    );
}

/// A Fade's curve graph and a built-in fade's waveform with a point chosen, and the points they
/// hold.
type Chosen = (fn() -> Screen, fn(&Screen) -> usize);

fn chosen_fade_points() -> [(&'static str, Chosen); 2] {
    fn curve() -> Screen {
        let mut s = Screen::workspace();
        with_cue(&mut s, "Fade", "Curve");
        choose(&mut s, "Curve shape", "Custom");
        let graph = widget(&s, Role::Image, "Curve of a level going up");
        s.click_at(graph.lerp_inside(egui::vec2(0.25, 0.5)), PLAIN);
        s.settle();
        s
    }
    fn wave() -> Screen {
        let mut s = Screen::workspace();
        audio_cue(&mut s);
        press(&mut s, Role::Tab, "Timing & Loops");
        press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
        let wave = widget(&s, Role::Image, "Waveform");
        let (top, bottom) = (wave.top() + 18.0 + 3.0, wave.bottom() - 3.0);
        let on_line = egui::pos2(wave.left() + 0.125 * wave.width(), (top + bottom) / 2.0);
        s.drag(on_line, on_line + egui::vec2(0.0, -10.0));
        s
    }
    [
        ("Fade curve", (curve, |s| fade_curve(s).rising.points.len())),
        (
            "waveform",
            (wave, |s| {
                timing(s)
                    .shape
                    .flatten()
                    .map_or(0, |shape| shape.rising.points.len())
            }),
        ),
    ]
}

const POINT_KEYS: [Key; 7] = [
    Key::ArrowUp,
    Key::ArrowDown,
    Key::ArrowLeft,
    Key::ArrowRight,
    Key::Tab,
    Key::Delete,
    Key::Backspace,
];

/// Delete removes the point drawn chosen, whatever key or menu came before, and a second one
/// never the cue.
#[test]
fn delete_takes_the_chosen_point_and_never_the_cue_on_a_fade() {
    for (name, (chosen, points)) in chosen_fade_points() {
        for (key, menu) in POINT_KEYS.iter().flat_map(|k| [(*k, false), (*k, true)]) {
            let told = format!("{name} {key:?} menu={menu}");
            let mut s = chosen();
            assert_eq!(points(&s), 1, "{told}");
            let rows = s.row_names().len();
            if menu {
                open_and_close_menu(&mut s);
            }
            let removes = matches!(key, Key::Delete | Key::Backspace);
            s.key(PLAIN, key);
            if !removes {
                s.key(PLAIN, Key::Delete);
            }
            s.settle();
            assert_eq!(s.row_names().len(), rows, "{told}: the cue stays");
            assert_eq!(points(&s), 0, "{told}: the point goes");
            if removes {
                s.key(PLAIN, Key::Delete);
                s.settle();
                assert_eq!(s.row_names().len(), rows, "{told}: the cue stays again");
            }
        }
    }
}

/// No key acts on a chosen point while a menu is open over it.
#[test]
fn an_open_menu_keeps_the_keys_from_a_fades_chosen_point() {
    for (name, (chosen, points)) in chosen_fade_points() {
        for key in POINT_KEYS {
            let mut s = chosen();
            let rows = s.row_names().len();
            let at = widget(&s, Role::Button, strings::menu::VIEW).center();
            s.click_at(at, PLAIN);
            s.settle();
            s.key(PLAIN, key);
            s.settle();
            assert_eq!(s.row_names().len(), rows, "{name} {key:?}: the cue stays");
            assert_eq!(points(&s), 1, "{name} {key:?}");
        }
    }
}

/// Once an undo took the chosen point, Delete still never removes the cue.
#[test]
fn delete_leaves_the_cue_once_undo_took_a_fades_chosen_point() {
    for (name, (chosen, points)) in chosen_fade_points() {
        let mut s = chosen();
        let rows = s.row_names().len();
        while points(&s) > 0 {
            s.key(Modifiers::COMMAND, Key::Z);
        }
        s.key(PLAIN, Key::Delete);
        s.settle();
        assert_eq!(s.row_names().len(), rows, "{name}");
    }
}

/// After a press on a level's box the board has the keys, as on the Mac: the arrows choose a box,
/// Return types in it and Delete does nothing. The playhead and the cue stay, and Space is GO.
#[test]
fn a_level_board_pressed_takes_the_arrows_return_and_delete_and_leaves_space_to_go() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    s.add_waits(&[1.0]);
    let first = s.row_names()[0].clone();
    s.click_at(s.row(&first).center(), PLAIN);
    s.settle();
    let audio = s.window().selection.one().unwrap();
    let title = openlab_app::cues::title(s.store(), s.store().cue(audio).unwrap());
    s.click_at(s.row(&title).center(), PLAIN);
    s.settle();
    press(&mut s, Role::Tab, "Levels");
    let chosen = |s: &Screen| -> String {
        let mut boxes = s.h.get_all_by_role(Role::SpinButton);
        let on =
            boxes.find(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
        on.and_then(|n| n.accesskit_node().label().map(|l| l.to_string()))
            .unwrap_or_default()
    };
    let at = widget(&s, Role::SpinButton, "Main level").center();
    s.click_at(at, PLAIN);
    let standby = s.standby();
    assert_eq!(standby.as_deref(), Some(title.as_str()));
    for (key, to) in [
        (Key::ArrowRight, "Output 1 level"),
        (Key::ArrowDown, "File channel 1 to output 1"),
        (Key::ArrowDown, "File channel 2 to output 1"),
        (Key::ArrowUp, "File channel 1 to output 1"),
        (Key::ArrowUp, "Output 1 level"),
        (Key::ArrowUp, "Output 1 level"),
    ] {
        s.key(PLAIN, key);
        assert_eq!(chosen(&s), to);
        assert_eq!(s.standby(), standby, "{key:?} moved the playhead");
    }
    s.key(PLAIN, Key::Delete);
    assert!(s.store().cue(audio).is_some(), "Delete took the cue");
    s.key(PLAIN, Key::Enter);
    s.type_text("6");
    s.key(PLAIN, Key::Enter);
    assert_eq!(levels(&s).outputs[0].db, -6.0);
    // The typing gave the keys back to the list; another press takes them again.
    let at = widget(&s, Role::SpinButton, "Output 1 level").center();
    s.click_at(at, PLAIN);
    s.key(PLAIN, Key::Space);
    s.until("it plays", |s| {
        s.store().state(audio).state == WireCueState::Running
    });
}

#[test]
fn a_click_on_a_built_in_fades_line_adds_a_point_and_never_moves_the_playing_cue() {
    let mut s = Screen::workspace();
    audio_cue_of(&mut s, 20.0);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    let command = {
        let value = serde_json::json!({ "fade_in": { "duration": 4.0, "curve": "linear" } });
        let serde_json::Value::Object(value) = value else {
            panic!()
        };
        openlab_app::cues::set(cue(&s).id, openlab_core::CueProperty::KindFields { value })
    };
    s.edit(command);
    s.settle();
    assert_eq!(timing(&s).fade_in.duration, 4.0);
    s.key(PLAIN, Key::Space);
    s.advance(10.0);
    let id = row(&s, 0).id;
    let position = |s: &Screen| s.store().progress.get(&id).and_then(|p| p.position);
    let before = position(&s).expect("it plays");
    assert!(before > 9.0, "{before}");
    select(&mut s, &[0]);
    let wave = widget(&s, Role::Image, "Waveform");
    let (top, bottom) = (wave.top() + 21.0, wave.bottom() - 3.0);
    let on_line = egui::pos2(
        wave.left() + 2.0 / 20.0 * wave.width(),
        (top + bottom) / 2.0,
    );
    s.click_at(on_line, PLAIN);
    s.settle();
    s.advance(0.5);
    let after = position(&s).expect("it still plays");
    assert!(after >= before, "moved from {before} to {after}");
    let shape = timing(&s).shape.flatten().expect("a shape of its own");
    assert_eq!(shape.rising.points.len(), 1, "a point on the line");
}

/// The log and a hotkey have connections of their own, and the workspace's is behind here: device
/// time is still read from a record made now, not from the GO's.
#[test]
fn device_time_is_read_from_a_record_made_after_it_moved() {
    let mut s = Screen::workspace();
    audio_cue_of(&mut s, 20.0);
    let cue = cue(&s).id;
    s.key(PLAIN, Key::Space);
    s.advance(1.0);
    let doc = s.window().key;
    for n in 0..400 {
        let name = openlab_core::CueProperty::Name {
            value: format!("take {n}"),
        };
        let client = &mut s.h.state_mut().client;
        client.edit(doc, openlab_app::cues::set(cue, name), None);
    }
    let (reached, log) = s.device_time();
    assert_eq!(reached, Some(common::RATE), "{log}");
}

/// Seven slow advances in a few seconds of show time are each checked, more than the triggers the
/// engine logs in that time; then one that rendered nothing is found out.
#[test]
fn a_slow_advance_that_rendered_nothing_is_found_out_after_many() {
    let mut s = Screen::workspace();
    let engine = s.engine_pid();
    for _ in 0..7 {
        s.advance(0.5);
        s.slow_advance_ended(engine);
    }
    s.asked += common::RATE;
    let checked = std::panic::AssertUnwindSafe(|| s.slow_advance_ended(engine));
    let said = std::panic::catch_unwind(checked).expect_err("it passed");
    let said = said.downcast_ref::<String>().expect("a message");
    assert!(said.contains("did not finish its frames"), "{said}");
}

/// A press on a menu that lies over the graph is the menu's.
#[test]
fn an_item_of_a_menu_over_a_fades_curve_adds_no_point() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Fade", "Curve");
    choose(&mut s, strings::CURVE_SHAPE, "Custom");
    let points = |s: &Screen| match &row(s, 0).kind {
        CueKind::Fade { curve, .. } => curve.rising.points.len(),
        _ => panic!("a Fade"),
    };
    assert_eq!(points(&s), 0);
    let graph = widget(&s, Role::Image, strings::CURVE_RISING);
    let title = s.row_names()[0].clone();
    let at = egui::pos2(graph.center().x, s.row(&title).center().y);
    s.right_click_at(at);
    let over: Vec<Rect> =
        s.h.query_all_by_role(Role::Button)
            .chain(s.h.query_all_by_role(Role::MenuItem))
            .filter(|n| n.rect().width() > 80.0 && n.rect().height() < 40.0)
            .map(|n| n.rect())
            .filter(|r| graph.shrink(4.0).contains(r.center()))
            .collect();
    let item = over.first().copied().expect("the menu reaches the graph");
    s.click_at(item.center(), PLAIN);
    s.settle();
    assert_eq!(points(&s), 0, "a point was added through the menu");
}

/// Opens a field and types over what it holds; typing is not ended.
fn type_unended(s: &mut Screen, name: &str, text: &str) {
    let at = widget(s, Role::TextInput, name).center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text(text);
}

/// As in every box of several lines: Return ends the typing, and Shift-Return is a new line.
#[test]
fn return_ends_the_typing_of_a_sysex_message_and_space_is_go() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "MIDI", "Settings");
    choose(&mut s, strings::MIDI_MESSAGE, "System exclusive (SysEx)");
    s.add_waits(&[30.0]);
    select(&mut s, &[0]);
    let first = s.standby();
    type_unended(&mut s, strings::MIDI_SYSEX, "43 10 3E 0D");
    s.key(PLAIN, Key::Enter);
    s.settle();
    s.key(PLAIN, Key::Space);
    s.until("GO, not a space typed", |s| s.standby() != first);
    let sent = match &row(&s, 0).kind {
        CueKind::Midi { message, .. } => message.sysex.clone(),
        _ => panic!("a MIDI cue"),
    };
    assert!(
        s.standby() != first && sent == "43 10 3E 0D",
        "standing by {:?}, sent {sent:?}, in the box {:?}",
        s.standby(),
        field(&s, strings::MIDI_SYSEX)
    );
}

/// Edit > Format in a Text cue's words: with none selected its items are for the whole cue, its
/// font and colour, one undo step each; with some selected for those words alone, sent at once.
#[test]
fn the_format_menu_styles_a_text_cue_or_the_words_selected_in_it() {
    use strings::{format as f, menu as m};
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    let style = |s: &Screen| match &cue(s).kind {
        CueKind::Text { style, .. } => (**style).clone(),
        _ => panic!("a Text cue"),
    };
    let item = |s: &mut Screen, submenu: &str, item: &str| {
        s.click(m::EDIT);
        s.choose_in_menu(&[f::FORMAT, submenu]);
        s.click_at(s.menu_row(item).row.center(), PLAIN);
        s.settle();
    };
    type_unended(&mut s, strings::TEXT_FIELD, "Act One");
    s.settle();
    let was = style(&s);
    // The font it is in, larger, twice before the engine has answered the first.
    s.key_down(CONTROL, Key::Plus, false);
    s.key_down(CONTROL, Key::Plus, false);
    s.settle();
    let steps = [96.0, 120.0, 144.0, 192.0, 240.0, 300.0];
    let larger: Vec<f64> = steps.into_iter().filter(|v| *v > was.font_size).collect();
    assert_eq!(style(&s).font_size, larger[1], "from {}", was.font_size);
    item(&mut s, f::TEXT, f::ALIGN_RIGHT);
    assert_eq!(style(&s).align, openlab_core::TextAlign::Right);
    // No words are selected, and a cue has no underline of its own.
    s.click(m::EDIT);
    s.choose_in_menu(&[f::FORMAT, f::FONT]);
    assert!(s.menu_item(f::UNDERLINE).accesskit_node().is_disabled());
    s.click_at(s.menu_row(f::BOLD).row.center(), PLAIN);
    s.settle();
    // A new cue's font is bold already.
    assert_eq!(was.font, "Helvetica-Bold");
    assert_eq!(style(&s).font, "Helvetica");
    assert!(style(&s).runs.is_empty());

    for _ in 0..3 {
        s.key(Modifiers::SHIFT, Key::ArrowLeft);
    }
    item(&mut s, f::FONT, f::UNDERLINE);
    item(&mut s, f::FONT, f::SMALLER);
    let runs = style(&s).runs;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!((runs[0].start, runs[0].length), (4, 3));
    assert!(runs[0].underline);
    assert_eq!(runs[0].font_size, Some(larger[0]));
    assert_eq!(style(&s).font_size, larger[1]);

    // Each is a step of its own, undone from the words too.
    undo(&mut s);
    assert_eq!(style(&s).runs[0].font_size, None);
    undo(&mut s);
    assert!(style(&s).runs.is_empty());
    undo(&mut s);
    assert_eq!(style(&s).font, was.font);
    undo(&mut s);
    assert_eq!(style(&s).align, was.align);
    assert_eq!(style(&s).text, "Act One");
}

/// A cue on a key Edit > Format has too is fired by it while notes are typed, and nothing is
/// styled; no other cue can be given such a key.
#[test]
fn a_cues_own_key_wins_over_the_format_menus() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    let id = cue_id(1);
    let mut triggers = s.store().cue(id).unwrap().triggers.clone();
    triggers.hotkey = openlab_app::ui::keys::hotkey(Key::Minus, CONTROL);
    triggers.hotkey_enabled = true;
    s.edit(Command::SetCueProperty {
        id,
        property: CueProperty::Triggers { value: triggers },
    });
    s.settle();
    let at = widget(&s, Role::TextInput, "Notes of the cue standing by");
    s.click_at(at.center(), PLAIN);
    s.type_text("low");
    s.key(CONTROL, Key::A);
    s.key(CONTROL, Key::Minus);
    s.until("it plays", |s| s.store().is_playing());
    s.key(PLAIN, Key::Enter);
    s.settle();
    let cue = s.store().cue(id).unwrap();
    assert_eq!((cue.notes.as_str(), cue.notes_runs.len()), ("low", 0));
}

/// The stage shows them as they are typed; all the typing is one undo step.
#[test]
fn a_text_cues_words_are_sent_as_they_are_typed() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    type_unended(&mut s, strings::TEXT_FIELD, "Act One");
    s.settle();
    assert_eq!(field(&s, strings::TEXT_FIELD), "Act One", "it is typed");
    let CueKind::Text { style, .. } = &cue(&s).kind else {
        panic!("a Text cue")
    };
    assert_eq!(style.text, "Act One", "what the engine has");
    s.key(PLAIN, Key::Escape);
    s.settle();
    undo(&mut s);
    let CueKind::Text { style, .. } = &cue(&s).kind else {
        panic!("a Text cue")
    };
    assert_ne!(style.text, "Act One", "one undo step");
}

#[test]
fn two_text_cues_colours_are_two_undo_steps() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    let colour = |s: &Screen, at: usize| match &row(s, at).kind {
        CueKind::Text { style, .. } => style.text_colour.clone(),
        _ => panic!("a Text cue"),
    };
    // The test machine's fonts lack a glyph of egui's picker; the app itself draws a box for one.
    s.h.ctx
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let was = colour(&s, 0);
    let paint = |s: &mut Screen, at: usize| {
        select(s, &[at]);
        let well = widget(s, Role::ColorWell, strings::TEXT_COLOUR);
        s.click_at(well.center(), PLAIN);
        s.settle();
        // The picker's first number is dragged down.
        let red = s.h.get_all_by_role(Role::SpinButton).next().unwrap().rect();
        s.drag(red.center(), red.center() - egui::vec2(60.0, 0.0));
        s.settle();
        assert_ne!(colour(s, at), was, "a colour is picked");
        s.key(PLAIN, Key::Escape);
        s.settle();
    };
    paint(&mut s, 0);
    paint(&mut s, 1);
    let first = colour(&s, 0);
    s.key(CONTROL, Key::Z);
    s.settle();
    assert_eq!(colour(&s, 1), was, "the second is undone");
    assert_eq!(colour(&s, 0), first, "the first cue keeps its colour");
}

/// Audio cues of files `seconds` long, the last one selected.
fn audio_cues(s: &mut Screen, names: &[String], seconds: f64) {
    let files: Vec<_> = names
        .iter()
        .map(|n| {
            let file = s.dir.path().join(format!("{n}.wav"));
            common::wav(&file, seconds);
            file
        })
        .collect();
    s.drop_files(&files);
    let n = names.len();
    s.until("the lengths", |s| s.store().durations.len() == n);
}

/// Steps down `n` sounds with the key repeating while the engine is busy, Timing & Loops shown:
/// whether the last one's waveform comes.
fn last_waveform_comes(n: usize) -> bool {
    let mut s = Screen::workspace();
    let names: Vec<String> = (0..n).map(|n| format!("s{n:02}")).collect();
    audio_cues(&mut s, &names, 20.0);
    for _ in 0..n {
        s.key(PLAIN, Key::ArrowUp);
    }
    s.settle();
    let first = row(&s, 0).id;
    assert_eq!(s.window().selection.one(), Some(first));
    press(&mut s, Role::Tab, "Timing & Loops");
    let busy = s.pause_engine();
    for _ in 1..n {
        s.key_unanswered(PLAIN, Key::ArrowDown);
    }
    let last = row(&s, n - 1).id;
    assert_eq!(s.window().selection.one(), Some(last), "no answer needed");
    drop(busy);
    let wave = widget(&s, Role::Image, "Waveform");
    for _ in 0..100 {
        s.settle();
        if common::wave_columns(&s, wave) > 200 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// One read is out at a time: more cues passed than the engine queues reads for lose none.
#[test]
fn stepping_quickly_through_cues_still_draws_the_last_ones_waveform() {
    assert!(last_waveform_comes(6), "few enough for the engine's queue");
    assert!(last_waveform_comes(16), "more than the engine's queue");
}

/// A read decodes the whole file, which a running show must not pay for.
#[test]
fn show_mode_reads_no_waveform() {
    let mut s = Screen::workspace();
    audio_cues(&mut s, &["a".to_owned(), "b".to_owned()], 4.0);
    select(&mut s, &[0]);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::Button, strings::POP_OUT);
    let key = s.window().key;
    let client = &mut s.h.state_mut().client;
    client.tell(
        key,
        openlab_core::protocol::Request::SetShowMode { on: true },
    );
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.key(PLAIN, Key::Space);
    s.settle();
    let second = row(&s, 1).id;
    assert_eq!(s.window().selection.one(), Some(second), "GO moved on");
    let wave = widget(&s, Role::Image, "Waveform");
    for _ in 0..20 {
        s.settle();
        s.advance(0.05);
    }
    let columns = common::wave_columns(&s, wave);
    assert!(
        columns < 50,
        "{columns} columns of a file read in Show Mode"
    );
}

#[test]
fn a_slice_marker_dragged_past_its_neighbour_stops_beside_it() {
    let mut s = Screen::workspace();
    audio_cue_of(&mut s, 10.0);
    s.settle();
    press(&mut s, Role::Tab, "Timing & Loops");
    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 10.0 * wave.width();
    let y = wave.center().y;
    for t in [2.0, 5.0] {
        s.click_at(egui::pos2(x(t), y), PLAIN);
        press(&mut s, Role::Button, "New Slice");
    }
    assert_eq!(timing(&s).slices.len(), 2);
    let second = timing(&s).slices[1].time;
    s.drag(egui::pos2(x(2.0), y), egui::pos2(x(6.0), y));
    s.settle();
    let first = timing(&s).slices[0].time;
    assert!((first - (second - 0.05)).abs() < 0.002, "{first}");
}

#[test]
fn a_start_trim_dragged_past_a_slice_stops_beside_it() {
    let mut s = Screen::workspace();
    audio_cue_of(&mut s, 10.0);
    s.settle();
    press(&mut s, Role::Tab, "Timing & Loops");
    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 10.0 * wave.width();
    let y = wave.center().y;
    s.click_at(egui::pos2(x(5.0), y), PLAIN);
    press(&mut s, Role::Button, "New Slice");
    let mark = timing(&s).slices[0].time;
    s.drag(egui::pos2(x(0.0) + 1.0, y), egui::pos2(x(6.0), y));
    s.settle();
    let start = timing(&s).start;
    let refused = s.shows(strings::TRIM_SLICES);
    assert!(
        (start - (mark - 0.05)).abs() < 0.002,
        "{start}, refused: {refused}"
    );
}

/// Silence is typed as the field shows it.
#[test]
fn minus_inf_is_a_duck_level() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    select(&mut s, &[0]);
    press(&mut s, Role::Tab, "Triggers");
    press(&mut s, Role::CheckBox, strings::DUCK_OTHERS);
    type_unended(&mut s, strings::DUCK_LEVEL, "-inf");
    s.key(PLAIN, Key::Enter);
    s.settle();
    assert_eq!(row(&s, 0).duck_others.db, openlab_core::SILENCE_DB);
}

/// An Audio cue with a Wait after it, its Levels tab shown and a box of the board pressed.
fn level_board_pressed() -> (Screen, openlab_core::CueId) {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    s.add_waits(&[1.0]);
    let first = s.row_names()[0].clone();
    s.click_at(s.row(&first).center(), PLAIN);
    s.settle();
    let audio = s.window().selection.one().unwrap();
    press(&mut s, Role::Tab, "Levels");
    let at = widget(&s, Role::SpinButton, "Main level").center();
    s.click_at(at, PLAIN);
    (s, audio)
}

/// Return at a question only answers it, though the level board under it has the keys: no box
/// opens, and the next Space is GO. The board has its keys again after.
#[test]
fn return_at_a_question_over_the_level_board_opens_no_box_and_space_is_go() {
    let (mut s, audio) = level_board_pressed();
    s.menu(strings::menu::HELP, strings::HELP_ITEM);
    assert!(s.shows(strings::OK));
    s.key(PLAIN, Key::Enter);
    assert!(!s.shows(strings::OK), "the question is answered");
    let row = s.standby();
    s.key(PLAIN, Key::ArrowDown);
    assert_eq!(s.standby(), row, "the board has its keys again");
    s.key(PLAIN, Key::Space);
    s.until("it plays", |s| {
        s.store().state(audio).state == WireCueState::Running
    });
}

/// Delete at a question over a fade's chosen point leaves the point, on every graph.
#[test]
fn delete_at_a_question_leaves_a_fades_chosen_point() {
    for (name, (chosen, points)) in chosen_fade_points() {
        let mut s = chosen();
        let before = points(&s);
        s.menu(strings::menu::HELP, strings::HELP_ITEM);
        s.key(PLAIN, Key::Delete);
        s.settle();
        assert_eq!(points(&s), before, "{name}");
    }
}

/// While the level board has the arrows and Delete, Copy and Paste are still the cues'.
#[test]
fn copy_and_paste_are_the_cues_while_the_level_board_has_the_keys() {
    let (mut s, _) = level_board_pressed();
    let rows = s.row_names().len();
    s.copy();
    s.paste();
    assert_eq!(s.row_names().len(), rows + 1);
}

// Cues aimed at a cue list or cart (issue #1010): each flow of the issue by its number.

const EFFECTS: CueListId = CueListId(uuid::Uuid::from_u128(0xE));
const SPOTS: CueListId = CueListId(uuid::Uuid::from_u128(0x5));

fn numbered(id: CueListId, number: Option<&str>) -> Command {
    Command::SetCueListNumber {
        id,
        number: number.map(str::to_owned),
    }
}

/// A workspace with the cues `add` names, the list "Effects" (number E) and the cart "Spots"
/// (number S), its sidebar shown.
fn with_lists(add: &[&str]) -> Screen {
    lists_in(Screen::workspace(), add)
}

fn lists_in(mut s: Screen, add: &[&str]) -> Screen {
    for add in add {
        press(&mut s, Role::Button, add);
        // A new cue is aimed at the one selected where it can be.
        let made = cue(&s).id;
        s.edit(Command::SetCueProperty {
            id: made,
            property: CueProperty::Target { value: None },
        });
    }
    for command in [
        Command::AddCueList {
            index: 1,
            id: EFFECTS,
            name: "Effects".into(),
        },
        numbered(EFFECTS, Some("E")),
        Command::AddCart {
            index: 2,
            id: SPOTS,
            name: "Spots".into(),
            grid: openlab_core::CartGrid::default(),
        },
        numbered(SPOTS, Some("S")),
    ] {
        s.edit(command);
    }
    s.menu(strings::menu::VIEW, strings::menu::SIDEBAR);
    s.settle();
    s
}

fn aimed_at(s: &Screen, at: usize) -> Option<openlab_core::CueId> {
    row(s, at).kind.target()
}

fn title_of(s: &Screen, at: usize) -> String {
    openlab_app::cues::title(s.store(), row(s, at))
}

fn cell_at(s: &Screen, at: usize, column: Field) -> egui::Pos2 {
    s.cell(&title_of(s, at), column)
}

fn target_cell(s: &Screen, at: usize) -> String {
    s.cell_words(&title_of(s, at), Field::Target)
}

fn is_broken(s: &Screen, at: usize) -> bool {
    s.store().state(row(s, at).id).state == WireCueState::Broken
}

/// Types in a row's Target cell; `None` leaves it as it opens. Return ends it.
fn type_target(s: &mut Screen, at: usize, text: Option<&str>) {
    let cell = cell_at(s, at, Field::Target);
    // Apart from the click before it, or the two would be a triple click with it.
    for _ in 0..60 {
        s.frame();
    }
    s.double_click_at(cell);
    assert!(s.window().editing.is_some(), "no field opened");
    if let Some(text) = text {
        s.type_text(text);
    }
    s.key(PLAIN, Key::Enter);
    assert!(s.window().editing.is_none());
    s.settle();
}

fn list_row(s: &Screen, name: &str) -> egui::Pos2 {
    widget(s, Role::ListItem, name).center()
}

/// Whether a box as a drop on a Target cell draws is drawn round `at`.
fn is_outlined(s: &Screen, at: egui::Pos2) -> bool {
    s.h.output()
        .shapes
        .iter()
        .any(|clipped| match &clipped.shape {
            egui::Shape::Rect(r) => {
                r.stroke.width == 2.0 && r.rect.contains(at) && r.rect.height() < 40.0
            }
            _ => false,
        })
}

/// Carries a sidebar list to `to` and lets it go; whether a cell was outlined just before.
fn carry_list(s: &mut Screen, name: &str, to: egui::Pos2) -> bool {
    let from = list_row(s, name);
    s.point(from);
    s.button(from, true);
    for part in [0.3, 0.6, 1.0] {
        s.point(from + (to - from) * part);
    }
    s.frame();
    let outlined = is_outlined(s, to);
    s.button(to, false);
    s.settle();
    outlined
}

#[test]
fn t1_and_t3_a_lists_or_carts_number_typed_in_the_target_cell_is_the_target() {
    let mut s = with_lists(&["Start"]);
    for (number, name, id) in [("E", "Effects", EFFECTS), ("S", "Spots", SPOTS)] {
        assert_eq!(target_cell(&s, 0), strings::NO_TARGET);
        assert!(is_broken(&s, 0));
        type_target(&mut s, 0, Some(number));
        assert_eq!(target_cell(&s, 0), number);
        assert_eq!(aimed_at(&s, 0), Some(id.as_target()));
        assert!(!is_broken(&s, 0));
        assert!(title_of(&s, 0).ends_with(name), "{}", title_of(&s, 0));
        undo(&mut s);
        s.settle();
    }
    assert_eq!(target_cell(&s, 0), strings::NO_TARGET);
}

#[test]
fn t2_a_lists_number_typed_in_the_inspector_and_cleared() {
    let mut s = with_lists(&["Start"]);
    select(&mut s, &[0]);
    fill(&mut s, "Target", "E");
    s.settle();
    assert_eq!(field(&s, "Target"), "E");
    let beside = widget(&s, Role::TextInput, "Target");
    let name = |s: &Screen| {
        let words = s.drawn_words().into_iter();
        words
            .filter(|(_, at, _)| beside.y_range().contains(at.y) && at.x > beside.right())
            .map(|(text, ..)| text)
            .collect::<String>()
    };
    assert_eq!(name(&s), "Effects");
    press(&mut s, Role::Button, strings::CLEAR_TARGET);
    assert_eq!(name(&s), strings::TARGET_NONE);
    assert_eq!(target_cell(&s, 0), strings::NO_TARGET);
    assert!(is_broken(&s, 0));
}

#[test]
fn t4_a_list_dragged_from_the_sidebar_onto_a_target_cell_is_the_target() {
    let mut s = with_lists(&["Memo", "Start"]);
    s.edit(numbered(EFFECTS, None));
    let order = s.row_names().len();
    let shown = s.window().list;
    let lists: Vec<_> = s
        .store()
        .workspace()
        .cue_lists
        .iter()
        .map(|l| l.id)
        .collect();
    let cell = cell_at(&s, 1, Field::Target);
    assert!(carry_list(&mut s, "Effects", cell), "the cell is outlined");
    assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()));
    let words = target_cell(&s, 1);
    let name = words.trim_end_matches('\u{2026}');
    assert!(!name.is_empty() && "Effects".starts_with(name), "{words}");
    assert_eq!(s.window().list, shown, "the list on screen stays");
    assert_eq!(s.row_names().len(), order);
    let now: Vec<_> = s
        .store()
        .workspace()
        .cue_lists
        .iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(now, lists);
    undo(&mut s);
    s.settle();
    assert_eq!(aimed_at(&s, 1), None);
    // A press that does not move chooses the list, as before.
    let at = list_row(&s, "Effects");
    s.click_at(at, PLAIN);
    s.settle();
    assert_eq!(s.window().list, EFFECTS);
}

/// The same onto a list window's cell, over the list the workspace window shows.
#[test]
fn t4_a_list_is_dragged_into_a_list_window() {
    let mut s = with_lists(&["Start"]);
    let start = row(&s, 0).id;
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    let at = list_row(&s, "Effects");
    s.click_at(at, PLAIN);
    s.settle();
    let title = openlab_app::cues::title(s.store(), s.store().cue(start).unwrap());
    let cell = s.cell(&title, Field::Target);
    assert!(carry_list(&mut s, "Spots", cell));
    let target = s.store().cue(start).unwrap().kind.target();
    assert_eq!(target, Some(SPOTS.as_target()));
}

#[test]
fn t5_a_list_dropped_anywhere_else_changes_nothing() {
    let mut s = with_lists(&["Memo", "Devamp", "Target", "Start"]);
    let before = s.store().workspace().clone();
    let last = s.row(&title_of(&s, 3));
    let places = [
        cell_at(&s, 3, Field::Name),
        last.center_top(),
        last.center_bottom() + egui::vec2(0.0, 30.0),
        cell_at(&s, 0, Field::Target),
        cell_at(&s, 1, Field::Target),
        cell_at(&s, 2, Field::Target),
    ];
    for at in places {
        assert!(!carry_list(&mut s, "Effects", at), "{at:?}");
        assert_eq!(*s.store().workspace(), before, "{at:?}");
        assert!(s.window().new_drag.is_none());
    }
}

/// Esc lets the list go with nothing changed (and panics, as everywhere).
#[test]
fn t5_esc_ends_the_drag_of_a_list() {
    let mut s = with_lists(&["Start"]);
    let from = list_row(&s, "Effects");
    let to = cell_at(&s, 0, Field::Target);
    s.point(from);
    s.button(from, true);
    s.point(from + (to - from) * 0.5);
    s.point(to);
    s.key(PLAIN, Key::Escape);
    s.button(to, false);
    s.settle();
    assert_eq!(aimed_at(&s, 0), None);
}

/// The lists' and carts' names in the workspace's order, as the sidebar's rows are read down it.
fn list_order(s: &Screen) -> Vec<String> {
    let lists = &s.store().workspace().cue_lists;
    let names: Vec<_> = lists.iter().map(|l| l.name.clone()).collect();
    let tops: Vec<_> = names.iter().map(|n| list_row(s, n).y).collect();
    assert!(tops.is_sorted(), "drawn in that order: {tops:?}");
    names
}

/// The height of the line that shows where a carried list goes; `None` with none drawn.
fn place_line(s: &Screen) -> Option<f32> {
    let left = s.at(strings::NEW_LIST).left() - 1.0;
    s.h.output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::LineSegment { points, stroke } => (stroke.width == 2.0
                && points[0].x > left
                && points[0].y == points[1].y
                && points[1].x - points[0].x > 100.0)
                .then_some(points[0].y),
            _ => None,
        })
}

/// Picks a sidebar list up and holds it at `to`.
fn hold_list(s: &mut Screen, name: &str, to: egui::Pos2) {
    let from = list_row(s, name);
    s.point(from);
    s.button(from, true);
    for part in [0.3, 0.6, 1.0] {
        s.point(from + (to - from) * part);
    }
    s.frame();
}

/// A list or cart is dragged up or down the sidebar to where the line shows, the ends too: one
/// undo step. The list on screen, the playheads, GO's list and what plays stay.
#[test]
fn a_list_is_dragged_to_another_place_in_the_sidebar() {
    let mut s = with_lists(&["Wait", "Memo"]);
    let waiting = row(&s, 0).id;
    s.edit(Command::SetCueProperty {
        id: waiting,
        property: CueProperty::Duration { value: 60.0 },
    });
    let main = s.window().list;
    let first = s.store().list(main).unwrap().name.clone();
    select(&mut s, &[0]);
    s.key(PLAIN, Key::Space);
    s.advance(1.0);
    assert_eq!(s.store().state(waiting).state, WireCueState::Running);
    let kept = |s: &Screen| {
        let store = s.store();
        assert_eq!(store.state(waiting).state, WireCueState::Running);
        let heads = [main, EFFECTS, SPOTS].map(|l| store.playhead(l));
        (s.window().list, store.go_from(main), heads, s.selected())
    };
    let before = kept(&s);
    let half = egui::vec2(0.0, 9.0);

    // Up to the top.
    let top = list_row(&s, &first) - half;
    hold_list(&mut s, "Spots", top);
    let line = place_line(&s).expect("a line shows where");
    assert!((line - top.y).abs() < 4.0, "{line} for {top:?}");
    s.button(top, false);
    s.settle();
    assert_eq!(list_order(&s), ["Spots", first.as_str(), "Effects"]);
    assert_eq!(kept(&s), before);
    assert_eq!(place_line(&s), None);

    // Down one, and to the end, in the empty room under the last.
    let below = list_row(&s, &first) + half;
    carry_list(&mut s, "Spots", below);
    assert_eq!(list_order(&s), [first.as_str(), "Spots", "Effects"]);
    let end = list_row(&s, "Effects") + egui::vec2(0.0, 60.0);
    carry_list(&mut s, &first, end);
    assert_eq!(list_order(&s), ["Spots", "Effects", first.as_str()]);
    assert_eq!(kept(&s), before);

    // Each was one step.
    undo(&mut s);
    s.settle();
    assert_eq!(list_order(&s), [first.as_str(), "Spots", "Effects"]);
    undo(&mut s);
    undo(&mut s);
    s.settle();
    assert_eq!(list_order(&s), [first.as_str(), "Effects", "Spots"]);
    s.key(CONTROL | Modifiers::SHIFT, Key::Z);
    s.settle();
    assert_eq!(list_order(&s), ["Spots", first.as_str(), "Effects"]);
    assert_eq!(kept(&s), before);
}

/// A list's menu acts on the list it came up on once that was put in another place, and a cue aimed
/// at a list is copied and pasted with that target.
#[test]
fn a_moved_lists_menu_copies_and_pastes_a_cue_aimed_at_a_list() {
    use openlab_app::ui::actions::Action;
    let mut s = with_lists(&["Start"]);
    type_target(&mut s, 0, Some("S"));
    let main = s.window().list;
    let first = s.store().list(main).unwrap().name.clone();
    let end = list_row(&s, "Spots") + egui::vec2(0.0, 60.0);
    carry_list(&mut s, &first, end);
    assert_eq!(list_order(&s), ["Effects", "Spots", first.as_str()]);
    let at = list_row(&s, &first);
    s.right_click_at(at);
    s.choose_in_menu(&[strings::action(Action::Copy)]);
    let at = list_row(&s, "Effects");
    s.right_click_at(at);
    s.choose_in_menu(&[strings::action(Action::Paste)]);
    // The system answers the menu's paste with what is on the clipboard.
    s.paste();
    s.settle();
    let targets = |s: &Screen, list| -> Vec<_> {
        let list = s.store().list(list).unwrap();
        list.cues.iter().map(|c| c.kind.target()).collect()
    };
    assert_eq!(targets(&s, EFFECTS), [Some(SPOTS.as_target())]);
    assert_eq!(targets(&s, main), [Some(SPOTS.as_target())]);
    assert_eq!(list_order(&s), ["Effects", "Spots", first.as_str()]);
}

/// Let go where it stands, outside the lists, after Esc, or with the other button, a list stays;
/// nothing is an edit. In Show Mode it is not picked up, and one held as Show Mode comes on is
/// let go.
#[test]
fn a_carried_list_that_lands_nowhere_changes_nothing() {
    use openlab_app::ui::actions::Action;
    let mut s = with_lists(&["Memo"]);
    let before = s.store().workspace().clone();
    let revision = s.store().revision();
    let same = |s: &Screen, what: &str| {
        assert_eq!(*s.store().workspace(), before, "{what}");
        assert_eq!(s.store().revision(), revision, "{what}");
        assert!(s.window().new_drag.is_none(), "{what}");
        assert_eq!(place_line(s), None, "{what}");
    };
    let effects = list_row(&s, "Effects");
    let up = list_row(&s, "Spots") + egui::vec2(0.0, 8.0);
    for dy in [-9.0, 9.0] {
        let at = effects + egui::vec2(0.0, dy);
        carry_list(&mut s, "Effects", at);
        same(&s, "where it stands");
    }
    let tabs = s.at(strings::NEW_LIST).center();
    for at in [tabs, cell_at(&s, 0, Field::Name)] {
        hold_list(&mut s, "Effects", at);
        assert_eq!(place_line(&s), None, "{at:?}");
        s.button(at, false);
        s.settle();
        same(&s, "outside the lists");
    }

    hold_list(&mut s, "Effects", up);
    assert!(place_line(&s).is_some());
    s.key(PLAIN, Key::Escape);
    assert_eq!(place_line(&s), None);
    s.button(up, false);
    s.settle();
    same(&s, "Esc");

    hold_list(&mut s, "Effects", up);
    for pressed in [true, false] {
        s.h.event(egui::Event::PointerButton {
            pos: up,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: PLAIN,
        });
        s.frame();
    }
    assert!(!s.shows(strings::RENAME), "no menu while it is carried");
    assert!(place_line(&s).is_some(), "still held");
    s.key(PLAIN, Key::Escape);
    s.button(up, false);
    s.settle();
    same(&s, "the other button");

    // Show Mode comes on under the drag, from elsewhere.
    hold_list(&mut s, "Effects", up);
    let on = openlab_core::protocol::Request::SetShowMode { on: true };
    let key = s.window().key;
    s.h.state_mut().client.tell(key, on);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.frame();
    assert_eq!(place_line(&s), None);
    s.button(up, false);
    s.settle();
    same(&s, "Show Mode came on");
    hold_list(&mut s, "Effects", up);
    assert_eq!(place_line(&s), None);
    s.button(up, false);
    s.settle();
    same(&s, "in Show Mode");
    s.click(strings::action(Action::EditMode));
    s.until("Edit Mode", |s| !s.store().document.show_mode);
    carry_list(&mut s, "Effects", up);
    assert_eq!(list_order(&s)[2], "Effects", "and in Edit Mode it moves");
}

/// An open list goes with the cues shown under it: a place is above it or below its last cue,
/// never between them. A cue dragged from the list or a type over the lists moves none.
#[test]
fn a_list_is_put_above_or_below_an_open_list_never_in_it() {
    let mut s = with_lists(&["Memo", "Memo", "Memo", "Memo"]);
    let main = s.window().list;
    let first = s.store().list(main).unwrap().name.clone();
    s.click(&strings::sidebar_open_list(&first));
    s.settle();
    let head = list_row(&s, &first);
    let cue_row = |n: f32| head + egui::vec2(0.0, 20.0 * n);
    assert!((list_row(&s, "Effects").y - cue_row(5.0).y).abs() < 1.0);
    for (at, line) in [(1.0, -10.0), (4.0, 90.0)] {
        hold_list(&mut s, "Spots", cue_row(at));
        let shown = place_line(&s).unwrap();
        assert!((shown - (head.y + line)).abs() < 2.0, "{shown} at {at}");
        s.key(PLAIN, Key::Escape);
        s.button(cue_row(at), false);
        s.settle();
    }
    carry_list(&mut s, "Spots", cue_row(1.0));
    assert_eq!(list_order(&s), ["Spots", first.as_str(), "Effects"]);
    // The open one itself, with its cues.
    let end = list_row(&s, "Effects") + egui::vec2(0.0, 8.0);
    carry_list(&mut s, &first, end);
    assert_eq!(list_order(&s), ["Spots", "Effects", first.as_str()]);
    assert_eq!(s.store().list(main).unwrap().cues.len(), 4);
    assert!(s.window().sidebar_open.contains(&main));

    let before = s.store().workspace().clone();
    let to = list_row(&s, "Effects");
    s.drag(cell_at(&s, 1, Field::Name), to);
    assert_eq!(*s.store().workspace(), before, "a cue is no list");
    assert_eq!(place_line(&s), None);
}

/// Another person's edits to the lists while one is carried: it goes where the line is among the
/// lists there are now, and one deleted meanwhile goes nowhere.
#[test]
fn the_lists_change_while_one_is_carried() {
    let mut s = with_lists(&["Memo"]);
    let first = s.store().workspace().cue_lists[0].name.clone();
    let at = list_row(&s, "Effects") - egui::vec2(0.0, 9.0);
    hold_list(&mut s, "Spots", at);
    let new = CueListId(uuid::Uuid::from_u128(77));
    s.edit(Command::AddCueList {
        index: 0,
        id: new,
        name: "Preset".into(),
    });
    s.frame();
    let line = place_line(&s).expect("still carried");
    let (above, below) = (list_row(&s, "Preset"), list_row(&s, &first));
    assert!(above.y < line && line < below.y, "{line}");
    s.button(at, false);
    s.settle();
    let order = ["Preset", "Spots", first.as_str(), "Effects"];
    assert_eq!(list_order(&s), order);

    let top = list_row(&s, "Preset") - egui::vec2(0.0, 9.0);
    hold_list(&mut s, "Spots", top);
    s.edit(Command::RemoveCueList { id: SPOTS });
    s.frame();
    assert_eq!(place_line(&s), None);
    let before = s.store().workspace().clone();
    s.button(top, false);
    s.settle();
    assert_eq!(*s.store().workspace(), before);
}

/// More lists than the sidebar shows, in the least window: held at the foot the lists scroll until
/// the last, held at the top until the first, and a list goes to either end.
#[test]
fn the_sidebar_scrolls_while_a_list_is_carried_in_the_least_window() {
    let mut s = with_lists(&["Memo"]);
    for n in 0..30u128 {
        s.edit(Command::AddCueList {
            index: 3,
            id: CueListId(uuid::Uuid::from_u128(500 + n)),
            name: format!("Extra {n}"),
        });
    }
    s.h.set_size(MIN_SIZE);
    s.frame();
    s.settle();
    let first = s.store().workspace().cue_lists[0].name.clone();
    let foot = s.at(strings::NEW_LIST).top() - 8.0;
    let top = s.at(&strings::lists_tab(32, 1)).bottom() + 8.0;
    let x = list_row(&s, "Effects").x;
    for (name, y, last) in [("Effects", foot - 6.0, true), ("Effects", top + 6.0, false)] {
        let to = egui::pos2(x, y);
        hold_list(&mut s, name, to);
        for _ in 0..240 {
            s.frame();
        }
        let line = place_line(&s).expect("the end's line");
        assert!((top - 1.0..=foot + 1.0).contains(&line), "{line}");
        s.button(to, false);
        s.settle();
        let lists = &s.store().workspace().cue_lists;
        let end = if last { lists.last() } else { lists.first() };
        assert_eq!(end.unwrap().name, name);
    }
    assert_eq!(s.store().workspace().cue_lists[1].name, first);
}

#[test]
fn t6_a_devamp_and_a_target_cue_refuse_a_list() {
    let mut s = with_lists(&["Devamp", "Target", "Audio", "Start"]);
    for (at, held) in [(0, "3"), (1, "4")] {
        select(&mut s, &[at]);
        for shown in [strings::NO_TARGET, held] {
            if shown == held {
                fill(&mut s, "Target", held);
                s.settle();
                assert!(!s.shows(strings::WRONG_TARGET));
            }
            let before = aimed_at(&s, at);
            assert_eq!(before.is_some(), shown == held);
            fill(&mut s, "Target", "E");
            assert!(s.shows(strings::WRONG_TARGET));
            assert_eq!(target_cell(&s, at), shown);
            assert_eq!(aimed_at(&s, at), before);
        }
    }
}

#[test]
fn t7_one_number_on_a_cue_and_a_list() {
    let mut s = with_lists(&["Memo", "Start"]);
    s.edit(numbered(EFFECTS, Some("1")));
    let memo = row(&s, 0).id;
    type_target(&mut s, 1, Some("1"));
    assert_eq!(aimed_at(&s, 1), Some(memo));
    let cell = cell_at(&s, 1, Field::Target);
    assert!(carry_list(&mut s, "Effects", cell));
    assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()));
    // By its name, for the number means the cue, which it can still be typed for.
    let words = target_cell(&s, 1);
    assert!(words.starts_with("Ef"), "{words}");
    type_target(&mut s, 1, None);
    assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()));
    type_target(&mut s, 1, Some("1"));
    assert_eq!(aimed_at(&s, 1), Some(memo));
}

#[test]
fn t8_the_cell_and_the_name_follow_the_lists_name_and_number() {
    let mut s = with_lists(&["Start"]);
    type_target(&mut s, 0, Some("E"));
    s.edit(Command::RenameCueList {
        id: EFFECTS,
        name: "Storm".into(),
    });
    s.edit(numbered(EFFECTS, Some("20")));
    assert_eq!(target_cell(&s, 0), "20");
    assert!(title_of(&s, 0).ends_with("Storm"));
    s.edit(numbered(EFFECTS, None));
    assert!(target_cell(&s, 0).starts_with("St"));
}

/// A list put above Main while its cue plays: the target reads as before, the sound goes on, and every
/// playhead stays.
#[test]
fn t9_lists_put_in_another_order_while_one_plays() {
    let show = Lists::new();
    let own = show.main();
    let main = vec![
        acting(1, "Storm", "start", EFFECTS.as_target()),
        wait_of(2, "After", 60.0),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    go(&mut s);
    let begun = s.store().started(cue_id(RAIN));
    s.edit(Command::MoveCueList {
        id: EFFECTS,
        index: 0,
    });
    assert_eq!(s.store().workspace().cue_lists[0].id, EFFECTS);
    assert!(list_order(&s).starts_with(&["Effects".to_owned()]));
    assert_eq!(s.cell_words("Storm", Field::Target), "E");
    assert_eq!(s.window().list, own);
    let stands = [
        ("Rain", "playing"),
        ("Thunder", "standing by"),
        ("After", "standing by"),
    ];
    rows_say(&s, &stands);
    sounds_at(&mut s, RAIN, 0.0);
    assert_eq!(s.store().started(cue_id(RAIN)), begun, "not started again");
    go(&mut s);
    rows_say(&s, &[("After", "playing")]);
}

/// The list goes while its cue plays: the sound stops, a Start and a Fade aimed at it are broken, for a
/// target that is gone, in their rows and in Warnings; Undo mends both.
#[test]
fn t10_the_list_deleted_and_brought_back() {
    let show = Lists::new();
    let main = vec![
        acting(1, "Storm", "start", EFFECTS.as_target()),
        show.fade(2, EFFECTS, -20.0, false),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    go(&mut s);
    rows_say(&s, &[("Rain", "playing")]);
    let at = list_row(&s, "Effects");
    s.right_click_at(at);
    s.click(strings::DELETE_LIST);
    s.click(strings::action(openlab_app::ui::actions::Action::Delete));
    s.until("the list is gone", |s| s.store().list(EFFECTS).is_none());
    s.advance(0.1);
    assert!(!s.store().is_playing());
    for title in ["Storm", "Fade"] {
        assert_eq!(s.cell_words(title, Field::Target), strings::NO_TARGET);
        assert!(says(&s, title).starts_with("broken"), "{title}");
        assert!(warned(&mut s, title) > 0, "{title}");
        click_row(&mut s, title);
        assert!(s.shows(strings::TARGET_GONE), "{title}");
    }
    undo(&mut s);
    s.settle();
    for title in ["Storm", "Fade"] {
        assert_eq!(s.cell_words(title, Field::Target), "E");
        assert!(!says(&s, title).starts_with("broken"), "{title}");
        assert_eq!(warned(&mut s, title), 0, "{title}");
    }
}

#[test]
fn t11_showing_a_target_that_is_a_list_chooses_the_list() {
    let mut s = with_lists(&["Memo", "Start"]);
    type_target(&mut s, 1, Some("E"));
    let main = s.window().list;
    select(&mut s, &[1]);
    let head = s.store().playhead(main);
    for by_button in [true, false] {
        if by_button {
            press(&mut s, Role::Button, strings::SHOW_TARGET);
        } else {
            s.menu(strings::menu::TOOLS, strings::menu::JUMP_TO_TARGETS);
            s.settle();
        }
        assert_eq!(s.window().list, EFFECTS);
        assert_eq!(s.window().inspected_list(), Some(EFFECTS));
        let node = s.h.get_by_role_and_label(Role::ListItem, "Effects");
        assert_eq!(
            node.accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True)
        );
        assert_eq!(s.store().playhead(main), head, "no playhead moves");
        let back = list_row(&s, &s.store().list(main).unwrap().name.clone());
        s.click_at(back, PLAIN);
        s.settle();
        select(&mut s, &[1]);
    }
}

#[test]
fn t12_a_long_list_name_is_cut_at_the_least_window() {
    let mut s = with_lists(&["Start"]);
    type_target(&mut s, 0, Some("E"));
    s.edit(Command::RenameCueList {
        id: EFFECTS,
        name: "Thunder, rain and wind effects for the whole of the second act and the storm".into(),
    });
    s.edit(numbered(EFFECTS, None));
    s.h.set_size(openlab_app::ui::window::MIN_SIZE);
    s.frame();
    s.settle();
    select(&mut s, &[0]);
    let cell = target_cell(&s, 0);
    assert!(
        cell.starts_with("Th") && cell.ends_with('\u{2026}'),
        "{cell}"
    );
    let title = title_of(&s, 0);
    let column = openlab_app::ui::cue_list::column(s.row(&title), Field::Target, false);
    let beside = widget(&s, Role::TextInput, "Target");
    let clear = widget(&s, Role::Button, strings::CLEAR_TARGET);
    let drawn = s.drawn();
    let names = drawn.iter().filter(|(text, _)| text.starts_with("Th"));
    let (mut in_cell, mut in_row) = (0, 0);
    for (text, rect) in names {
        if column.contains(rect.center()) {
            in_cell += 1;
            // The column's place goes by the system font's times, its width does not.
            assert!(rect.width() <= column.width(), "{text} {rect}");
            let over = drawn.iter().find(|(other, at)| {
                !other.is_empty() && other != text && at.shrink(1.0).intersects(*rect)
            });
            assert!(over.is_none(), "{text} {rect} over {over:?}");
        } else if beside.y_range().contains(rect.center().y) {
            in_row += 1;
            assert!(rect.left() >= beside.right() && rect.right() <= clear.left());
        }
    }
    assert_eq!((in_cell, in_row), (1, 1));
}

#[test]
fn t13_several_cues_selected() {
    let mut s = with_lists(&["Stop", "Stop", "Stop"]);
    select(&mut s, &[0, 1, 2]);
    let cell = cell_at(&s, 1, Field::Target);
    assert!(carry_list(&mut s, "Effects", cell));
    let aims = |s: &Screen| [0, 1, 2].map(|at| aimed_at(s, at));
    let effects = Some(EFFECTS.as_target());
    assert_eq!(aims(&s), [None, effects, None]);
    assert_eq!(s.selected().len(), 3);
    fill(&mut s, "Target", "S");
    s.settle();
    assert_eq!(aims(&s), [Some(SPOTS.as_target()); 3]);
    undo(&mut s);
    s.settle();
    assert_eq!(aims(&s), [None, effects, None]);
}

#[test]
fn d8_a_fade_aimed_at_a_list_has_a_group_fades_tabs_and_controls() {
    let mut s = with_lists(&["Group", "Fade"]);
    select(&mut s, &[1]);
    fill(&mut s, "Target", "1");
    s.settle();
    let tabs = |s: &Screen| {
        let tabs = s.h.query_all_by_role(Role::Tab);
        tabs.filter_map(|t| t.accesskit_node().label())
            .collect::<Vec<_>>()
    };
    let controls = |s: &mut Screen| {
        press(s, Role::Tab, "Levels");
        let all = [Role::TextInput, Role::Button, Role::CheckBox, Role::Slider];
        let mut named: Vec<String> = all
            .into_iter()
            .flat_map(|role| s.h.query_all_by_role(role))
            .filter(|n| s.window().below_go.contains(n.rect().center()))
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        named.sort();
        press(s, Role::Tab, "Basics");
        named
    };
    let group = (tabs(&s), controls(&mut s));
    assert!(group.0.iter().any(|t| t == "Levels"));
    assert!(!group.0.iter().any(|t| t == "Geometry" || t == "Audio FX"));
    fill(&mut s, "Target", "E");
    s.settle();
    assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()));
    assert_eq!((tabs(&s), controls(&mut s)), group);
    // With only a rate or an input's level to fade there is nothing on a list for it to do.
    let id = row(&s, 1).id;
    let cases = [
        (Some(-20.0), true, None, false),
        (None, true, None, true),
        (None, false, Some(-20.0), true),
    ];
    for (main, on, input, broken) in cases {
        let levels = serde_json::json!({
            "master_db": main, "output_db": [], "crosspoints": [], "input_db": [input],
        });
        let rate = serde_json::json!({ "on": on, "to": 2.0 });
        let fields = [("levels".to_owned(), levels), ("rate".to_owned(), rate)];
        s.edit(Command::SetCueProperty {
            id,
            property: CueProperty::KindFields {
                value: serde_json::Map::from_iter(fields),
            },
        });
        assert_eq!(is_broken(&s, 1), broken, "main {main:?}, input {input:?}");
        let words = says(&s, &title_of(&s, 1));
        assert_eq!(words.starts_with("broken"), broken, "{words}");
    }
}

#[test]
fn x1_show_mode_refuses_a_list_as_a_target_and_still_shows_it() {
    let mut s = with_lists(&["Start", "Fade"]);
    let rain = common::cue(0x99, CueKind::Wait { duration: 60.0 });
    let (rain_id, at) = (
        rain.id,
        Position {
            list: EFFECTS,
            parent: None,
            index: 0,
        },
    );
    s.edit(Command::AddCue {
        at,
        cue: rain,
        auto_number: false,
    });
    let fade = row(&s, 1).id;
    let levels = serde_json::json!({ "master_db": -20.0, "output_db": [], "crosspoints": [] });
    s.edit(Command::SetCueProperty {
        id: fade,
        property: CueProperty::KindFields {
            value: serde_json::Map::from_iter([("levels".to_owned(), levels)]),
        },
    });
    for at in [0, 1] {
        type_target(&mut s, at, Some("E"));
    }
    select(&mut s, &[0]);
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    let cell = cell_at(&s, 0, Field::Target);
    assert!(!carry_list(&mut s, "Spots", cell));
    s.double_click_at(cell);
    assert!(s.window().editing.is_none());
    assert_eq!(aimed_at(&s, 0), Some(EFFECTS.as_target()));
    // GO runs it as in Edit Mode: the list's cue plays and the list on screen stays.
    let main = s.window().list;
    s.key(PLAIN, Key::Space);
    s.advance(0.5);
    s.until("it plays", |s| {
        s.store().state(rain_id).state == WireCueState::Running
    });
    assert_eq!(s.window().list, main);
    // So does the Fade, which stands by after it.
    s.key(PLAIN, Key::Space);
    s.advance(0.5);
    assert_ne!(s.store().state(fade).state, WireCueState::Idle);
    assert!(!is_broken(&s, 1));
    select(&mut s, &[0]);
    s.menu(strings::menu::TOOLS, strings::menu::JUMP_TO_TARGETS);
    s.settle();
    assert_eq!(s.window().list, EFFECTS);

    // An inspector in its own window stays in Show Mode: its field is locked, its show button works.
    show_list(&mut s, main);
    s.key(CONTROL | Modifiers::SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.h.state().client.docs()[0].show_mode());
    select(&mut s, &[0]);
    press(&mut s, Role::Button, strings::POP_OUT);
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    assert_eq!(field(&s, "Target"), "E");
    let is_off = |role, name: &str| {
        let node = s.h.get_by_role_and_label(role, name);
        node.accesskit_node().is_disabled()
    };
    assert!(is_off(Role::TextInput, "Target"));
    assert!(is_off(Role::Button, strings::CLEAR_TARGET));
    press(&mut s, Role::Button, strings::SHOW_TARGET);
    assert_eq!(s.window().list, EFFECTS);

    // A Fade's pop-ups of what it is aimed at, a patch of it too, are locked there.
    s.key(CONTROL | Modifiers::SHIFT, Key::OpenBracket);
    s.until("Edit Mode", |s| !s.h.state().client.docs()[0].show_mode());
    let patch = s.store().workspace().patches[0].id;
    let fields = [
        ("target_type", "patch".into()),
        ("target_patch", serde_json::json!(patch)),
    ];
    s.edit(Command::SetCueProperty {
        id: fade,
        property: CueProperty::KindFields {
            value: fields.map(|(k, v)| (k.to_owned(), v)).into_iter().collect(),
        },
    });
    show_list(&mut s, main);
    select(&mut s, &[1]);
    let pop_ups = [strings::TARGET_TYPE, strings::TARGET_PATCH];
    for name in pop_ups {
        assert!(enabled(&s, Role::ComboBox, name), "{name}");
    }
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    for name in pop_ups {
        assert!(!enabled(&s, Role::ComboBox, name), "{name}");
    }
}

/// In Show Mode a popped-out inspector still shows an Audio cue's file in the file browser, as the
/// Mac's (`InspectorTabs.swift`, `syncTargetRow`), and changes nothing of it.
#[test]
fn the_file_of_a_cue_is_shown_in_show_mode() {
    let mut s = Screen::workspace();
    audio_cue(&mut s);
    let asked: Rc<RefCell<Vec<String>>> = Rc::default();
    let noted = asked.clone();
    s.h.state_mut()
        .set_reveal_file(Box::new(move |file| noted.borrow_mut().push(file)));
    press(&mut s, Role::Button, strings::POP_OUT);
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.store().document.show_mode);
    for name in [strings::CLEAR_TARGET, strings::CHOOSE] {
        assert!(!enabled(&s, Role::Button, name), "{name}");
    }
    press(&mut s, Role::Button, strings::REVEAL_FILE);
    let asked = asked.borrow();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].ends_with("tone.wav"), "{asked:?}");
}

// What the operator does with cues aimed at a list and then sees: Main in the workspace window, and
// Effects in a list window over it, so the rows of both are read.

const MUSIC: u128 = 1;
const RAIN: u128 = 11;
const THUNDER: u128 = 12;
const WIND: u128 = 13;
/// The level of the sounds' file.
const TONE: f32 = 8000.0 / 32768.0;

fn named(n: u128, name: &str, kind: CueKind) -> Cue {
    Cue {
        name: name.to_owned(),
        ..common::cue(n, kind)
    }
}

fn wait_of(n: u128, name: &str, duration: f64) -> Cue {
    named(n, name, CueKind::Wait { duration })
}

/// A control cue aimed at `target`.
fn acting(n: u128, name: &str, kind: &str, target: openlab_core::CueId) -> Cue {
    let mut fields = serde_json::json!({ "type": kind, "target": target });
    if kind == "load" {
        fields["load_to_time"] = 5.0.into();
    }
    named(n, name, serde_json::from_value(fields).unwrap())
}

fn then(mut cue: Cue, mode: openlab_core::ContinueMode) -> Cue {
    cue.continue_mode = mode;
    cue
}

/// The show of the flows, still without its cues, and what a new Audio and Fade cue hold in it.
struct Lists {
    s: Screen,
    audio: CueKind,
    fade: CueKind,
}

impl Lists {
    fn new() -> Self {
        Self::on(Screen::workspace())
    }

    fn on(s: Screen) -> Self {
        let mut s = lists_in(s, &["Audio", "Fade"]);
        s.h.set_size(egui::vec2(1500.0, 1100.0));
        s.frame();
        let (audio, fade) = (row(&s, 0).kind.clone(), row(&s, 1).kind.clone());
        let ids = [0, 1].map(|at| row(&s, at).id);
        for id in ids {
            s.edit(Command::RemoveCue { id });
        }
        common::wav(&s.dir.path().join("tone.wav"), 60.0);
        Self { s, audio, fade }
    }

    /// A minute of a steady tone, `db` down.
    fn sound(&self, n: u128, name: &str, db: f64) -> Cue {
        let mut kind = self.audio.clone();
        if let CueKind::Audio { media, levels, .. } = &mut kind {
            let file = self.s.dir.path().join("tone.wav");
            *media = Some(openlab_core::MediaRef::new(file.to_str().unwrap()));
            levels.master_db = db;
        }
        named(n, name, kind)
    }

    /// Effects' three sounds.
    fn three(&self) -> Vec<Cue> {
        [(RAIN, "Rain"), (THUNDER, "Thunder"), (WIND, "Wind")]
            .map(|(n, name)| self.sound(n, name, 0.0))
            .to_vec()
    }

    /// A Fade of a list's sound by `db` over two seconds.
    fn fade(&self, n: u128, list: CueListId, db: f64, stops: bool) -> Cue {
        let mut kind = self.fade.clone();
        if let CueKind::Fade {
            target,
            duration,
            levels,
            stop_target_when_done,
            ..
        } = &mut kind
        {
            (*target, *duration) = (Some(list.as_target()), 2.0);
            (levels.master_db, *stop_target_when_done) = (Some(db), stops);
        }
        named(n, "Fade", kind)
    }

    fn main(&self) -> CueListId {
        self.s.store().workspace().cue_lists[0].id
    }

    /// The cues put in, Effects shown in a window of its own, and Main's first cue standing by.
    fn with(self, main: Vec<Cue>, effects: Vec<Cue>) -> Screen {
        let own = self.main();
        let mut s = self.s;
        let first = main[0].name.clone();
        let mut commands = Vec::new();
        for (list, cues) in [(own, main), (EFFECTS, effects)] {
            for (index, cue) in cues.into_iter().enumerate() {
                let (parent, auto_number) = (None, false);
                let at = Position {
                    list,
                    parent,
                    index,
                };
                commands.push(Command::AddCue {
                    at,
                    cue,
                    auto_number,
                });
            }
        }
        s.edit(Command::Transaction { commands });
        show_list(&mut s, EFFECTS);
        s.click(strings::OPEN_IN_WINDOW);
        s.settle();
        show_list(&mut s, own);
        click_row(&mut s, &first);
        s.until("the sounds are read", |s| {
            let mut cues = s.store().workspace().cues();
            cues.all(|c| s.store().problems(c.id).is_empty())
        });
        s.settle();
        s
    }
}

/// Clicks a list's row in the sidebar.
fn show_list(s: &mut Screen, list: CueListId) {
    let name = s.store().list(list).unwrap().name.clone();
    let at = list_row(s, &name);
    s.click_at(at, PLAIN);
    s.settle();
    assert_eq!(s.window().list, list);
}

/// Clicks a row of the workspace window, clear of the window over it: it is chosen and stands by.
fn click_row(s: &mut Screen, title: &str) {
    let row = s.row(title);
    s.click_at(egui::pos2(row.left() + 100.0, row.center().y), PLAIN);
    s.settle();
    assert_eq!(s.selected(), [title]);
}

/// Space, and a moment for what it starts.
fn go(s: &mut Screen) {
    s.key(PLAIN, Key::Space);
    s.advance(0.2);
}

/// What a cue's row or tile says of it after its title: its state and marks.
fn says(s: &Screen, title: &str) -> String {
    let rows = s.h.query_all_by_role(Role::ListItem);
    let labels = rows.filter_map(|n| n.accesskit_node().label());
    let mut own = labels.filter_map(|label| {
        let (state, _) = label.strip_prefix(title)?.split_once(';')?;
        let own = state.is_empty() || state.starts_with(", ");
        own.then(|| state.trim_start_matches(", ").to_owned())
    });
    own.next().unwrap_or_else(|| panic!("no row for {title}"))
}

#[track_caller]
fn rows_say(s: &Screen, wanted: &[(&str, &str)]) {
    for (title, words) in wanted {
        assert_eq!(says(s, title), *words, "{title}");
    }
}

/// Moves device time on until the row says so.
fn until_says(s: &mut Screen, title: &str, words: &str) {
    let what = format!("{title}: {words}");
    let mut left = 200;
    s.until(&what, |s| {
        if says(s, title) == words {
            return true;
        }
        assert!(left > 0, "{what}, not {}", says(s, title));
        left -= 1;
        s.advance(0.05);
        false
    });
}

/// How loud a cue is on its first output, by its meter: none while it does not sound.
fn loud(s: &mut Screen, n: u128) -> f32 {
    s.advance(0.3);
    let meters = &s.store().meters.cues;
    let own = meters.iter().find(|m| m.cue == cue_id(n));
    own.and_then(|m| m.peaks.first()).copied().unwrap_or(0.0)
}

#[track_caller]
fn sounds_at(s: &mut Screen, n: u128, db: f32) {
    let (got, want) = (loud(s, n), TONE * 10.0_f32.powf(db / 20.0));
    assert!((got - want).abs() < want * 0.05, "{got}, not {want}");
}

/// The line that says what GO fires.
fn standing_by(s: &Screen, words: &str) -> bool {
    let labels = s.h.query_all_by_role(Role::Label);
    labels
        .filter_map(|n| n.accesskit_node().value())
        .any(|l| l == words)
}

/// How many records the Logs page lists when it is searched for `words`; the page is then put away.
fn logged(s: &mut Screen, words: &str) -> usize {
    s.menu(strings::menu::WINDOW, strings::menu::STATUS);
    s.until("the status window", |s| s.window().warnings_open);
    s.click(strings::STATUS_LOGS);
    s.settle();
    s.click(strings::LOG_SEARCH);
    s.type_text(words);
    s.settle();
    let rows = s.h.query_all_by_role(Role::Row);
    let labels = rows.filter_map(|n| n.accesskit_node().label());
    let found = labels.filter(|l| l.contains(words)).count();
    s.click(strings::SEARCH_CLEAR);
    s.click(strings::STATUS_WARNINGS);
    close_status(s);
    found
}

/// The rows of the Warnings page that name `title`, as the page shows them.
fn warned(s: &mut Screen, title: &str) -> usize {
    s.key(CONTROL, Key::B);
    s.until("the status window", |s| s.window().warnings_open);
    let rows = openlab_app::ui::warnings::rows(s.store());
    let own = rows.iter().filter(|r| r.title.contains(title));
    let shown = own.filter(|r| s.shows(&r.title)).count();
    close_status(s);
    shown
}

fn close_status(s: &mut Screen) {
    let key = s.window().key;
    s.h.state_mut().window_mut(key).unwrap().warnings_open = false;
    s.settle();
}

#[test]
fn s1_start_is_a_go_on_the_list_and_go_stays_on_main() {
    let show = Lists::new();
    let music = show.sound(MUSIC, "Music", 0.0);
    let main = vec![acting(2, "Storm", "start", EFFECTS.as_target()), music];
    let effects = show.three();
    let mut s = show.with(main, effects);
    let own = s.window().list;
    rows_say(&s, &[("Rain", "standing by"), ("Storm", "standing by")]);
    go(&mut s);
    rows_say(
        &s,
        &[
            ("Rain", "playing"),
            ("Thunder", "standing by"),
            ("Music", "standing by"),
        ],
    );
    sounds_at(&mut s, RAIN, 0.0);
    assert_eq!(s.window().list, own, "Main stays on screen");
    assert!(standing_by(&s, "Music"), "and GO on Main");
    go(&mut s);
    rows_say(&s, &[("Music", "playing"), ("Thunder", "standing by")]);
}

/// A second Start plays the next cue beside the first; a sequence in the list is followed, and passed
/// by its playhead.
#[test]
fn s2_and_s3_a_start_again_and_a_sequence_in_the_list() {
    let show = Lists::new();
    let start = |n, name| acting(n, name, "start", EFFECTS.as_target());
    let mut effects = show.three();
    effects[1].continue_mode = openlab_core::ContinueMode::AutoContinue;
    let mut s = show.with(vec![start(1, "Once"), start(2, "Again")], effects);
    go(&mut s);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "standing by")]);
    go(&mut s);
    let all = ["Rain", "Thunder", "Wind"].map(|name| (name, "playing"));
    rows_say(&s, &all);
    assert_eq!(s.store().playhead(EFFECTS), None, "past the sequence");
}

/// The list has played its last: a Start of it plays nothing, its own continue still runs, the log
/// says why, and nothing is broken.
#[test]
fn s4_nothing_standing_by() {
    let show = Lists::new();
    let start = |n, name| acting(n, name, "start", EFFECTS.as_target());
    let main = vec![
        start(1, "Once"),
        then(start(2, "Again"), openlab_core::ContinueMode::AutoContinue),
        wait_of(3, "After", 60.0),
    ];
    let mut s = show.with(main, vec![wait_of(RAIN, "Rain", 0.1)]);
    go(&mut s);
    until_says(&mut s, "Rain", "");
    go(&mut s);
    rows_say(&s, &[("Rain", ""), ("Again", ""), ("After", "playing")]);
    assert_eq!(
        logged(&mut s, "nothing stands by in cue list \"Effects\""),
        1
    );
    assert_eq!(warned(&mut s, "Again"), 0);
}

/// The double-GO protection guards the hand on GO: two Starts on one GO both act, and one fired by its
/// hotkey does not hold up a GO by hand right after it.
#[test]
fn s5_two_starts_close_together() {
    let show = Lists::new();
    let start = |n, name| acting(n, name, "start", EFFECTS.as_target());
    let mut by_key = start(3, "By key");
    by_key.triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f6".into(),
        modifiers: Default::default(),
    });
    let main = vec![
        then(start(1, "Once"), openlab_core::ContinueMode::AutoContinue),
        start(2, "Again"),
        by_key,
    ];
    let mut effects = show.three();
    effects.push(wait_of(21, "Hail", 60.0));
    let mut s = show.with(main, effects);
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::MinGoInterval { value: 1.0 },
    });
    go(&mut s);
    rows_say(
        &s,
        &[
            ("Rain", "playing"),
            ("Thunder", "playing"),
            ("Wind", "standing by"),
        ],
    );
    s.advance(1.5);
    show_list(&mut s, EFFECTS);
    s.key(PLAIN, Key::F6);
    s.key(PLAIN, Key::Space);
    s.advance(0.2);
    rows_say(&s, &[("Wind", "playing"), ("Hail", "playing")]);
}

/// A second trigger that stops acts in place of the second GO; a disarmed list does not start, and the
/// log says so.
#[test]
fn s6_the_lists_own_options() {
    let show = Lists::new();
    let start = |n, name| acting(n, name, "start", EFFECTS.as_target());
    let main = vec![start(1, "Once"), start(2, "Again"), start(3, "Disarmed")];
    let effects = show.three();
    let mut s = show.with(main, effects);
    s.edit(Command::SetCueListProperty {
        id: EFFECTS,
        property: CueProperty::SecondTrigger {
            value: openlab_core::SecondTrigger::Stop,
        },
    });
    go(&mut s);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "standing by")]);
    go(&mut s);
    rows_say(&s, &[("Rain", ""), ("Thunder", "standing by")]);
    s.edit(Command::SetCueListProperty {
        id: EFFECTS,
        property: CueProperty::Armed { value: false },
    });
    go(&mut s);
    rows_say(&s, &[("Rain", ""), ("Thunder", "standing by")]);
    assert!(!s.store().is_playing());
    assert_eq!(logged(&mut s, "is disarmed; it does not start"), 1);
}

/// The GO that runs it has passed it: the cue after it starts, at once or once its pre-wait is over.
#[test]
fn s7_a_start_aimed_at_its_own_list() {
    for pre_wait in [0.0, 1.0] {
        let show = Lists::new();
        let mut own = acting(3, "Own", "start", show.main().as_target());
        own.pre_wait = pre_wait;
        let sounds = [(1, "Music"), (2, "Song")].map(|(n, name)| show.sound(n, name, 0.0));
        let main = [&[own][..], &sounds].concat();
        let mut s = show.with(main, vec![]);
        go(&mut s);
        if pre_wait > 0.0 {
            rows_say(&s, &[("Own", "in its pre-wait"), ("Music", "standing by")]);
            until_says(&mut s, "Music", "playing");
        }
        rows_say(&s, &[("Music", "playing"), ("Song", "standing by")]);
    }
}

/// The rounds of two lists that start each other: with no waits it is cut and the log says so, with waits it
/// goes on. Either way the app answers, a cue of a third list plays on, Panic ends it, and then a GO
/// works.
#[test]
fn s8_and_s9_two_lists_that_start_each_other() {
    use openlab_core::ContinueMode::AutoContinue;
    for pre_wait in [0.0, 0.5] {
        let show = Lists::new();
        let own = show.main();
        let round = |n: u128, names: [&str; 2], other: CueListId| {
            let mut start = acting(n + 1, names[1], "start", other.as_target());
            start.pre_wait = pre_wait;
            let back = if other == EFFECTS { RAIN } else { 1 };
            let back = acting(n, names[0], "go_to", cue_id(back));
            vec![then(back, AutoContinue), start]
        };
        let mut main = round(1, ["Back", "Over"], EFFECTS);
        main.push(wait_of(3, "After", 60.0));
        let mut s = show.with(main, round(RAIN, ["Return", "Under"], own));
        let third = CueListId(uuid::Uuid::from_u128(0x7));
        s.edit(Command::AddCueList {
            index: 3,
            id: third,
            name: "Third".into(),
        });
        let at = Position {
            list: third,
            parent: None,
            index: 0,
        };
        s.edit(Command::AddCue {
            at,
            cue: wait_of(31, "Bed", 60.0),
            auto_number: false,
        });
        show_list(&mut s, third);
        go(&mut s);
        show_list(&mut s, own);
        click_row(&mut s, "Back");
        let bed = s.store().started(cue_id(31));
        go(&mut s);
        let laps = |s: &mut Screen| logged(s, "GO on cue list \"Effects\"");
        if pre_wait > 0.0 {
            let before = laps(&mut s);
            s.advance(3.0);
            let gone = laps(&mut s) - before;
            assert!((2..=4).contains(&gone), "a lap a second: {gone}");
        } else {
            assert!(logged(&mut s, "Check whether cues start each other") > 0);
        }
        let still = s.store().started(cue_id(31));
        assert_eq!(still, bed, "the third list plays on");
        assert!(state_is(&s, 31, WireCueState::Running));
        s.key(PLAIN, Key::Escape);
        s.advance(12.0);
        assert!(!s.store().is_playing(), "the panic ended it all");
        let ended = laps(&mut s);
        s.advance(2.0);
        assert_eq!(laps(&mut s), ended, "nothing starts after it");
        click_row(&mut s, "After");
        go(&mut s);
        rows_say(&s, &[("After", "playing")]);
    }
}

/// The four sounds of the cart, on its first row.
fn on_tiles(s: &mut Screen, cues: Vec<Cue>) {
    let mut commands = Vec::new();
    for (index, mut cue) in cues.into_iter().enumerate() {
        let (row, column) = (1 + index as u16 / 15, 1 + index as u16 % 15);
        cue.cart_position = Some(openlab_core::CartPosition { row, column });
        let (parent, auto_number) = (None, false);
        let at = Position {
            list: SPOTS,
            parent,
            index,
        };
        commands.push(Command::AddCue {
            at,
            cue,
            auto_number,
        });
    }
    s.edit(Command::Transaction { commands });
}

/// A Start aimed at a cart loads its cues and starts none; one that plays plays on. With more than can
/// be loaded the rest stay as they are and the log says how many.
#[test]
fn s10_a_start_aimed_at_a_cart() {
    let show = Lists::new();
    let main = vec![acting(1, "Ready", "start", SPOTS.as_target())];
    let mut s = show.with(main, vec![]);
    let own = s.window().list;
    let tiles = [(41, "Bell"), (42, "Horn"), (43, "Drum"), (44, "Gong")];
    on_tiles(
        &mut s,
        tiles.map(|(n, name)| wait_of(n, name, 60.0)).to_vec(),
    );
    show_list(&mut s, SPOTS);
    press(&mut s, Role::Button, &strings::start_tile("Horn"));
    s.advance(0.1);
    show_list(&mut s, own);
    click_row(&mut s, "Ready");
    go(&mut s);
    show_list(&mut s, SPOTS);
    let loaded = [("Bell", "loaded"), ("Drum", "loaded"), ("Gong", "loaded")];
    rows_say(&s, &loaded);
    rows_say(&s, &[("Horn", "playing")]);

    let show = Lists::new();
    let main = vec![acting(1, "Ready", "start", SPOTS.as_target())];
    let mut s = show.with(main, vec![]);
    s.edit(Command::SetCartGrid {
        id: SPOTS,
        grid: openlab_core::CartGrid {
            rows: 15,
            columns: 15,
        },
    });
    let many = (0..70).map(|n| wait_of(100 + n, &format!("Tile {n}"), 60.0));
    on_tiles(&mut s, many.collect());
    go(&mut s);
    assert_eq!(logged(&mut s, "6 of its cues were not loaded"), 1);
    show_list(&mut s, SPOTS);
    rows_say(&s, &[("Tile 0", "loaded")]);
    let loaded = (100..170).filter(|n| state_is(&s, *n, WireCueState::Loaded));
    let loaded = loaded.count();
    assert_eq!(loaded, openlab_core::MAX_CART_LOADS);
}

/// A Start on a tile, pressed, and one inside a Group, by GO: each is one GO on the list.
#[test]
fn s11_a_start_on_a_tile_and_one_in_a_group() {
    let show = Lists::new();
    let start = |n, name| acting(n, name, "start", EFFECTS.as_target());
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![start(2, "Inside")],
    };
    let effects = show.three();
    let mut s = show.with(vec![named(1, "Both", kind)], effects);
    let own = s.window().list;
    on_tiles(&mut s, vec![start(41, "Tile")]);
    show_list(&mut s, SPOTS);
    press(&mut s, Role::Button, &strings::start_tile("Tile"));
    s.advance(0.2);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "standing by")]);
    show_list(&mut s, own);
    click_row(&mut s, "Both");
    go(&mut s);
    rows_say(&s, &[("Thunder", "playing"), ("Wind", "standing by")]);
}

/// A paused cue of the list stays paused: the Start plays the one standing by.
#[test]
fn s12_paused_cues_in_the_list() {
    let show = Lists::new();
    let main = vec![acting(1, "Next", "start", EFFECTS.as_target())];
    let own = show.main();
    let effects = show.three();
    let mut s = show.with(main, effects);
    show_list(&mut s, EFFECTS);
    go(&mut s);
    press_active(&mut s, strings::PAUSE, "Rain");
    rows_say(&s, &[("Rain", "paused"), ("Thunder", "standing by")]);
    show_list(&mut s, own);
    click_row(&mut s, "Next");
    go(&mut s);
    rows_say(&s, &[("Rain", "paused"), ("Thunder", "playing")]);
}

/// Presses a button of a cue's row in the Active Cues list, and goes back to the lists.
fn press_active(s: &mut Screen, button: &str, title: &str) {
    s.key(CONTROL | Modifiers::SHIFT, Key::L);
    s.settle();
    press(s, Role::Button, &format!("{button}: {title}"));
    s.advance(0.1);
    s.key(CONTROL | Modifiers::SHIFT, Key::L);
    s.settle();
}

/// All that runs in the list goes idle at once, in a pre-wait or paused too, and none of it goes on
/// later; a loaded cue, the other list and the playhead stay. So does a cue the list started in Main.
#[test]
fn p1_and_p2_a_stop_aimed_at_a_list() {
    use openlab_core::ContinueMode::{AutoContinue, AutoFollow};
    let show = Lists::new();
    let own = show.main();
    let main = vec![
        show.sound(MUSIC, "Music", 0.0),
        acting(2, "Quiet", "stop", EFFECTS.as_target()),
    ];
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![wait_of(16, "Drops", 60.0)],
    };
    let mut storm = then(named(15, "Storm", kind), AutoContinue);
    storm.pre_wait = 2.0;
    let mut effects = show.three();
    effects[0].continue_mode = AutoFollow;
    let wind = effects.pop().unwrap();
    effects.push(storm);
    effects.push(wind);
    effects.push(acting(17, "Band", "start", cue_id(MUSIC)));
    effects.push(wait_of(18, "Last", 60.0));
    let mut s = show.with(main, effects);
    show_list(&mut s, EFFECTS);
    for cue in ["Rain", "Thunder", "Storm", "Band"] {
        click_row(&mut s, cue);
        go(&mut s);
    }
    press_active(&mut s, strings::PAUSE, "Thunder");
    click_row(&mut s, "Wind");
    s.key(PLAIN, Key::L);
    s.advance(0.2);
    click_row(&mut s, "Last");
    let head = s.store().playhead(EFFECTS);
    show_list(&mut s, own);
    rows_say(
        &s,
        &[
            ("Rain", "playing"),
            ("Thunder", "paused"),
            ("Storm", "in its pre-wait"),
            ("Wind", "loaded"),
            ("Music", "playing, standing by"),
        ],
    );
    click_row(&mut s, "Quiet");
    go(&mut s);
    let after = [
        ("Rain", ""),
        ("Thunder", ""),
        ("Storm", ""),
        ("Wind", "loaded"),
        ("Music", "playing"),
    ];
    rows_say(&s, &after);
    sounds_at(&mut s, MUSIC, 0.0);
    s.advance(3.0);
    rows_say(&s, &after);
    assert_eq!(s.store().playhead(EFFECTS), head);
}

/// A Stop aimed at its own list spares itself, so the cue after it starts.
#[test]
fn p3_a_stop_aimed_at_its_own_list() {
    let show = Lists::new();
    let stop = acting(3, "Clear", "stop", show.main().as_target());
    let main = vec![
        show.sound(1, "Music", 0.0),
        show.sound(2, "Song", 0.0),
        then(stop, openlab_core::ContinueMode::AutoContinue),
        wait_of(4, "After", 60.0),
    ];
    let mut s = show.with(main, vec![]);
    go(&mut s);
    go(&mut s);
    rows_say(&s, &[("Music", "playing"), ("Song", "playing")]);
    go(&mut s);
    rows_say(&s, &[("Music", ""), ("Song", ""), ("After", "playing")]);
}

/// Times stand while the list is paused, a loop's and a pre-wait's, and go on from there; the other list
/// plays on.
#[test]
fn p4_pause_then_resume() {
    let show = Lists::new();
    let own = show.main();
    let main = vec![
        show.sound(MUSIC, "Music", 0.0),
        acting(2, "Hold", "pause", EFFECTS.as_target()),
    ];
    let mut effects = show.three();
    if let CueKind::Audio {
        last_slice_play_count,
        ..
    } = &mut effects[0].kind
    {
        *last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    effects[1].pre_wait = 4.0;
    let mut s = show.with(main, effects);
    show_list(&mut s, EFFECTS);
    go(&mut s);
    go(&mut s);
    show_list(&mut s, own);
    click_row(&mut s, "Music");
    go(&mut s);
    s.advance(1.0);
    go(&mut s);
    let held = [
        ("Rain", "paused"),
        ("Thunder", "paused"),
        ("Music", "playing"),
    ];
    rows_say(&s, &held);
    let times = |s: &Screen| {
        let rain = s.cell_words("Rain", Field::Duration);
        (rain, s.cell_words("Thunder", Field::PreWait))
    };
    let stood = times(&s);
    s.advance(3.0);
    assert_eq!(times(&s), stood);
    sounds_at(&mut s, MUSIC, 0.0);
    assert_eq!(loud(&mut s, RAIN), 0.0);
    s.key(PLAIN, Key::CloseBracket);
    s.advance(0.5);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "in its pre-wait")]);
    assert_ne!(times(&s), stood);
    sounds_at(&mut s, RAIN, 0.0);
    s.advance(3.0);
    rows_say(&s, &[("Thunder", "playing")]);
}

/// Everything in the list is idle and unloaded, its rows in their first colour, and starts again at its
/// own level and target; the playhead stays.
#[test]
fn p5_reset() {
    let show = Lists::new();
    let own = show.main();
    let main = vec![
        show.fade(1, EFFECTS, -20.0, false),
        named(
            2,
            "Retarget",
            CueKind::Target {
                target: Some(cue_id(THUNDER)),
                new_target: Some(cue_id(5)),
            },
        ),
        acting(3, "Fresh", "reset", EFFECTS.as_target()),
        wait_of(4, "Own", 60.0),
        Cue {
            number: Some("5".into()),
            ..wait_of(5, "Other", 60.0)
        },
    ];
    let mut rain = show.sound(RAIN, "Rain", 0.0);
    rain.color = openlab_core::CueColor::Red;
    rain.second_color = openlab_core::CueColor::Green;
    let effects = vec![
        rain,
        acting(THUNDER, "Thunder", "start", cue_id(4)),
        wait_of(WIND, "Wind", 60.0),
        wait_of(18, "Last", 60.0),
    ];
    let mut s = show.with(main, effects);
    let green = |s: &Screen| s.store().played.contains(&cue_id(RAIN));
    show_list(&mut s, EFFECTS);
    go(&mut s);
    click_row(&mut s, "Wind");
    s.key(PLAIN, Key::L);
    s.advance(0.1);
    click_row(&mut s, "Last");
    show_list(&mut s, own);
    click_row(&mut s, "Fade");
    go(&mut s);
    go(&mut s);
    s.advance(2.5);
    sounds_at(&mut s, RAIN, -20.0);
    rows_say(&s, &[("Rain", "playing"), ("Wind", "loaded")]);
    assert!(green(&s));
    go(&mut s);
    rows_say(&s, &[("Rain", ""), ("Wind", ""), ("Last", "standing by")]);
    assert!(!green(&s));
    show_list(&mut s, EFFECTS);
    click_row(&mut s, "Rain");
    go(&mut s);
    go(&mut s);
    sounds_at(&mut s, RAIN, 0.0);
    show_list(&mut s, own);
    assert!(says(&s, "Own").starts_with("playing"), "its own target");
    assert_eq!(says(&s, "5 \u{b7} Other"), "");
}

/// A Load aimed at a list loads what stands by there, to its time, and GO there plays it from it; aimed at
/// a cart, its idle cues.
#[test]
fn p6_load() {
    let show = Lists::new();
    let own = show.main();
    let main = vec![
        acting(1, "Ready", "load", EFFECTS.as_target()),
        acting(2, "Tiles", "load", SPOTS.as_target()),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    on_tiles(
        &mut s,
        vec![wait_of(41, "Bell", 60.0), wait_of(42, "Horn", 60.0)],
    );
    go(&mut s);
    let loaded = [
        ("Rain", "loaded, standing by"),
        ("Thunder", ""),
        ("Wind", ""),
    ];
    rows_say(&s, &loaded);
    assert_eq!(s.cell_words("Rain", Field::Duration), "00:05.00");
    show_list(&mut s, EFFECTS);
    go(&mut s);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "standing by")]);
    let at = s
        .store()
        .progress
        .get(&cue_id(RAIN))
        .and_then(|p| p.position);
    assert!(at.is_some_and(|at| (5.0..6.0).contains(&at)), "{at:?}");
    show_list(&mut s, own);
    click_row(&mut s, "Tiles");
    go(&mut s);
    show_list(&mut s, SPOTS);
    rows_say(&s, &[("Bell", "loaded"), ("Horn", "loaded")]);
}

/// A GoTo aimed at a list takes GO there: Main stays on screen, the GO area names the list and its cue,
/// and the next GO starts it. Aimed at a cart it moves nothing.
#[test]
fn p7_go_to_a_list() {
    let show = Lists::new();
    let main = vec![
        acting(1, "Cart", "go_to", SPOTS.as_target()),
        acting(2, "Over", "go_to", EFFECTS.as_target()),
        wait_of(3, "After", 60.0),
    ];
    let own = show.main();
    let effects = show.three();
    let mut s = show.with(main, effects);
    show_list(&mut s, EFFECTS);
    click_row(&mut s, "Thunder");
    show_list(&mut s, own);
    click_row(&mut s, "Cart");
    go(&mut s);
    assert!(standing_by(&s, "Over"), "GO stays on Main");
    go(&mut s);
    assert!(!s.store().is_playing());
    assert_eq!(s.window().list, own);
    let line = strings::standby_elsewhere("Effects", "Thunder");
    assert!(standing_by(&s, &line), "{line}");
    go(&mut s);
    rows_say(&s, &[("Thunder", "playing"), ("After", "standing by")]);
}

/// Disarm clears the list's own box: its hotkey and a Start do nothing, the log says why, a GO there by
/// hand still works, and what plays plays on. Arm puts it back.
#[test]
fn p8_disarm_and_arm() {
    let show = Lists::new();
    let own = show.main();
    let act = |n, name, kind| acting(n, name, kind, EFFECTS.as_target());
    let main = vec![
        act(1, "Safe", "disarm"),
        act(2, "Next", "start"),
        act(3, "Live", "arm"),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    let mut triggers = s.store().list(EFFECTS).unwrap().settings.triggers.clone();
    triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f6".into(),
        modifiers: Default::default(),
    });
    triggers.hotkey_enabled = true;
    s.edit(Command::SetCueListProperty {
        id: EFFECTS,
        property: CueProperty::Triggers { value: triggers },
    });
    let armed = |s: &mut Screen| {
        show_list(s, EFFECTS);
        ticked(s, Role::CheckBox, strings::ARMED)
    };
    assert!(armed(&mut s));
    go(&mut s);
    show_list(&mut s, own);
    click_row(&mut s, "Safe");
    go(&mut s);
    go(&mut s);
    s.key(PLAIN, Key::F6);
    s.advance(0.2);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "standing by")]);
    assert_eq!(logged(&mut s, "is disarmed; it does not start"), 2);
    assert!(!armed(&mut s));
    go(&mut s);
    rows_say(&s, &[("Rain", "playing"), ("Thunder", "playing")]);
    show_list(&mut s, own);
    click_row(&mut s, "Live");
    go(&mut s);
    s.key(PLAIN, Key::F6);
    s.advance(0.2);
    rows_say(&s, &[("Wind", "playing")]);
    assert!(armed(&mut s));
}

/// Rain at 0 dB, Thunder at -6 dB in a Group, both playing, with Wind standing by, and Music in Main.
fn fading(show: Lists, mut acts: Vec<Cue>) -> Screen {
    let own = show.main();
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![show.sound(THUNDER, "Thunder", -6.0)],
    };
    let effects = vec![
        show.sound(RAIN, "Rain", 0.0),
        named(15, "Storm", kind),
        show.sound(WIND, "Wind", 0.0),
    ];
    acts.insert(0, show.sound(MUSIC, "Music", 0.0));
    let first = acts[1].name.clone();
    let mut s = show.with(acts, effects);
    go(&mut s);
    show_list(&mut s, EFFECTS);
    go(&mut s);
    go(&mut s);
    show_list(&mut s, own);
    click_row(&mut s, &first);
    s
}

fn state_is(s: &Screen, n: u128, state: WireCueState) -> bool {
    s.store().state(cue_id(n)).state == state
}

/// A Fade moves each sound of the list by its dB, whatever it was at; other lists stay, and so does a cue
/// that starts meanwhile.
#[test]
fn d1_and_d2_a_fade_of_a_list_and_a_cue_started_later() {
    let show = Lists::new();
    let down = show.fade(2, EFFECTS, -20.0, false);
    let mut s = fading(show, vec![down]);
    go(&mut s);
    s.advance(0.8);
    for n in [RAIN, THUNDER] {
        assert!(state_is(&s, n, WireCueState::Fading));
    }
    show_list(&mut s, EFFECTS);
    go(&mut s);
    s.advance(1.5);
    for (n, db) in [(RAIN, -20.0), (THUNDER, -26.0), (WIND, 0.0), (MUSIC, 0.0)] {
        assert!(state_is(&s, n, WireCueState::Running));
        sounds_at(&mut s, n, db);
    }
}

/// As the Fade that stops ends, all that runs in the list stops, a paused cue and one started meanwhile,
/// at its own level till then, and words on a stage too; the playhead stays and the cue after the Fade starts.
#[test]
fn d3_and_d4_a_fade_that_stops_the_list() {
    let show = Lists::new();
    let down = show.fade(2, EFFECTS, openlab_core::SILENCE_DB, true);
    let down = then(down, openlab_core::ContinueMode::AutoFollow);
    let mut s = fading(show, vec![down, wait_of(3, "After", 60.0)]);
    // Words on a stage, started by a key: they run in the list with its sounds.
    let stage = s.store().workspace().stages[0].id;
    let words = serde_json::json!({ "type": "text", "stage": stage, "text": "Storm warning" });
    let mut caption = named(19, "Caption", serde_json::from_value(words).unwrap());
    caption.triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f7".into(),
        modifiers: Default::default(),
    });
    s.edit(Command::AddCue {
        at: Position {
            list: EFFECTS,
            parent: None,
            index: 3,
        },
        cue: caption,
        auto_number: false,
    });
    s.key(PLAIN, Key::F7);
    s.advance(0.1);
    press_active(&mut s, strings::PAUSE, "Rain");
    click_row(&mut s, "Fade");
    go(&mut s);
    s.advance(0.6);
    show_list(&mut s, EFFECTS);
    go(&mut s);
    sounds_at(&mut s, WIND, 0.0);
    let playing = [
        ("Rain", "paused"),
        ("Storm", "playing"),
        ("Wind", "playing"),
        ("Caption", "playing, standing by"),
    ];
    rows_say(&s, &playing);
    let own = s.store().workspace().cue_lists[0].id;
    show_list(&mut s, own);
    rows_say(&s, &[("After", "")]);
    s.advance(1.0);
    rows_say(&s, &[("Rain", ""), ("Storm", ""), ("Wind", "")]);
    rows_say(&s, &[("After", "playing"), ("Music", "playing")]);
    rows_say(&s, &[("Caption", "standing by")]);
}

/// A Fade aimed at its own list spares itself: its follow starts as the rest stops.
#[test]
fn d5_a_fade_aimed_at_its_own_list() {
    let show = Lists::new();
    let down = show.fade(3, show.main(), -60.0, true);
    let main = vec![
        show.sound(1, "Music", 0.0),
        show.sound(2, "Song", 0.0),
        then(down, openlab_core::ContinueMode::AutoFollow),
        wait_of(4, "After", 60.0),
    ];
    let mut s = show.with(main, vec![]);
    for _ in 0..3 {
        go(&mut s);
    }
    s.advance(1.0);
    rows_say(
        &s,
        &[("Music", "playing"), ("Song", "playing"), ("After", "")],
    );
    s.advance(1.0);
    rows_say(&s, &[("Music", ""), ("Song", ""), ("After", "playing")]);
}

/// Paused, the Fade holds the levels and goes on from them; stopped, they stay and nothing stops; and
/// Revert Fade Changes, in Show Mode too, puts them back.
#[test]
fn d6_a_fade_paused_stopped_and_reverted() {
    let show = Lists::new();
    let down = show.fade(2, EFFECTS, -20.0, true);
    let mut s = fading(show, vec![down]);
    go(&mut s);
    s.advance(0.8);
    press_active(&mut s, strings::PAUSE, "Fade");
    let held = loud(&mut s, RAIN);
    assert!(held < TONE * 0.9 && held > TONE * 0.11, "{held}");
    s.advance(3.0);
    assert!((loud(&mut s, RAIN) - held).abs() < 0.002, "it holds");
    press_active(&mut s, strings::RESUME, "Fade");
    s.advance(0.3);
    // A Fade's own panic is its stop.
    press_active(&mut s, strings::PANIC_CUE, "Fade");
    let stopped = loud(&mut s, RAIN);
    assert!(stopped < held, "it went on: {stopped} from {held}");
    s.advance(3.0);
    assert!((loud(&mut s, RAIN) - stopped).abs() < 0.002);
    rows_say(&s, &[("Rain", "playing"), ("Storm", "playing")]);
    click_row(&mut s, "Fade");
    s.key(CONTROL | Modifiers::SHIFT, Key::CloseBracket);
    s.settle();
    s.menu(strings::menu::TOOLS, strings::menu::REVERT_FADE);
    s.advance(0.5);
    sounds_at(&mut s, RAIN, 0.0);
    sounds_at(&mut s, THUNDER, -6.0);
}

/// Two Fades selected are both reverted; one selected with another cue is, and that cue plays on.
#[test]
fn d6_two_fades_and_a_mixed_selection_reverted() {
    let show = Lists::new();
    let down = show.fade(2, EFFECTS, -20.0, false);
    let mut softer = show.fade(3, EFFECTS, -20.0, false);
    softer.name = "Softer".into();
    if let CueKind::Fade { target, .. } = &mut softer.kind {
        *target = Some(cue_id(MUSIC));
    }
    let mut s = fading(show, vec![down, softer]);
    for others in [["Fade", "Softer"], ["Music", "Softer"]] {
        click_row(&mut s, "Fade");
        go(&mut s);
        go(&mut s);
        s.advance(2.5);
        sounds_at(&mut s, RAIN, -20.0);
        sounds_at(&mut s, MUSIC, -20.0);
        let rows = others.map(|n| s.row_names().iter().position(|r| r == n).unwrap());
        select(&mut s, &rows);
        s.menu(strings::menu::TOOLS, strings::menu::REVERT_FADE);
        s.advance(0.5);
        sounds_at(&mut s, MUSIC, 0.0);
        rows_say(&s, &[("Music", "playing")]);
        let both = others[0] == "Fade";
        sounds_at(&mut s, RAIN, if both { 0.0 } else { -20.0 });
    }
}

/// With nothing playing in the list the Fade runs its time, warns of nothing, and the cue after it
/// starts.
#[test]
fn d7_a_fade_of_an_idle_list() {
    let show = Lists::new();
    let down = show.fade(1, EFFECTS, -20.0, false);
    let main = vec![
        then(down, openlab_core::ContinueMode::AutoFollow),
        wait_of(2, "After", 60.0),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    go(&mut s);
    s.advance(1.0);
    rows_say(&s, &[("Fade", "playing"), ("After", "")]);
    s.advance(1.5);
    rows_say(&s, &[("Fade", ""), ("After", "playing")]);
    assert_eq!(warned(&mut s, "Fade"), 0);
}

/// Copied and pasted in its show, a Start keeps the list; in another show it has no target and is broken,
/// though a list there has that number.
#[test]
fn x2_a_cue_aimed_at_a_list_copied_and_pasted() {
    let mut s = with_lists(&["Start"]);
    type_target(&mut s, 0, Some("E"));
    select(&mut s, &[0]);
    s.copy();
    s.paste();
    s.until("the copy", |s| s.row_names().len() == 2);
    assert_eq!(target_cell(&s, 1), "E");
    assert!(!is_broken(&s, 1));
    let first = s.dir.path().join("first.openlab");
    s.picks.borrow_mut().push_back(first);
    s.key(CONTROL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    s.key(CONTROL, Key::W);
    s.until("it is closed", |s| s.h.state().windows().is_empty());

    s.click(strings::LAUNCH_NEW);
    s.until("another show", |s| !s.h.state().windows().is_empty());
    let id = CueListId(uuid::Uuid::from_u128(0xE2));
    s.edit(Command::AddCueList {
        index: 1,
        id,
        name: "Effects".into(),
    });
    s.edit(numbered(id, Some("E")));
    s.paste();
    s.until("the copy", |s| s.row_names().len() == 1);
    s.settle();
    assert_eq!(aimed_at(&s, 0), None);
    assert_eq!(target_cell(&s, 0), strings::NO_TARGET);
    assert!(is_broken(&s, 0));
}

/// Every kind that can be aimed at a list and at a cart, saved, closed and opened: as they were, with
/// nothing broken and nothing to warn of.
#[test]
fn x3_saved_closed_and_opened() {
    let show = Lists::new();
    let kinds = [
        "start", "stop", "pause", "load", "reset", "go_to", "arm", "disarm",
    ];
    let mut main = Vec::new();
    for (from, list, number) in [(100, EFFECTS, "E"), (200, SPOTS, "S")] {
        for (n, kind) in (from..).zip(kinds) {
            main.push(acting(
                n,
                &format!("{kind} {number}"),
                kind,
                list.as_target(),
            ));
        }
        let mut fade = show.fade(from + 50, list, -20.0, false);
        fade.name = format!("fade {number}");
        main.push(fade);
    }
    let names: Vec<_> = main.iter().map(|c| c.name.clone()).collect();
    let turns = [("new target E", EFFECTS), ("new target S", SPOTS)];
    for (n, (name, list)) in (300..).zip(turns) {
        let kind = CueKind::Target {
            target: Some(cue_id(100)),
            new_target: Some(list.as_target()),
        };
        main.push(named(n, name, kind));
    }
    let mut s = show.with(main, vec![]);
    let file = s.dir.path().join("Pairs.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CONTROL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    let before = s.store().workspace().clone();
    s.key(CONTROL, Key::W);
    s.until("it is closed", |s| s.h.state().windows().is_empty());
    s.open_recent("Pairs");
    s.until("it is open again", |s| !s.h.state().windows().is_empty());
    s.settle();
    // Room for every row.
    s.h.set_size(egui::vec2(1500.0, 1600.0));
    s.frame();
    assert_eq!(*s.store().workspace(), before);
    for name in &names {
        let number = &name[name.len() - 1..];
        assert_eq!(s.cell_words(name, Field::Target), number, "{name}");
    }
    for name in names.iter().map(String::as_str).chain(turns.map(|t| t.0)) {
        assert!(!says(&s, name).starts_with("broken"), "{name}");
        assert_eq!(warned(&mut s, name), 0, "{name}");
    }
    for (name, list) in turns {
        click_row(&mut s, name);
        press(&mut s, Role::Tab, "New Target");
        let number = s.store().list(list).unwrap().number.clone();
        assert_eq!(Some(field(&s, strings::NEW_TARGET)), number, "{name}");
    }
}

/// A Target cue run: the Start it changed is a GO on the list, while its cell still shows the target it is
/// saved with; reset, it starts that again.
#[test]
fn x4_a_target_cue_aims_a_start_at_a_list_until_it_is_reset() {
    let show = Lists::new();
    let numbered = |number: &str, cue: Cue| Cue {
        number: Some(number.into()),
        ..cue
    };
    let main = vec![
        named(
            1,
            "Turn",
            CueKind::Target {
                target: Some(cue_id(2)),
                new_target: Some(EFFECTS.as_target()),
            },
        ),
        acting(2, "Storm", "start", cue_id(4)),
        acting(3, "Fresh", "reset", cue_id(2)),
        numbered("4", wait_of(4, "Own", 60.0)),
    ];
    let effects = show.three();
    let mut s = show.with(main, effects);
    go(&mut s);
    go(&mut s);
    rows_say(&s, &[("Rain", "playing"), ("4 \u{b7} Own", "")]);
    assert_eq!(s.cell_words("Storm", Field::Target), "4");
    go(&mut s);
    click_row(&mut s, "Storm");
    go(&mut s);
    rows_say(
        &s,
        &[("4 \u{b7} Own", "playing"), ("Thunder", "standing by")],
    );
}

/// An OSC message with one argument, a text.
fn osc(address: &str, text: Option<&str>) -> Vec<u8> {
    let word = |packet: &mut Vec<u8>, text: &str| {
        packet.extend_from_slice(text.as_bytes());
        packet.resize((packet.len() / 4 + 1) * 4, 0);
    };
    let mut packet = Vec::new();
    word(&mut packet, address);
    word(&mut packet, if text.is_some() { ",s" } else { "," });
    if let Some(text) = text {
        word(&mut packet, text);
    }
    packet
}

/// A console sets and reads a cue's target by number and by id: the cell shows it at once. What cannot be
/// is answered with an error and changes nothing, and so is a change without the right to edit.
#[test]
fn x5_a_consoles_target_shows_in_the_cell() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    let mut s = lists_in(s, &["Start", "Devamp"]);
    let mut console = listening(&mut s);
    // Each packet between two C0 bytes, both ways. What is taken gets no answer.
    let mut told = console.try_clone().unwrap();
    let mut tell = |address: &str, text: Option<&str>| {
        use std::io::Write as _;
        let packet = [&[0xC0], &osc(address, text)[..], &[0xC0]].concat();
        told.write_all(&packet).unwrap();
    };
    let mut answer = || {
        use std::io::Read as _;
        let (mut answer, mut byte) = (Vec::new(), [0]);
        while answer.len() < 2 || answer.last() != Some(&0xC0) {
            console.read_exact(&mut byte).expect("an answer");
            answer.push(byte[0]);
        }
        String::from_utf8_lossy(&answer).into_owned()
    };
    let rights = |s: &mut Screen, edit: bool| {
        s.edit(Command::SetOscRights {
            target: openlab_core::OscRightsTarget::NoPasscode,
            rights: openlab_core::OscRights {
                edit,
                ..openlab_core::OscRights::ALL
            },
        });
    };
    let number = "/cue/1/cueTargetNumber";
    rights(&mut s, false);
    tell(number, Some("E"));
    let refused = answer();
    assert!(refused.contains(r#""status":"denied""#), "{refused}");
    s.settle();
    assert_eq!(target_cell(&s, 0), strings::NO_TARGET);
    rights(&mut s, true);
    tell("/connect", None);
    let connected = answer();
    assert!(connected.contains("edit"), "{connected}");
    let effects = EFFECTS.0.to_string();
    let id = "/cue/1/cueTargetID";
    for (address, set, shown) in [
        (number, "E", "E"),
        (id, "none", strings::NO_TARGET),
        (id, effects.as_str(), "E"),
    ] {
        tell(address, Some(set));
        s.until("the cell shows it", |s| target_cell(s, 0) == shown);
    }
    tell(number, None);
    let read = answer();
    assert!(read.contains(r#""data":"E""#), "{read}");
    tell(id, None);
    let read = answer().to_lowercase();
    assert!(read.contains(&effects), "{read}");
    for (address, set) in [(number, "nobody"), ("/cue/2/cueTargetNumber", "E")] {
        tell(address, Some(set));
        let refused = answer();
        assert!(refused.contains(r#""status":"error""#), "{refused}");
    }
    s.settle();
    assert_eq!(target_cell(&s, 0), "E");
    assert_eq!(target_cell(&s, 1), strings::NO_TARGET);
}

/// A console connected to the show's own OSC port, with every right.
fn listening(s: &mut Screen) -> std::net::TcpStream {
    s.edit(Command::SetOscRights {
        target: openlab_core::OscRightsTarget::NoPasscode,
        rights: openlab_core::OscRights::ALL,
    });
    let port = s.osc_port();
    let console = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let limit = std::time::Duration::from_secs(20);
    console.set_read_timeout(Some(limit)).unwrap();
    console
}

/// A console ticks a playlist's Loop and Shuffle: the boxes of the open tab show it at once.
#[test]
fn a_consoles_loop_and_shuffle_show_in_the_playlists_boxes() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    with_cue(&mut s, "Group", "Mode");
    press(&mut s, Role::RadioButton, "Playlist");
    press(&mut s, Role::Tab, "Playlist");
    s.edit(Command::SetOscRights {
        target: openlab_core::OscRightsTarget::NoPasscode,
        rights: openlab_core::OscRights::ALL,
    });
    let port = s.osc_port();
    let remote = (std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), port);
    let id = cue(&s).id.0.to_string().to_uppercase();
    let boxes = |s: &Screen| {
        [strings::PLAYLIST_LOOP, strings::PLAYLIST_SHUFFLE].map(|b| ticked(s, Role::CheckBox, b))
    };
    assert_eq!(boxes(&s), [false; 2]);
    for (word, now) in [("doLoop", [true, false]), ("doShuffle", [true, true])] {
        common::send_osc(&remote, &format!("/cue_id/{id}/playlist/{word}/toggle"));
        s.until("the box", |s| boxes(s) == now);
    }
}

/// Input from this computer is off: a remote's GO here does nothing and is answered so. It turns input on
/// itself: the footer's red words go at once, and its GO plays.
#[test]
fn a_remote_can_turn_input_on_again() {
    use std::io::{Read as _, Write as _};
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0]);
    let mut console = listening(&mut s);
    let packet = |address: &str| [&[0xC0], &osc(address, None)[..], &[0xC0]].concat();

    s.request(openlab_core::protocol::Request::SetNetworkInputOverrides {
        external_disabled: false,
        local_disabled: true,
    })
    .unwrap();
    s.until("the footer says so", |s| {
        s.advance(0.3);
        s.shows(strings::LOCAL_INPUT_OFF)
    });
    console.write_all(&packet("/go")).unwrap();
    let (mut answer, mut byte) = (Vec::new(), [0]);
    while answer.len() < 2 || answer.last() != Some(&0xC0) {
        console.read_exact(&mut byte).expect("an answer");
        answer.push(byte[0]);
    }
    let answer = String::from_utf8_lossy(&answer).into_owned();
    assert!(answer.contains(r#""status":"error""#), "{answer}");
    s.settle();
    assert!(!s.store().is_playing());

    console
        .write_all(&packet("/overrides/toggleNetworkLocalInput"))
        .unwrap();
    s.until("the words go", |s| {
        s.advance(0.05);
        !s.shows(strings::LOCAL_INPUT_OFF)
    });
    assert!(!s.shows(strings::LOCAL_INPUT_OFF_LONG), "nor the mark");
    console.write_all(&packet("/go")).unwrap();
    s.until("it plays", |s| s.store().is_playing());
}

/// A workspace of QLab whose Start, Fade and Target cues name a list and a cart: they arrive so aimed,
/// and the notes say nothing of it.
#[test]
fn x6_a_qlab_workspace_whose_cues_name_a_list_and_a_cart() {
    use strings::settings as words;
    let mut s = Screen::new();
    let file = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/list-targets.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_CREATE));
    s.click(words::QLAB_CREATE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.until("the notes", |s| s.shows(words::QLAB_NOTES_DONE));
    let saved = s.dir.path().join("notes.txt");
    s.picks.borrow_mut().push_back(saved.clone());
    s.click(words::QLAB_NOTES_SAVE);
    s.until("the notes are written", |_| saved.exists());
    let notes = std::fs::read_to_string(&saved).unwrap();
    let notes = notes.replace("list-targets", "");
    assert!(!notes.contains("target"), "{notes}");
    s.click(words::QLAB_NOTES_DONE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.settle();
    let lists = &s.store().workspace().cue_lists;
    let [effects, spots] = [1, 2].map(|at| Some(lists[at].id.as_target()));
    assert_eq!([0, 1].map(|at| aimed_at(&s, at)), [effects, spots]);
    assert_eq!(row(&s, 2).kind.new_target(), effects);
    assert_eq!(target_cell(&s, 0), "E");
    assert_eq!(target_cell(&s, 1), "S");
    for at in [0, 2] {
        assert!(!is_broken(&s, at), "row {at}");
    }
}

/// A Target cue's new target that is a list reads in its field by the list's number, typed there
/// or set elsewhere, and is refused where the cue it retargets cannot act on a list.
#[test]
fn a_target_cues_new_target_that_is_a_list_shows_the_lists_number() {
    let mut s = with_lists(&["Start", "Devamp", "Target"]);
    select(&mut s, &[2]);
    fill(&mut s, "Target", "1");
    press(&mut s, Role::Tab, "New Target");
    fill(&mut s, strings::NEW_TARGET, "E");
    s.settle();
    let CueKind::Target { new_target, .. } = row(&s, 2).kind else {
        panic!("a Target cue");
    };
    assert_eq!(new_target, Some(EFFECTS.as_target()));
    assert_eq!(field(&s, strings::NEW_TARGET), "E");
    s.edit(numbered(EFFECTS, Some("20")));
    assert_eq!(field(&s, strings::NEW_TARGET), "20");
    press(&mut s, Role::Tab, "Basics");
    fill(&mut s, "Target", "2");
    press(&mut s, Role::Tab, "New Target");
    fill(&mut s, strings::NEW_TARGET, "S");
    assert!(s.shows(strings::WRONG_TARGET));
    assert_eq!(field(&s, strings::NEW_TARGET), "20");
}

/// A Target cell opened and left as it was changes nothing, whatever others (a collaborator, OSC)
/// did to the numbers while it was open: the target is never swapped for a cue or cleared. Nor is
/// a name changed elsewhere put back.
#[test]
fn a_cell_left_as_it_was_changes_nothing_when_numbers_change_meanwhile() {
    let mut s = with_lists(&["Memo", "Start"]);
    let memo = row(&s, 0).id;
    let start = row(&s, 1).id;
    let cue_number = |number: &str| Command::SetCueNumbers {
        numbers: vec![openlab_core::NumberAssignment {
            id: memo,
            number: Some(number.to_owned()),
        }],
    };
    let name = Command::SetCueProperty {
        id: start,
        property: CueProperty::Name {
            value: "Elsewhere".into(),
        },
    };
    let list = |number| numbered(EFFECTS, number);
    let cases = [
        (
            Field::Target,
            "a cue takes its number",
            Some("E"),
            "1",
            cue_number("E"),
        ),
        (
            Field::Target,
            "the cue gives it up",
            Some("E"),
            "E",
            cue_number("1"),
        ),
        (
            Field::Target,
            "the list gets one",
            None,
            "1",
            list(Some("20")),
        ),
        (Field::Name, "renamed", Some("E"), "1", name),
    ];
    for (field, what, of_list, of_cue, meanwhile) in cases {
        s.edit(cue_number(of_cue));
        s.edit(list(of_list));
        s.edit(Command::SetCueProperty {
            id: start,
            property: CueProperty::Target {
                value: Some(EFFECTS.as_target()),
            },
        });
        for _ in 0..60 {
            s.frame();
        }
        let cell = cell_at(&s, 1, field);
        s.double_click_at(cell);
        assert!(s.window().editing.is_some(), "{what}");
        s.edit(meanwhile);
        assert!(s.window().editing.is_some(), "{what}");
        s.key(PLAIN, Key::Enter);
        s.settle();
        assert!(s.window().editing.is_none(), "{what}");
        assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()), "{what}");
    }
    assert_eq!(row(&s, 1).name, "Elsewhere");
}

/// A Target emptied, in its cell or in the inspector, is cleared, also when a cue has come to have
/// the list's number meanwhile and the target reads empty by then.
#[test]
fn a_target_emptied_is_cleared_though_it_reads_empty_by_then() {
    let mut s = with_lists(&["Memo", "Start"]);
    let memo = row(&s, 0).id;
    let cue_number = |number: &str| Command::SetCueNumbers {
        numbers: vec![openlab_core::NumberAssignment {
            id: memo,
            number: Some(number.to_owned()),
        }],
    };
    for in_cell in [true, false] {
        s.edit(cue_number("1"));
        type_target(&mut s, 1, Some("E"));
        assert_eq!(aimed_at(&s, 1), Some(EFFECTS.as_target()));
        for _ in 0..60 {
            s.frame();
        }
        if in_cell {
            let cell = cell_at(&s, 1, Field::Target);
            s.double_click_at(cell);
        } else {
            select(&mut s, &[1]);
            let at = widget(&s, Role::TextInput, "Target").center();
            s.click_at(at, PLAIN);
        }
        s.key(CONTROL, Key::A);
        s.key(PLAIN, Key::Backspace);
        s.edit(cue_number("E"));
        s.key(PLAIN, Key::Enter);
        s.settle();
        assert_eq!(aimed_at(&s, 1), None, "in the cell: {in_cell}");
    }
}

/// Show Mode set by a remote over OSC while a cue's notes are half typed, in the least window: the inspector
/// goes and comes back, and the notes hold what was typed. What cannot be stored is kept or named.
#[test]
fn osc_show_mode_keeps_typed_text() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, Look::default(), dir);
    s.click(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0]);
    let mut console = listening(&mut s);
    s.h.set_size(MIN_SIZE);
    s.frame();
    s.frame();
    let id = s.window().rows.all()[0].cue;
    let mut switch = |s: &mut Screen, on: bool| {
        let message = if on {
            let mut packet = b"/showMode\0\0\0,i\0\0".to_vec();
            packet.extend(1_i32.to_be_bytes());
            packet
        } else {
            osc("/toggleEditShowMode", None)
        };
        let packet = [&[0xC0], &message[..], &[0xC0]].concat();
        console.write_all(&packet).unwrap();
        s.until("the mode", |s| s.store().document.show_mode == on);
        s.settle();
    };
    let first = s.row(&s.row_names()[0]).center();
    let notes = |s: &mut Screen, text: &str| {
        s.click_at(first, PLAIN);
        s.settle();
        s.key(PLAIN, Key::O);
        s.settle();
        s.key(Modifiers::COMMAND, Key::A);
        // In one piece: the long one is laid out once.
        s.h.event(egui::Event::Text(text.into()));
        s.frame();
    };
    let stored = |s: &Screen| s.store().cue(id).unwrap().notes.clone();

    notes(&mut s, "Wait for the soprano");
    assert_eq!(stored(&s), "", "half typed");
    switch(&mut s, true);
    s.until("the notes are in the show", |s| {
        stored(s) == "Wait for the soprano"
    });
    assert!(
        !s.shows(strings::tab(openlab_app::ui::inspector::Tab::Basics)),
        "the inspector goes"
    );
    switch(&mut s, false);
    assert!(
        s.shows(strings::tab(openlab_app::ui::inspector::Tab::Basics)),
        "and comes back"
    );
    assert_eq!(field(&s, strings::NOTES), "Wait for the soprano");

    // Too long for the engine: they go to the notes file, which the footer names.
    let long = "x".repeat(64 * 1024 + 1);
    notes(&mut s, &long);
    switch(&mut s, true);
    let file = s.dir.path().join("openLab").join("unsaved-notes.txt");
    s.until("they are kept", |_| {
        std::fs::read_to_string(&file).is_ok_and(|kept| kept.contains(&long))
    });
    s.settle();
    assert!(s.shows("unsaved-notes.txt"), "{:?}", s.drawn());
    switch(&mut s, false);
    assert_eq!(stored(&s), "Wait for the soprano");

    // A time that is none: the footer has the words.
    if s.shows(strings::NOTES_COPY) {
        s.click(strings::NOTES_COPY);
    }
    s.click_at(first, PLAIN);
    s.settle();
    s.key(PLAIN, Key::E);
    s.settle();
    s.type_text("abc");
    s.frame();
    switch(&mut s, true);
    assert!(s.shows("\u{201c}abc\u{201d}"), "{:?}", s.drawn());
    switch(&mut s, false);

    // The same in a window of the list's own, on a cue that is not standing by.
    s.add_waits(&[30.0]);
    s.h.set_size(egui::vec2(1280.0, 800.0));
    s.settle();
    s.click(strings::action(
        openlab_app::ui::actions::Action::ToggleSidebar,
    ));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    let name = s.row_names()[1].clone();
    let there = common::all_at(&s, &name)[1].center();
    s.click_at(there, PLAIN);
    s.settle();
    s.key(PLAIN, Key::E);
    s.settle();
    s.type_text("xyz");
    s.frame();
    assert!(
        s.window().editing.is_none(),
        "not the workspace window's cell"
    );
    switch(&mut s, true);
    assert!(s.shows("\u{201c}xyz\u{201d}"), "{:?}", s.drawn());
}

/// The `Playlist` test show, its files made: a playlist of three 10 s tones, a second whose last
/// child is 1 s long, and a memo.
fn playlist_show() -> Screen {
    let mut s = Screen::new();
    let dir = s.dir.path().join("show");
    std::fs::create_dir_all(dir.join("media")).unwrap();
    let file = dir.join("Playlist.openlab");
    let stored = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../mac/TestShows/Playlist/Playlist.openlab"
    );
    std::fs::copy(stored, &file).unwrap();
    for (name, seconds) in [("a", 10.0), ("b", 10.0), ("c", 10.0), ("short", 1.0)] {
        common::wav(&dir.join(format!("media/{name}.wav")), seconds);
    }
    s.hand_over(vec![file]);
    s.until("the show", |s| !s.h.state().windows().is_empty());
    s.until("the files read", |s| s.store().durations.len() == 5);
    s.settle();
    s
}

/// The cue of the list's row titled `title`.
fn titled<'a>(s: &'a Screen, title: &str) -> &'a Cue {
    let store = s.store();
    let mut rows = s.window().rows.all().iter();
    let row = rows
        .find(|r| openlab_app::cues::title(store, store.cue(r.cue).unwrap()) == title)
        .unwrap_or_else(|| panic!("no row {title} in {:?}", s.row_names()));
    store.cue(row.cue).unwrap()
}

fn crossfade(s: &Screen, title: &str) -> openlab_core::PlaylistCrossfade {
    match &titled(s, title).kind {
        CueKind::Group { crossfade, .. } => (**crossfade).clone(),
        _ => panic!("not a group"),
    }
}

fn pick_row(s: &mut Screen, title: &str, modifiers: Modifiers) {
    let at = s.row(title).center();
    s.click_at(at, modifiers);
    s.settle();
}

/// The room round the graph for the handles at its corners.
const HANDLES: f32 = 6.0;

/// Where the graph of one side of the crossfade is, without the room for its handles.
fn plot(s: &Screen, side: &str) -> Rect {
    widget(s, Role::Image, side).shrink(HANDLES)
}

/// The place at `t` across and `v` up a graph.
fn on_graph(plot: Rect, t: f32, v: f32) -> egui::Pos2 {
    egui::pos2(
        plot.left() + t * plot.width(),
        plot.bottom() - v * plot.height(),
    )
}

fn greyed(s: &Screen, role: Role, name: &str) -> bool {
    let node = s.h.get_by_role_and_label(role, name);
    node.accesskit_node().is_disabled()
}

const HOUSE: &str = "1 \u{b7} House music";
const INTERVAL: &str = "2 \u{b7} Interval music";

#[test]
fn the_playlist_tab_edits_undo_and_show_mode() {
    let mut s = playlist_show();
    pick_row(&mut s, HOUSE, PLAIN);
    press(&mut s, Role::Tab, "Playlist");
    // Off: the ticks alone work, and no graph is drawn.
    assert!(!ticked(&s, Role::CheckBox, strings::CROSSFADE));
    assert!(greyed(&s, Role::TextInput, strings::CROSSFADE_TIME));
    assert!(greyed(&s, Role::Button, strings::CROSSFADE_RESET));
    assert!(greyed(&s, Role::ComboBox, strings::CROSSFADE_OUT));
    assert!(!greyed(&s, Role::CheckBox, strings::PLAYLIST_LOOP));
    assert!(s.h.query_by_label(strings::CROSSFADE_OUT).is_some());
    assert!(
        s.h.query_by_role_and_label(Role::Image, strings::CROSSFADE_OUT)
            .is_none()
    );

    press(&mut s, Role::CheckBox, strings::CROSSFADE);
    assert!(crossfade(&s, HOUSE).on);
    assert!(!greyed(&s, Role::TextInput, strings::CROSSFADE_TIME));
    assert!(!greyed(&s, Role::ComboBox, strings::CROSSFADE_IN));
    assert!(s.shows("Outgoing, 3.0 s"));
    fill(&mut s, strings::CROSSFADE_TIME, "2");
    assert_eq!(crossfade(&s, HOUSE).duration, 2.0);
    assert!(s.shows("Incoming, 2.0 s"));
    undo(&mut s);
    assert_eq!(crossfade(&s, HOUSE).duration, 3.0);
    fill(&mut s, strings::CROSSFADE_TIME, "2");

    // A press on the straight line of a custom curve adds a point and carries it: one step.
    choose(&mut s, strings::CROSSFADE_OUT, "Custom");
    let out = plot(&s, strings::CROSSFADE_OUT);
    s.drag(on_graph(out, 0.4, 0.6), on_graph(out, 0.35, 0.8));
    s.settle();
    let points = crossfade(&s, HOUSE).fade_out.shape.points;
    let [point] = points.as_slice() else {
        panic!("{points:?}");
    };
    assert!((point.t - 0.35).abs() < 0.02 && (point.v - 0.8).abs() < 0.02);
    assert!(crossfade(&s, HOUSE).fade_in.shape.points.is_empty());
    undo(&mut s);
    assert!(crossfade(&s, HOUSE).fade_out.shape.points.is_empty());
    s.click_at(on_graph(out, 0.4, 0.6), PLAIN);
    s.settle();
    // Its time and level stand in the column's foot, and can be typed.
    assert_eq!(field(&s, strings::CROSSFADE_POINT_LEVEL), "60%");
    fill(&mut s, strings::CROSSFADE_POINT_LEVEL, "50");
    assert!((crossfade(&s, HOUSE).fade_out.shape.points[0].v - 0.5).abs() < 0.001);
    fill(&mut s, strings::CROSSFADE_POINT_TIME, "0.5");
    assert!((crossfade(&s, HOUSE).fade_out.shape.points[0].t - 0.25).abs() < 0.001);
    assert_eq!(field(&s, strings::CROSSFADE_POINT_LEVEL), "50%");
    fill(&mut s, strings::CROSSFADE_POINT_LEVEL, "200");
    assert!(s.shows(strings::BAD_CROSSFADE_LEVEL));

    // With a point of one curve chosen, a press on the other's line adds a point there, and
    // that one is chosen: the first curve's stays as it was.
    choose(&mut s, strings::CROSSFADE_IN, "Straight lines");
    s.click_at(on_graph(out, 0.25, 0.5), PLAIN);
    s.settle();
    let held = crossfade(&s, HOUSE).fade_out;
    s.click_at(on_graph(out, 0.75, 0.75), PLAIN);
    s.settle();
    assert_eq!(crossfade(&s, HOUSE).fade_in.shape.points.len(), 1);
    assert_eq!(crossfade(&s, HOUSE).fade_out, held);
    assert_eq!(field(&s, strings::CROSSFADE_POINT_LEVEL), "75%");
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert!(crossfade(&s, HOUSE).fade_in.shape.points.is_empty());
    assert_eq!(crossfade(&s, HOUSE).fade_out, held);
    assert_eq!(s.row_names().len(), 8, "Delete took a point, not the cue");

    // A press beside both curves lets the chosen point go, and Delete then takes nothing.
    s.click_at(on_graph(out, 0.25, 0.5), PLAIN);
    s.settle();
    assert!(field(&s, strings::CROSSFADE_POINT_LEVEL).ends_with('%'));
    s.click_at(on_graph(out, 0.6, 0.97), PLAIN);
    s.settle();
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, strings::CROSSFADE_POINT_TIME)
            .is_none()
    );
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(crossfade(&s, HOUSE).fade_out, held);
    assert_eq!(s.row_names().len(), 8);
    // Nor after a press on a curve that has no points to choose.
    let line = plot(&s, strings::CROSSFADE_IN);
    s.click_at(on_graph(line, 0.5, 0.5), PLAIN);
    s.settle();
    s.key(PLAIN, Key::Delete);
    s.settle();
    assert_eq!(s.row_names().len(), 8);

    // An end moved in time: one step, and the length beside the menu says so.
    let ends = plot(&s, strings::CROSSFADE_IN);
    s.drag(on_graph(ends, 0.0, 0.0), on_graph(ends, 0.25, 0.3));
    s.settle();
    assert!((crossfade(&s, HOUSE).fade_in.start - 0.25).abs() < 0.01);
    assert!(s.shows("Incoming, 1.5 s"));
    assert_eq!(field(&s, strings::CROSSFADE_POINT_TIME), "00:00.500");
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, strings::CROSSFADE_POINT_LEVEL)
            .is_none(),
        "an end has no level"
    );
    undo(&mut s);
    assert_eq!(crossfade(&s, HOUSE).fade_in.start, 0.0);
    s.drag(on_graph(ends, 1.0, 1.0), on_graph(ends, 0.5, 0.9));
    s.settle();
    assert!((crossfade(&s, HOUSE).fade_in.end - 0.5).abs() < 0.01);

    // Reset: 3 s and S-curves, the crossfade still on, in one step.
    let before = crossfade(&s, HOUSE);
    press(&mut s, Role::Button, strings::CROSSFADE_RESET);
    let reset = openlab_core::PlaylistCrossfade {
        on: true,
        ..Default::default()
    };
    assert_eq!(crossfade(&s, HOUSE), reset);
    undo(&mut s);
    assert_eq!(crossfade(&s, HOUSE), before);

    // Shuffle and loop, asked for before the engine answers the first, both hold.
    let shuffle = widget(&s, Role::CheckBox, strings::PLAYLIST_SHUFFLE).center();
    let looped = widget(&s, Role::CheckBox, strings::PLAYLIST_LOOP).center();
    let held = s.pause_engine();
    s.click_at(shuffle, PLAIN);
    s.click_at(looped, PLAIN);
    drop(held);
    s.settle();
    let CueKind::Group { mode, .. } = titled(&s, HOUSE).kind else {
        panic!("not a group");
    };
    let both = GroupMode::Playlist {
        loop_: true,
        shuffle: true,
    };
    assert_eq!(mode, both);

    // Show Mode: the popped-out inspector reads the tab, and nothing changes it.
    press(&mut s, Role::Button, strings::POP_OUT);
    s.menu(strings::menu::VIEW, strings::menu::SHOW_MODE);
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    assert!(greyed(&s, Role::CheckBox, strings::CROSSFADE));
    assert!(greyed(&s, Role::TextInput, strings::CROSSFADE_TIME));
    assert!(greyed(&s, Role::ComboBox, strings::CROSSFADE_OUT));
    let ends = plot(&s, strings::CROSSFADE_IN);
    let held = crossfade(&s, HOUSE);
    s.drag(on_graph(ends, 0.0, 0.0), on_graph(ends, 0.3, 0.3));
    s.settle();
    s.click_at(on_graph(ends, 0.4, 0.6), PLAIN);
    s.settle();
    assert_eq!(crossfade(&s, HOUSE), held);
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, strings::CROSSFADE_POINT_TIME)
            .is_none()
    );
}

#[test]
fn several_playlists_that_differ_read_mixed_and_an_edit_keeps_each_cues_rest() {
    let mut s = playlist_show();
    // The second playlist of the show has its crossfade on already.
    for (title, seconds, on) in [(HOUSE, "2", false), (INTERVAL, "5", true)] {
        pick_row(&mut s, title, PLAIN);
        press(&mut s, Role::Tab, "Playlist");
        assert_eq!(ticked(&s, Role::CheckBox, strings::CROSSFADE), on);
        if !on {
            press(&mut s, Role::CheckBox, strings::CROSSFADE);
        }
        fill(&mut s, strings::CROSSFADE_TIME, seconds);
    }
    pick_row(&mut s, HOUSE, CONTROL);
    press(&mut s, Role::Tab, "Playlist");
    assert!(ticked(&s, Role::CheckBox, strings::CROSSFADE));
    assert_eq!(field(&s, strings::CROSSFADE_TIME), "");
    assert!(s.shows(strings::CROSSFADE_OUT), "no length for both");

    // The curves are alike, so the graph is there, and a point goes into each.
    choose(&mut s, strings::CROSSFADE_OUT, "Custom");
    let out = plot(&s, strings::CROSSFADE_OUT);
    s.click_at(on_graph(out, 0.4, 0.6), PLAIN);
    s.settle();
    for (title, seconds) in [(HOUSE, 2.0), (INTERVAL, 5.0)] {
        let held = crossfade(&s, title);
        assert_eq!(held.duration, seconds);
        assert_eq!(held.fade_out.shape.points.len(), 1, "{title}");
    }
    assert!(
        s.h.query_by_role_and_label(Role::TextInput, strings::CROSSFADE_POINT_TIME)
            .is_none(),
        "their times differ"
    );
    undo(&mut s);
    assert!(crossfade(&s, INTERVAL).fade_out.shape.points.is_empty());
    assert!(crossfade(&s, HOUSE).fade_out.shape.points.is_empty());

    // One off and one on: mixed, a click turns both on. Curves that differ draw no graph.
    pick_row(&mut s, INTERVAL, PLAIN);
    choose(&mut s, strings::CROSSFADE_IN, "Custom");
    press(&mut s, Role::CheckBox, strings::CROSSFADE);
    pick_row(&mut s, HOUSE, CONTROL);
    let tick =
        s.h.get_by_role_and_label(Role::CheckBox, strings::CROSSFADE);
    assert_eq!(
        tick.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True),
        "a mixed box is ticked for a reader"
    );
    assert!(greyed(&s, Role::TextInput, strings::CROSSFADE_TIME));
    press(&mut s, Role::CheckBox, strings::CROSSFADE);
    assert!(crossfade(&s, HOUSE).on && crossfade(&s, INTERVAL).on);
    assert!(
        s.h.query_by_role_and_label(Role::Image, strings::CROSSFADE_OUT)
            .is_none()
    );
}

/// The drawings in the status column of the row titled `title`, by their names.
fn marks(s: &Screen, title: &str) -> Vec<String> {
    let row = s.row(title);
    let column = Rect::from_min_size(row.left_top(), egui::vec2(48.0, row.height()));
    let textures = s.h.ctx.tex_manager();
    let textures = textures.read();
    let shapes = s.h.output().shapes.iter();
    shapes
        .filter_map(|c| match &c.shape {
            egui::Shape::Mesh(m) if column.contains(m.calc_bounds().center()) => textures
                .meta(m.texture_id)
                .and_then(|t| t.name.strip_prefix("icon "))
                .and_then(|name| name.split(' ').next())
                .map(str::to_owned),
            _ => None,
        })
        .collect()
}

fn has_mark(s: &Screen, title: &str, mark: &str) -> bool {
    marks(s, title).iter().any(|m| m == mark)
}

#[test]
fn narrow_window_and_the_crossfade_mark() {
    let mut s = playlist_show();
    // The child too short for its crossfade is broken while there is one, and says why.
    let chime = "2.2 \u{b7} Chime";
    let broken = format!("{chime}, broken");
    s.until("the short cue is broken", |s| s.shows(&broken));
    pick_row(&mut s, INTERVAL, PLAIN);
    press(&mut s, Role::Tab, "Playlist");
    press(&mut s, Role::CheckBox, strings::CROSSFADE);
    s.until("the short cue heals", |s| !s.shows(&broken));
    press(&mut s, Role::CheckBox, strings::CROSSFADE);
    s.until("the short cue is broken again", |s| s.shows(&broken));
    let at = s.row(chime).left_center() + egui::vec2(14.0, 0.0);
    s.h.hover_at(at);
    for _ in 0..45 {
        s.frame();
    }
    assert!(s.shows("shorter than its playlist"), "the tooltip says why");
    pick_row(&mut s, HOUSE, PLAIN);
    press(&mut s, Role::CheckBox, strings::CROSSFADE);

    // Least window, and popped out: the parts stay apart and inside.
    s.h.set_size(MIN_SIZE);
    s.settle();
    let window = s.h.ctx.content_rect();
    let names = [
        (Role::CheckBox, strings::PLAYLIST_LOOP),
        (Role::Button, strings::CROSSFADE_RESET),
        (Role::ComboBox, strings::CROSSFADE_IN),
        (Role::Image, strings::CROSSFADE_OUT),
    ];
    let apart = |s: &Screen| {
        let graph = widget(s, Role::Image, strings::CROSSFADE_OUT);
        for (role, name) in &names[..3] {
            let at = widget(s, *role, name);
            assert!(window.contains_rect(at), "{name} {at:?}");
            assert!(!at.intersects(graph), "{name} under the graph");
        }
        assert!(window.contains_rect(graph.shrink(HANDLES)));
        assert!(graph.width() > 200.0 && graph.height() > 80.0, "{graph:?}");
    };
    apart(&s);
    press(&mut s, Role::Button, strings::POP_OUT);
    apart(&s);
    press(&mut s, Role::Button, strings::POP_IN);
    s.settle();
    s.h.set_size(egui::vec2(1400.0, 900.0));
    s.settle();

    // As short as the inspector goes, the rows close up and a chosen point's fields are not cut off.
    pick_row(&mut s, HOUSE, PLAIN);
    press(&mut s, Role::Tab, "Playlist");
    let tab = widget(&s, Role::Tab, "Playlist");
    let edge = egui::pos2(700.0, tab.top() - 4.0);
    s.drag(edge, edge + egui::vec2(0.0, 300.0));
    assert!(widget(&s, Role::Tab, "Playlist").top() > tab.top() + 100.0);
    choose(&mut s, strings::CROSSFADE_OUT, "Custom");
    let line = widget(&s, Role::Image, strings::CROSSFADE_OUT).shrink(HANDLES);
    s.click_at(on_graph(line, 0.4, 0.6), PLAIN);
    s.settle();
    let at = widget(&s, Role::TextInput, strings::CROSSFADE_POINT_TIME);
    let bottom = widget(&s, Role::Button, strings::action(Action::ToggleInspector));
    assert!(
        at.bottom() <= bottom.top(),
        "{at:?} under the footer {bottom:?}"
    );
    s.h.set_size(egui::vec2(1400.0, 900.0));
    s.settle();

    // GO: at 8.5 s the first child falls under the second.
    let (first, second) = ("1.1 \u{b7} Slow air", "1.2 \u{b7} March");
    pick_row(&mut s, HOUSE, PLAIN);
    s.click("GO");
    s.advance(5.0);
    s.until("the first child", |s| s.shows(&format!("{first}, playing")));
    assert!(!has_mark(&s, first, "state-crossfading"));
    s.advance(3.5);
    let falling = format!("{first}, playing, crossfading out");
    s.until("the crossfade", |s| s.shows(&falling));
    assert!(
        has_mark(&s, first, "state-crossfading"),
        "{:?}",
        marks(&s, first)
    );
    assert!(!has_mark(&s, second, "state-crossfading"));
    assert!(s.shows(&format!("{second}, playing")));

    // The group closed and opened again: the mark is still there.
    pick_row(&mut s, HOUSE, PLAIN);
    s.key(PLAIN, Key::ArrowLeft);
    s.settle();
    assert!(!s.shows(&falling));
    s.key(PLAIN, Key::ArrowRight);
    s.settle();
    assert!(has_mark(&s, first, "state-crossfading"));

    // Paused, both say paused.
    s.key(PLAIN, Key::P);
    for title in [first, second] {
        let paused = format!("{title}, paused");
        s.until("paused", |s| s.shows(&paused));
        assert!(
            has_mark(&s, title, "state-paused"),
            "{:?}",
            marks(&s, title)
        );
        assert!(!has_mark(&s, title, "state-crossfading"));
    }
}
