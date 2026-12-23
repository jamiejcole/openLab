// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! Audit of the settings, editors and tool windows against the Mac app: each test is one finding
//! and fails until it is fixed.

mod common;

use common::Screen;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Role};
use egui_kittest::kittest::{NodeT as _, Queryable};
use openlab_app::strings::{self, settings as words};
use openlab_app::ui::settings::Page;
use openlab_core::protocol::Request;

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};

/// The workspace with Workspace Settings open on a page.
fn settings(name: &str) -> Screen {
    let mut s = Screen::workspace();
    s.key(CTRL, Key::Comma);
    let page = Page::ALL.into_iter().find(|p| p.name() == name).unwrap();
    let click = |s: &mut Screen, role: Role, label: &str| {
        let at = (s.h.query_all_by_label(label))
            .find(|n| n.accesskit_node().role() == role)
            .unwrap()
            .rect()
            .center();
        s.click_at(at, NONE);
        s.settle();
    };
    click(&mut s, Role::ListItem, page.category().name());
    if page.category().pages().len() > 1 {
        click(&mut s, Role::Tab, page.name());
    }
    assert_eq!(s.window().settings_page, page);
    s
}

fn field(s: &Screen, name: &str) -> Pos2 {
    s.h.get_by_role_and_label(Role::TextInput, name)
        .rect()
        .center()
}

fn shown(s: &Screen, name: &str) -> String {
    (s.h.get_by_role_and_label(Role::TextInput, name)
        .accesskit_node())
    .value()
    .unwrap_or_default()
}

/// Clicks a field and types over what it holds, leaving the caret in it.
fn type_over(s: &mut Screen, name: &str, text: &str) {
    let at = field(s, name);
    s.click_at(at, NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text(text);
    assert_eq!(shown(s, name), text, "typed");
}

fn combo(s: &Screen, name: &str) -> String {
    (s.h.get_by_role_and_label(Role::ComboBox, name)
        .accesskit_node())
    .value()
    .unwrap_or_default()
}

/// Shows another page of the category from the bar over the page.
fn page(s: &mut Screen, name: &str) {
    let at = (s.h.query_all_by_label(name))
        .find(|n| n.accesskit_node().role() == Role::Tab)
        .unwrap()
        .rect()
        .center();
    s.click_at(at, NONE);
    s.settle();
}

/// Finding: a value typed in a settings field is lost when the next field is clicked.
#[test]
fn a_typed_setting_is_kept_when_the_next_field_is_clicked() {
    let mut s = settings(strings::PAGE_GENERAL);
    type_over(&mut s, words::GO_INTERVAL, "1.5");
    let at = field(&s, words::PANIC_TIME);
    s.click_at(at, NONE);
    s.settle();
    let now = s.store().workspace().settings.min_go_interval;
    assert_eq!(
        now, 1.5,
        "the field above, left by a click on the one below"
    );
}

/// Finding: the same, for the field above the one typed in.
#[test]
fn a_typed_setting_is_kept_when_the_field_above_is_clicked() {
    let mut s = settings(strings::PAGE_GENERAL);
    type_over(&mut s, words::PANIC_TIME, "4");
    let at = field(&s, words::GO_INTERVAL);
    s.click_at(at, NONE);
    s.settle();
    let now = s.store().workspace().settings.panic_duration;
    assert_eq!(
        now, 4.0,
        "the field below, left by a click on the one above"
    );
}

/// Finding: with a region's shape kept, Tab out of the height after typing the width sends the
/// height the region had before, and puts the width back.
#[test]
fn tab_through_a_regions_size_keeps_the_width_typed_with_the_shape_kept() {
    let mut s = settings(words::PAGE_VIDEO);
    let stage = s.store().workspace().stages[0].name.clone();
    s.click(&words::edit_named(&stage));
    s.settle();
    s.click(words::ASPECT_LOCK);
    s.settle();
    let size = |s: &Screen| {
        let r = &s.store().workspace().stages[0].regions[0];
        (r.width, r.height)
    };
    assert_eq!(size(&s), (1920, 1080));
    type_over(&mut s, words::REGION_WIDTH, "960");
    s.key(NONE, Key::Tab);
    s.settle();
    assert_eq!(size(&s), (960, 540), "the width typed, the height with it");
    s.key(NONE, Key::Tab);
    s.settle();
    assert_eq!(size(&s), (960, 540), "nothing was typed in the height");
}

/// Finding: a fader of the patch editor is heard only once it is let go.
#[test]
fn a_patch_fader_is_heard_while_it_is_dragged() {
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    let name = s.store().workspace().patches[0].name.clone();
    s.click(&words::patch_edit_for(&name));
    s.settle();
    s.click(words::TAB_ROUTING);
    s.settle();
    let fader = format!("{} fader", words::MAIN_LEVEL);
    let rect = s.h.get_by_role_and_label(Role::Slider, &fader).rect();
    let level = |s: &Screen| s.store().workspace().patches[0].master_db;
    let before = level(&s);
    let from = rect.center();
    s.h.event(Event::PointerMoved(from));
    s.frame();
    s.h.event(Event::PointerButton {
        pos: from,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: NONE,
    });
    s.frame();
    for y in [10.0, 20.0, 30.0] {
        s.h.event(Event::PointerMoved(Pos2::new(from.x, from.y + y)));
        s.frame();
    }
    s.settle();
    let during = level(&s);
    let end = Pos2::new(from.x, from.y + 30.0);
    s.h.event(Event::PointerButton {
        pos: end,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: NONE,
    });
    s.frame();
    s.settle();
    assert_ne!(level(&s), before, "the drag moved the fader");
    assert_ne!(during, before, "the level while the fader is held");
}

/// Finding: the Audio Outputs page left open says nothing of an output lost under it.
#[test]
fn the_audio_page_tells_an_output_unplugged_while_it_is_open() {
    let mut s = settings(words::PAGE_AUDIO);
    let playable = |s: &Screen| {
        let m = s.window().settings.mappings.clone();
        m.map(|m| format!("{:?}", m[0].resolution))
    };
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && playable(s).is_some()
    });
    let before = playable(&s).unwrap();
    s.request(Request::LoseDevice { device: None }).unwrap();
    s.advance(3.0);
    s.settle();
    let open = playable(&s).unwrap();
    // The page left and shown again reads them anew.
    page(&mut s, words::PAGE_AUDIO_INPUTS);
    page(&mut s, words::PAGE_AUDIO);
    s.settle();
    let again = playable(&s).unwrap();
    assert_ne!(again, before, "the loss is known to the engine");
    assert_eq!(open, again, "the page as it stood open");
}

