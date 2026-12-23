// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Audit of the Windows app's inspector against the Mac app's: each test fails because of the
//! finding named over it.

mod common;

use common::Screen;
use eframe::egui::{self, Key, Modifiers, Rect, Role, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::{slices, strings};
use openlab_core::protocol::Request;
use openlab_core::{Cue, CueKind, CueProperty};

const PLAIN: Modifiers = Modifiers::NONE;
const CONTROL: Modifiers = Modifiers::COMMAND;

fn widget(s: &Screen, role: Role, name: &str) -> Rect {
    s.h.get_by_role_and_label(role, name).rect()
}

fn field(s: &Screen, name: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::TextInput, name);
    node.accesskit_node().value().unwrap_or_default()
}

fn press(s: &mut Screen, role: Role, name: &str) {
    let at = widget(s, role, name).center();
    s.click_at(at, PLAIN);
    s.settle();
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

/// Opens a field and types over what it holds; typing is not ended.
fn typing(s: &mut Screen, name: &str, text: &str) {
    let at = widget(s, Role::TextInput, name).center();
    s.click_at(at, PLAIN);
    s.key(CONTROL, Key::A);
    s.type_text(text);
}

fn with_cue(s: &mut Screen, add: &str, tab: &str) {
    press(s, Role::Button, add);
    press(s, Role::Tab, tab);
}

fn cue(s: &Screen) -> &Cue {
    let id = s.window().selection.one().expect("one cue is selected");
    s.store().cue(id).unwrap()
}

fn row(s: &Screen, at: usize) -> &Cue {
    s.store().cue(s.window().rows.all()[at].cue).unwrap()
}

fn select(s: &mut Screen, at: usize) {
    let title = s.row_names()[at].clone();
    let at = s.row(&title).center();
    s.click_at(at, PLAIN);
    s.settle();
}

fn audio(s: &mut Screen, names: &[String], seconds: f64) {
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
    if n < 5 {
        select(s, 0);
    }
}

fn timing(s: &Screen) -> slices::Seen {
    slices::seen(&cue(s).kind).expect("a cue with timing")
}

fn wave_columns(s: &Screen, wave: Rect) -> usize {
    fn walk(shape: &egui::Shape, wave: Rect) -> usize {
        match shape {
            egui::Shape::Vec(all) => all.iter().map(|s| walk(s, wave)).sum(),
            egui::Shape::LineSegment { points: [a, b], .. } => {
                let inside = wave.shrink(8.0).contains(*a) && wave.shrink(8.0).contains(*b);
                usize::from(a.x == b.x && inside)
            }
            _ => 0,
        }
    }
    let shapes = &s.h.output().shapes;
    shapes.iter().map(|c| walk(&c.shape, wave)).sum()
}

// Finding I1: Return in a MIDI cue's SysEx box makes a new line and keeps the typing (the Mac's
// ends it), so what was typed is not sent and the Space after it is no GO.
#[test]
fn i1_return_ends_the_typing_of_a_sysex_message_and_space_is_go() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "MIDI", "Settings");
    choose(&mut s, strings::MIDI_MESSAGE, "System exclusive (SysEx)");
    s.add_waits(&[30.0]);
    select(&mut s, 0);
    let first = s.standby();
    typing(&mut s, strings::MIDI_SYSEX, "43 10 3E 0D");
    s.key(PLAIN, Key::Enter);
    s.settle();
    s.key(PLAIN, Key::Space);
    s.settle();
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

// Finding I2: a Text cue's words reach the engine (and the stage) only when the typing ends; the
// Mac sends every keystroke.
#[test]
fn i2_a_text_cues_words_are_sent_as_they_are_typed() {
    let mut s = Screen::workspace();
    with_cue(&mut s, "Text", strings::TEXT_TAB);
    typing(&mut s, strings::TEXT_FIELD, "Act One");
    s.settle();
    assert_eq!(field(&s, strings::TEXT_FIELD), "Act One", "it is typed");
    let CueKind::Text { style, .. } = &cue(&s).kind else {
        panic!("a Text cue")
    };
    assert_eq!(style.text, "Act One", "what the engine has");
}

// Finding I3: a click on a built-in fade's line moves the playing cue there; the Mac's adds a
// point and never moves the cue.
#[test]
fn i3_a_click_on_a_built_in_fades_line_does_not_move_the_playing_cue() {
    let mut s = Screen::workspace();
    audio(&mut s, &["tone".to_owned()], 20.0);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::CheckBox, strings::BUILT_IN_FADES);
    let command = {
        let value = serde_json::json!({ "fade_in": { "duration": 4.0, "curve": "linear" } });
        let serde_json::Value::Object(value) = value else {
            panic!()
        };
        openlab_app::cues::set(cue(&s).id, CueProperty::KindFields { value })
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
    select(&mut s, 0);
    let wave = widget(&s, Role::Image, "Waveform");
    let (top, bottom) = (wave.top() + 21.0, wave.bottom() - 3.0);
    let on_line = pos2(
        wave.left() + 2.0 / 20.0 * wave.width(),
        (top + bottom) / 2.0,
    );
    s.click_at(on_line, PLAIN);
    s.settle();
    s.advance(0.5);
    let after = position(&s).expect("it still plays");
    assert!(after >= before, "moved from {before} to {after}");
}