/// Finding: a patch brought back by undo reads as on no device on the open Audio Outputs page.
#[test]
fn a_patch_brought_back_by_undo_shows_its_device() {
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    s.click(words::NEW_PATCH);
    s.settle();
    let row = words::row_field(words::COL_DEVICE, 1);
    let first = words::row_field(words::COL_DEVICE, 0);
    // Put it on the system's output.
    let at = s.h.get_by_role_and_label(Role::ComboBox, &row).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    let pick = (s.h.query_all_by_label(words::SYSTEM_OUTPUT))
        .filter(|n| n.accesskit_node().role() != Role::ComboBox)
        .last()
        .unwrap()
        .rect()
        .center();
    s.click_at(pick, NONE);
    s.settle();
    assert_eq!(
        combo(&s, &row),
        words::SYSTEM_OUTPUT,
        "{}",
        combo(&s, &first)
    );
    let at = s.h.query_all_by_label(words::REMOVE).nth(1).unwrap().rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(s.store().workspace().patches.len(), 1);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(s.store().workspace().patches.len(), 2, "undone");
    let open = combo(&s, &row);
    // The page left and shown again reads them anew.
    page(&mut s, words::PAGE_AUDIO_INPUTS);
    page(&mut s, words::PAGE_AUDIO);
    assert_eq!(
        combo(&s, &row),
        words::SYSTEM_OUTPUT,
        "the engine has it so"
    );
    assert_eq!(open, words::SYSTEM_OUTPUT, "the page as it stood open");
}

/// Finding: the same loss in the stage editor, for a field drawn before the one typed in.
#[test]
fn a_region_height_typed_is_kept_when_the_width_is_clicked() {
    let mut s = settings(words::PAGE_VIDEO);
    let stage = s.store().workspace().stages[0].name.clone();
    s.click(&words::edit_named(&stage));
    s.settle();
    type_over(&mut s, words::REGION_HEIGHT, "540");
    let at = field(&s, words::REGION_WIDTH);
    s.click_at(at, NONE);
    s.settle();
    assert_eq!(s.store().workspace().stages[0].regions[0].height, 540);
}

/// Finding: Preferences left open does not list an output plugged in under it.
#[test]
fn preferences_lists_an_output_plugged_in_while_it_is_open() {
    const SECOND: &str = "openLab Virtual Output 2";
    let mut s = Screen::workspace();
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    let tab = |s: &mut Screen| {
        let at = (s.h.query_all_by_label(words::PREFS_AUDIO))
            .find(|n| n.accesskit_node().role() == Role::Tab)
            .unwrap()
            .rect()
            .center();
        s.click_at(at, NONE);
        s.settle();
    };
    tab(&mut s);
    s.until("the devices", |s| s.shows(words::BUFFER_NOTE));
    assert!(!s.shows(SECOND), "not plugged in yet");
    let device = Some("openlab:virtual-2".to_owned());
    s.request(Request::RestoreDevice { device }).unwrap();
    s.advance(5.0);
    s.settle();
    let open = s.shows(SECOND);
    let answer = s.request(Request::ListDevices).unwrap();
    assert!(
        format!("{answer:?}").contains(SECOND),
        "the engine lists it"
    );
    assert!(open, "the open window lists it");
}

/// Finding: a network destination's port typed and left by a click on its address is lost, so its
/// cues go to the old port.
#[test]
fn a_destinations_port_typed_is_kept_when_its_address_is_clicked() {
    let mut s = settings(words::PAGE_NETWORK);
    s.click(words::NEW_DESTINATION);
    s.settle();
    let at = s.store().workspace().network_patches.len() - 1;
    let port = words::row_field(words::COL_PORT, at);
    type_over(&mut s, &port, "8000");
    let host = field(&s, &words::row_field(words::COL_HOST, at));
    s.click_at(host, NONE);
    s.settle();
    assert_eq!(s.store().workspace().network_patches[at].port, 8000);
}

/// Finding: a level typed in the patch editor's routing is lost when the next box is clicked.
#[test]
fn a_patch_level_typed_is_kept_when_the_next_box_is_clicked() {
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    let name = s.store().workspace().patches[0].name.clone();
    s.click(&words::patch_edit_for(&name));
    s.settle();
    s.click(words::TAB_ROUTING);
    s.settle();
    type_over(&mut s, &words::output_level(0), "-12");
    let next = field(&s, &words::output_level(1));
    s.click_at(next, NONE);
    s.settle();
    assert_eq!(s.store().workspace().patches[0].outputs[0].level_db, -12.0);
}