/// Steps down `n` sounds with the key repeating while the engine is busy, Timing & Loops shown:
/// whether the last one's waveform comes.
fn last_waveform_comes(n: usize) -> bool {
    let mut s = Screen::workspace();
    let names: Vec<String> = (0..n).map(|n| format!("s{n:02}")).collect();
    audio(&mut s, &names, 20.0);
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
        if wave_columns(&s, wave) > 200 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

// Finding I4: stepping quickly down a list with Timing & Loops shown asks the engine to read every
// file passed; past its queue of 8 the last cue's read is refused and its timeline stays empty,
// with no word, until another cue is chosen. The Mac keeps one read out and asks again.
#[test]
fn i4_stepping_quickly_through_cues_still_draws_the_last_ones_waveform() {
    assert!(last_waveform_comes(6), "few enough for the engine's queue");
    assert!(last_waveform_comes(16), "more than the engine's queue");
}

// Finding I5: in Show Mode a popped-out inspector still has each cue GO comes to read whole for
// its waveform; the Mac reads none in Show Mode, so as not to decode files during a show.
#[test]
fn i5_show_mode_reads_no_waveform() {
    let mut s = Screen::workspace();
    audio(&mut s, &["a".to_owned(), "b".to_owned()], 4.0);
    press(&mut s, Role::Tab, "Timing & Loops");
    press(&mut s, Role::Button, strings::POP_OUT);
    let key = s.window().key;
    let client = &mut s.h.state_mut().client;
    client.tell(key, Request::SetShowMode { on: true });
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
    let columns = wave_columns(&s, wave);
    assert!(
        columns < 50,
        "{columns} columns of a file read in Show Mode"
    );
}

// Finding I6: a slice marker dragged past the next one goes back to where it was; the Mac's stops
// 50 ms short of it.
#[test]
fn i6_a_slice_marker_dragged_past_its_neighbour_stops_beside_it() {
    let mut s = Screen::workspace();
    audio(&mut s, &["tone".to_owned()], 10.0);
    press(&mut s, Role::Tab, "Timing & Loops");
    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 10.0 * wave.width();
    let y = wave.center().y;
    for t in [2.0, 5.0] {
        s.click_at(pos2(x(t), y), PLAIN);
        press(&mut s, Role::Button, "New Slice");
    }
    assert_eq!(timing(&s).slices.len(), 2);
    let second = timing(&s).slices[1].time;
    s.drag(pos2(x(2.0), y), pos2(x(6.0), y));
    s.settle();
    let first = timing(&s).slices[0].time;
    assert!((first - (second - 0.05)).abs() < 0.002, "{first}");
}

// Finding I7: a trim dragged past a slice marker goes back with a refusal; the Mac's stops 50 ms
// short of the marker.
#[test]
fn i7_a_start_trim_dragged_past_a_slice_stops_beside_it() {
    let mut s = Screen::workspace();
    audio(&mut s, &["tone".to_owned()], 10.0);
    press(&mut s, Role::Tab, "Timing & Loops");
    let wave = widget(&s, Role::Image, "Waveform");
    let x = |t: f32| wave.left() + t / 10.0 * wave.width();
    let y = wave.center().y;
    s.click_at(pos2(x(5.0), y), PLAIN);
    press(&mut s, Role::Button, "New Slice");
    let mark = timing(&s).slices[0].time;
    s.drag(pos2(x(0.0) + 1.0, y), pos2(x(6.0), y));
    s.settle();
    let start = timing(&s).start;
    let refused = s.shows(strings::TRIM_SLICES);
    assert!(
        (start - (mark - 0.05)).abs() < 0.002,
        "{start}, refused: {refused}"
    );
}

// Finding I8: a menu's item over a Fade's hand-drawn curve is pressed through to the graph, which
// adds a point to the fade.
#[test]
fn i8_an_item_of_a_menu_over_a_fades_curve_adds_no_point() {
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
    let at = pos2(graph.center().x, s.row(&title).center().y);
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

// Finding I9: notes being typed as the engine goes are lost (the footer says only that the engine
// is not reached); the Mac offers the text in a notice.
#[test]
fn i9_notes_typed_while_the_engine_is_gone_are_not_lost() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    select(&mut s, 0);
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file);
    s.key(CONTROL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    press(&mut s, Role::Tab, "Basics");
    typing(&mut s, strings::NOTES, "blackout late");
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    let key = s.window().key;
    s.until("the engine is gone", |s| !s.h.state().client.is_bound(key));
    assert_eq!(field(&s, strings::NOTES), "blackout late", "still typed");
    s.key(PLAIN, Key::Tab);
    s.until("a new engine with the show", |s| {
        let client = &s.h.state().client;
        client.is_connected() && client.is_bound(key)
    });
    s.settle();
    let kept = row(&s, 0).notes == "blackout late";
    let said = s.drawn_words().iter().any(|(w, ..)| w.contains("blackout"));
    let words: Vec<String> = s.drawn_words().into_iter().map(|w| w.0).collect();
    assert!(kept || said, "the typed notes are nowhere: {words:?}");
}

// Finding I11: the colour of one Text cue and then of another are one undo step, as both go under
// one name; the Mac's name holds the cue.
#[test]
fn i11_two_text_cues_colours_are_two_undo_steps() {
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
    let mut paint = |s: &mut Screen, at: usize| {
        select(s, at);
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

// Finding I10: "-inf" typed as the level other cues duck to, as the field itself shows silence, is
// refused; the Mac takes it.
#[test]
fn i10_minus_inf_is_a_duck_level() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0]);
    select(&mut s, 0);
    press(&mut s, Role::Tab, "Triggers");
    press(&mut s, Role::CheckBox, strings::DUCK_OTHERS);
    typing(&mut s, strings::DUCK_LEVEL, "-inf");
    s.key(PLAIN, Key::Enter);
    s.settle();
    assert_eq!(row(&s, 0).duck_others.db, openlab_core::SILENCE_DB);
}
