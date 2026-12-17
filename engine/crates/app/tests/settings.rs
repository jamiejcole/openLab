// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! Workspace Settings, Preferences, the little windows of the Tools menu and the Find bar: what
//! the operator does in each and then sees, over the real engine.

mod common;

use std::path::PathBuf;

use common::{Screen, cue_id, wav};
use eframe::egui::{Key, Modifiers, Role};
use egui_kittest::kittest::{NodeT as _, Queryable};
use openlab_app::strings::{self, settings as words};
use openlab_app::ui::actions::Action;
use openlab_core::protocol::WireCueState;
use openlab_core::{Command, CueKind, CueProperty, MediaRef, OscRights};

const NONE: Modifiers = Modifiers::NONE;
/// Ctrl, as the system reports it; Command where the tests run on a Mac.
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};

/// The workspace with Workspace Settings open on a page.
fn settings(page: &str) -> Screen {
    let mut s = Screen::workspace();
    s.key(CTRL, Key::Comma);
    if page != strings::PAGE_GENERAL {
        s.click(page);
    }
    s.settle();
    s
}

/// Types into a field, replacing what it holds, and ends typing with Enter.
fn typed(s: &mut Screen, field: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::TextInput, field).rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text(text);
    s.key(NONE, Key::Enter);
    s.settle();
}

/// Clicks the `n`th thing drawn with this name, in the order drawn.
fn click_nth(s: &mut Screen, name: &str, n: usize) {
    let at = s.h.query_all_by_label(name).nth(n).unwrap().rect().center();
    s.click_at(at, NONE);
    s.settle();
}

/// Clicks the entry of a list that can be chosen, not a button of the same name.
fn choose(s: &mut Screen, name: &str) {
    let at = (s.h.query_all_by_label(name))
        .find(|n| n.accesskit_node().toggled().is_some())
        .unwrap()
        .rect()
        .center();
    s.click_at(at, NONE);
    s.settle();
}

fn notices(s: &Screen) -> Vec<String> {
    let app = s.h.state();
    let doc = app.client.doc(s.window().key).unwrap();
    doc.notices.iter().cloned().collect()
}

#[test]
fn a_workspace_key_is_set_by_pressing_it_and_a_taken_key_is_refused() {
    let mut s = settings(words::PAGE_KEYS);
    s.add_waits(&[30.0]);
    // GO's row is the first.
    click_nth(&mut s, words::CAPTURE, 0);
    assert!(s.shows(words::PRESS_A_KEY));
    s.key(NONE, Key::F5);
    let go = |s: &Screen| s.store().workspace().settings.hotkeys.go.clone();
    assert_eq!(go(&s).unwrap().key, "f5");
    assert!(s.shows("F5"));
    assert!(!s.shows(words::PRESS_A_KEY));

    // The new key is GO.
    s.key(NONE, Key::F5);
    s.advance(0.1);
    assert_eq!(s.store().state(cue_id(1)).state, WireCueState::Running);
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);

    // Another action's key is refused and said; GO keeps its own.
    click_nth(&mut s, words::CAPTURE, 0);
    s.key(NONE, Key::L);
    assert_eq!(go(&s).unwrap().key, "f5");
    assert!(!notices(&s).is_empty());

    // Esc while waiting is panic, never a key.
    click_nth(&mut s, words::CAPTURE, 0);
    s.key(NONE, Key::Escape);
    assert!(!s.shows(words::PRESS_A_KEY));
    assert_eq!(go(&s).unwrap().key, "f5");

    // Clear takes it away; Undo puts it back.
    click_nth(&mut s, words::CLEAR, 0);
    assert!(go(&s).is_none());
    s.key(CTRL, Key::Z);
    assert_eq!(go(&s).unwrap().key, "f5");
}

#[test]
fn osc_access_takes_a_passcode_and_its_rights() {
    let mut s = settings(words::PAGE_OSC);
    let access = |s: &Screen| s.store().workspace().settings.osc_access.clone();
    let before = access(&s).passcodes.len();
    let at =
        s.h.get_by_role_and_label(Role::TextInput, words::NEW_PASSCODE)
            .rect();
    s.click_at(at.center(), NONE);
    s.type_text("24680");
    s.click(words::ADD_PASSCODE);
    s.settle();
    assert_eq!(access(&s).passcodes.len(), before + 1);
    assert!(s.shows("24680"));
    assert_eq!(access(&s).entry("24680").unwrap().rights, OscRights::ALL);

    // Without View there is neither Edit nor Control.
    let view = format!("{} 24680", words::RIGHT_VIEW);
    let at = s.h.get_by_role_and_label(Role::CheckBox, &view).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(access(&s).entry("24680").unwrap().rights, OscRights::NONE);

    // A port outside 1 to 65535 is said, and the old one stays.
    let port = s.store().workspace().settings.osc_port;
    typed(&mut s, words::OSC_PORT, "70000");
    assert_eq!(s.store().workspace().settings.osc_port, port);
    assert!(s.shows(&words::out_of_range(1.0, 65535.0)));
    typed(&mut s, words::OSC_PORT, "53123");
    assert_eq!(s.store().workspace().settings.osc_port, 53123);
}

#[test]
fn an_osc_address_is_typed_for_an_action_and_a_bad_one_is_refused() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    let go = |s: &Screen| {
        let controls = &s.store().workspace().settings.osc_controls;
        controls
            .get(openlab_core::OscControlAction::Go)
            .map(str::to_owned)
    };
    typed(&mut s, "GO", "/desk/go");
    assert_eq!(go(&s).as_deref(), Some("/desk/go"));
    typed(&mut s, "GO", "no slash");
    assert_eq!(go(&s).as_deref(), Some("/desk/go"));
    assert!(s.shows("starts with a slash"));
    click_nth(&mut s, words::CLEAR, 0);
    assert_eq!(go(&s), None);

    // A wait for an address would swallow the next OSC message: it ends with the page, and Esc.
    let waiting = |s: &Screen| s.store().document.osc_capture.is_some();
    click_nth(&mut s, words::CAPTURE, 0);
    s.until("the wait", |s| waiting(s));
    assert!(s.shows(words::WAITING_OSC));
    s.key(CTRL, Key::Comma);
    s.until("the wait ends", |s| !waiting(s));
    s.key(CTRL, Key::Comma);
    s.click(words::PAGE_OSC_CONTROLS);
    click_nth(&mut s, words::CAPTURE, 0);
    s.until("the wait", |s| waiting(s));
    s.key(NONE, Key::Escape);
    s.until("the wait ends", |s| !waiting(s));
    assert!(!s.shows(words::WAITING_OSC));
}

#[test]
fn a_network_destination_is_added_and_edited() {
    let mut s = settings(words::PAGE_NETWORK);
    let count = s.store().workspace().network_patches.len();
    s.click(words::NEW_DESTINATION);
    s.settle();
    let patches = |s: &Screen| s.store().workspace().network_patches.clone();
    assert_eq!(patches(&s).len(), count + 1);
    let row = count;
    typed(&mut s, &words::row_field(words::COL_HOST, row), "10.0.0.7");
    typed(&mut s, &words::row_field(words::COL_PORT, row), "9000");
    let patch = patches(&s)[row].clone();
    assert_eq!((patch.host.as_str(), patch.port), ("10.0.0.7", 9000));
    click_nth(&mut s, words::REMOVE, row);
    assert_eq!(patches(&s).len(), count);
}

#[test]
fn a_patch_is_added_put_on_a_device_and_routed_in_the_patch_editor() {
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    s.click(words::NEW_PATCH);
    s.settle();
    let patches = |s: &Screen| s.store().workspace().patches.clone();
    assert_eq!(patches(&s).len(), 2);
    let new = patches(&s)[1].id;

    // Editing opens the patch editor on it: a level typed into the matrix routes cue output 1 to
    // device output 2.
    click_nth(&mut s, words::EDIT, 1);
    assert!(s.shows(words::PATCH_EDITOR));
    let cell = words::crosspoint(0, 1);
    typed(&mut s, &cell, "-6");
    let patch = patches(&s)[1].clone();
    assert_eq!(patch.id, new);
    assert_eq!(patch.crosspoint(0, 1), Some(-6.0));
    typed(&mut s, &cell, "-");
    assert_eq!(
        patches(&s)[1].crosspoint(0, 1),
        Some(openlab_core::SILENCE_DB)
    );

    // A cue output's level outside the limits is said and not sent.
    typed(&mut s, &words::output_level(0), "40");
    assert_eq!(patches(&s)[1].outputs[0].level_db, 0.0);
    typed(&mut s, &words::output_level(0), "-3");
    assert_eq!(patches(&s)[1].outputs[0].level_db, -3.0);

    // Its cue outputs: four, the third named.
    s.click(words::TAB_CUE_OUTPUTS);
    typed(&mut s, words::OUTPUT_COUNT, "4");
    s.until("four outputs", |s| patches(s)[1].outputs.len() == 4);
    typed(&mut s, &words::output_name(2), "Sub");
    assert_eq!(patches(&s)[1].outputs[2].name, "Sub");
}

#[test]
fn the_patch_editor_meters_a_cue_output_only_while_sound_goes_through_it() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("tone.wav");
    wav(&file, 5.0);
    s.drop_files(&[file]);
    s.until("the length", |s| s.store().durations.len() == 1);
    s.key(CTRL, Key::Comma);
    s.click(words::PAGE_AUDIO);
    s.until("the mappings", |s| s.window().settings.mappings.is_some());
    click_nth(&mut s, words::EDIT, 0);
    let patch = s.store().workspace().patches[0].id;
    let peak = |s: &Screen| {
        let meters = &s.store().meters.outputs;
        meters
            .iter()
            .find(|m| m.patch == patch)
            .map(|m| m.cue_outputs.clone())
    };
    assert!(peak(&s).is_none_or(|p| p.iter().all(|v| *v == 0.0)));
    s.key(NONE, Key::Space);
    s.advance(0.5);
    s.until("a meter", |s| {
        peak(s).is_some_and(|p| p.iter().any(|v| *v > 0.0))
    });
    assert!(s.shows(words::PATCH_EDITOR));
}

#[test]
fn a_cue_template_gives_new_cues_its_values() {
    let mut s = settings(words::PAGE_TEMPLATES);
    choose(&mut s, strings::kind("wait"));
    s.click(words::CUSTOMISE);
    s.settle();
    assert!(
        s.store()
            .workspace()
            .settings
            .cue_templates
            .contains_key("wait")
    );
    typed(&mut s, words::T_DURATION, "7");
    typed(&mut s, words::T_PRE_WAIT, "1.5");
    let template = s.store().workspace().settings.cue_templates["wait"].clone();
    assert_eq!(template.pre_wait, 1.5);
    assert!(matches!(template.kind, CueKind::Wait { duration } if duration == 7.0));

    // A new Wait cue starts from it.
    s.key(CTRL, Key::Comma);
    s.menu(strings::MENU_CUES, strings::action(Action::Add("wait")));
    s.until("the cue", |s| {
        s.store().workspace().cue_lists[0].cues.len() == 1
    });
    let cue = s.store().workspace().cue_lists[0].cues[0].clone();
    assert_eq!(cue.pre_wait, 1.5);
    assert!(matches!(cue.kind, CueKind::Wait { duration } if duration == 7.0));

    // Back to openLab's own.
    s.key(CTRL, Key::Comma);
    s.click(words::TEMPLATE_RESET);
    s.settle();
    assert!(
        !s.store()
            .workspace()
            .settings
            .cue_templates
            .contains_key("wait")
    );
}

#[test]
fn a_stage_gets_a_region_on_an_output_in_the_stage_editor() {
    let mut s = settings(words::PAGE_VIDEO_OUTPUTS);
    let routes = s.store().workspace().routes.len();
    s.click(words::NEW_ROUTE);
    s.settle();
    assert_eq!(s.store().workspace().routes.len(), routes + 1);
    typed(&mut s, &words::row_field(words::COL_WIDTH, routes), "1280");
    assert_eq!(s.store().workspace().routes[routes].width, 1280);

    s.click(words::PAGE_VIDEO);
    s.settle();
    let stages = s.store().workspace().stages.len();
    s.click(words::NEW_STAGE);
    s.settle();
    assert_eq!(s.store().workspace().stages.len(), stages + 1);
    click_nth(&mut s, words::EDIT, stages);
    assert!(s.shows(words::STAGE_EDITOR));
    let stage = |s: &Screen| s.store().workspace().stages[stages].clone();
    let regions = stage(&s).regions.len();
    s.click(words::NEW_REGION);
    s.settle();
    assert_eq!(stage(&s).regions.len(), regions + 1);
    let route = s.store().workspace().routes[0].id;
    let new = |s: &Screen| stage(s).regions.last().unwrap().clone();
    assert_eq!(new(&s).route, Some(route));
    typed(&mut s, &words::region_field(words::COL_WIDTH), "960");
    assert_eq!(new(&s).width, 960);

    // Moving a corner warps the region; a value off the output is refused; Flatten undoes it.
    assert!(new(&s).warp.is_none());
    typed(&mut s, &words::node_axis(1, 0, 0), "90");
    let warp = new(&s).warp.clone().unwrap();
    assert_eq!(warp.points[3][0], 900_000);
    typed(&mut s, &words::node_axis(1, 0, 0), "150");
    assert_eq!(new(&s).warp.clone().unwrap().points[3][0], 900_000);
    s.click(words::WARP_RESET);
    s.settle();
    assert!(new(&s).warp.is_none());
}

#[test]
fn settings_go_to_a_file_and_come_back_from_it() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    typed(&mut s, "GO", "/desk/go");
    let file: PathBuf = s.dir.path().join("house.openlabsettings");
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |s| s.shows(words::EXPORTED));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("openlab_settings"));

    // Changed here, then brought back from the file in one step.
    typed(&mut s, "GO", "/other");
    s.picks.borrow_mut().push_back(file);
    s.click(words::IMPORT);
    s.until("the import sheet", |s| s.shows(words::IMPORT_TITLE));
    // Nothing is brought in until a group is ticked.
    s.click(words::IMPORT_GO);
    s.settle();
    assert!(s.shows(words::IMPORT_TITLE));
    s.click(words::group(
        openlab_app::ui::settings::transfer::Group::OscControls,
    ));
    s.click(words::IMPORT_GO);
    s.settle();
    let go = |s: &Screen| {
        let controls = &s.store().workspace().settings.osc_controls;
        controls
            .get(openlab_core::OscControlAction::Go)
            .map(str::to_owned)
    };
    assert_eq!(go(&s).as_deref(), Some("/desk/go"));
    s.key(CTRL, Key::Z);
    assert_eq!(go(&s).as_deref(), Some("/other"));

    // A damaged file is refused and nothing changes.
    let bad = s.dir.path().join("bad.openlabsettings");
    std::fs::write(&bad, b"{ not json").unwrap();
    s.picks.borrow_mut().push_back(bad);
    s.click(words::IMPORT);
    s.until("the refusal", |s| s.shows(words::FILE_DAMAGED));
    assert!(!s.shows(words::IMPORT_TITLE));
}

#[test]
fn preferences_show_what_the_engine_keeps_and_change_it() {
    let mut s = Screen::workspace();
    s.menu(strings::MENU_FILE, strings::action(Action::Preferences));
    s.until("the values", |s| {
        s.shows(words::AUTOSAVE_AFTER) && !s.shows(words::ASKING)
    });
    typed(&mut s, words::AUTOSAVE_AFTER, "45");
    s.until("the new value", |s| {
        s.window()
            .settings
            .machine
            .as_ref()
            .and_then(|m| m.values)
            .map(|v| v.0)
            == Some(45)
    });
    // Out of range: said, and not sent.
    typed(&mut s, words::AUTOSAVE_AFTER, "2");
    assert!(s.shows(&words::out_of_range(5.0, 600.0)));
    let kept = s
        .window()
        .settings
        .machine
        .as_ref()
        .and_then(|m| m.values)
        .map(|v| v.0);
    assert_eq!(kept, Some(45));
}

#[test]
fn missing_files_are_found_in_a_folder_and_relinked() {
    let mut s = Screen::workspace();
    let found = s.dir.path().join("found");
    std::fs::create_dir_all(&found).unwrap();
    wav(&found.join("gone.wav"), 2.0);
    let missing = s.dir.path().join("elsewhere").join("gone.wav");
    let here = s.dir.path().join("here.wav");
    wav(&here, 2.0);
    s.drop_files(&[here]);
    s.until("the cue", |s| s.store().durations.len() == 1);
    let key = s.window().key;
    let id = s.window().rows.all()[0].cue;
    let set = Command::SetCueProperty {
        id,
        property: CueProperty::Media {
            value: Some(MediaRef::new(missing.to_str().unwrap())),
        },
    };
    s.h.state_mut().client.edit(key, set, None);
    s.until("the missing file", |s| {
        s.store()
            .problems(id)
            .iter()
            .any(|p| matches!(p, openlab_core::protocol::WireProblem::MediaMissing { .. }))
    });
    s.menu(words::MENU_TOOLS, strings::action(Action::FindMissing));
    assert!(s.shows(&words::missing_count(1)));
    s.picks.borrow_mut().push_back(found.clone());
    s.click(words::SEARCH_FOLDER);
    s.until("the search", |s| {
        s.shows(words::RELINK) && !s.shows(words::SEARCHING)
    });
    s.click(words::RELINK);
    s.settle();
    let media = s
        .store()
        .cue(id)
        .unwrap()
        .kind
        .media()
        .unwrap()
        .as_str()
        .to_owned();
    assert!(media.ends_with("found/gone.wav"), "{media}");
    s.until("the file found", |s| s.store().problems(id).is_empty());
}

#[test]
fn the_pre_show_check_lists_what_is_wrong() {
    let mut s = Screen::workspace();
    s.menu(words::MENU_TOOLS, strings::action(Action::PreshowCheck));
    s.until("the report", |s| {
        s.window().settings.preshow.clone().flatten().is_some()
    });
    let report = s.window().settings.preshow.clone().flatten().unwrap();
    if report.ok {
        assert!(s.shows(words::PRESHOW_OK));
    } else {
        assert!(s.shows(&words::preshow_total(report.summary.total)));
    }
}

#[test]
fn output_overrides_stop_network_cues_sending_until_switched_back() {
    let mut s = Screen::workspace();
    s.menu(words::MENU_TOOLS, strings::action(Action::Overrides));
    let at = s.h.get_by_label(words::OVERRIDE_NETWORK).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    let disabled = |s: &Screen| {
        s.store()
            .status
            .as_ref()
            .map(|st| st.network_output_disabled)
    };
    s.until("the status", |s| {
        s.advance(0.3);
        disabled(s) == Some(true)
    });
    let at = s.h.get_by_label(words::OVERRIDE_NETWORK).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    s.until("the status", |s| {
        s.advance(0.3);
        disabled(s) == Some(false)
    });
}

#[test]
fn a_qlab_workspace_opens_as_a_new_workspace_after_its_choices() {
    let mut s = Screen::new();
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_TITLE));
    s.click(words::QLAB_OPEN);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    assert!(s.store().document.path.is_none());
}

#[test]
fn copy_media_says_why_a_never_saved_workspace_cannot() {
    let mut s = Screen::workspace();
    s.menu(words::MENU_TOOLS, strings::action(Action::CopyMedia));
    s.until("the refusal", |s| s.window().settings.problem.is_some());
    assert!(s.shows(words::COPY_TITLE));
}

#[test]
fn find_steps_through_the_cues_that_hold_the_text_and_selects_them_all() {
    let mut s = Screen::workspace();
    let files: Vec<PathBuf> = ["rain", "thunder", "more rain"]
        .iter()
        .map(|n| s.dir.path().join(format!("{n}.wav")))
        .collect();
    for file in &files {
        wav(file, 3.0);
    }
    s.drop_files(&files);
    s.until("the cues", |s| s.store().durations.len() == 3);
    let ids: Vec<_> = s.window().rows.all().iter().map(|r| r.cue).collect();
    s.click_at(s.row("2 \u{b7} thunder.wav").center(), NONE);
    s.settle();

    s.key(CTRL, Key::F);
    assert!(s.shows(strings::FIND_LABEL));
    s.type_text("RAIN");
    s.settle();
    assert!(s.shows(&strings::find_found(2)));
    assert_eq!(s.window().find.matches, [ids[0], ids[2]]);
    // Next starts after the selected cue; Return steps on, wrapping round.
    s.key(NONE, Key::Enter);
    assert_eq!(s.selected(), ["3 \u{b7} more rain.wav"]);
    assert!(s.shows(&strings::find_of(2, 2)));
    s.key(NONE, Key::Enter);
    assert_eq!(s.selected(), ["1 \u{b7} rain.wav"]);
    s.key(CTRL | Modifiers::SHIFT, Key::G);
    assert_eq!(s.selected(), ["3 \u{b7} more rain.wav"]);
    s.click(strings::FIND_SELECT_FOUND);
    s.settle();
    assert_eq!(s.selected().len(), 2);
    // Typing in the bar is text, not GO.
    assert_eq!(s.store().state(ids[0]).state, WireCueState::Idle);

    // Esc panics and closes the bar; Show Mode keeps it shut.
    let at =
        s.h.get_by_role_and_label(Role::TextInput, strings::FIND_LABEL)
            .rect();
    s.click_at(at.center(), NONE);
    s.key(NONE, Key::Escape);
    assert!(!s.shows(strings::FIND_LABEL));
    assert!(!s.window().find.open);
    s.click(strings::action(Action::ShowMode));
    s.settle();
    s.key(CTRL, Key::F);
    assert!(!s.shows(strings::FIND_LABEL));
}

// MIDI: the Windows half of each flow of the MIDI issue, on the real engine's virtual devices.

const KEYS: &str = "Keys";

/// Chooses an item of a pop-up by its name.
fn pick(s: &mut Screen, popup: &str, item: &str) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, popup).rect().center();
    s.click_at(at, NONE);
    let at = s.h.get_by_role_and_label(Role::Button, item).rect().center();
    s.click_at(at, NONE);
    s.settle();
}

fn popup_text(s: &Screen, popup: &str) -> String {
    let node = s.h.get_by_role_and_label(Role::ComboBox, popup);
    node.accesskit_node().value().unwrap_or_default()
}

fn midi_patches(s: &Screen) -> Vec<(String, Option<String>)> {
    let patches = &s.store().workspace().midi_patches;
    patches
        .iter()
        .map(|p| (p.name.clone(), p.device.clone()))
        .collect()
}

fn state_of(s: &Screen, n: u128) -> WireCueState {
    s.store().state(cue_id(n)).state
}

fn until_state(s: &mut Screen, n: u128, want: WireCueState) {
    s.until("the cue reaches its state", |s| {
        s.advance(0.05);
        state_of(s, n) == want
    });
}

fn midi_controls(s: &Screen) -> openlab_core::MidiControls {
    s.store().workspace().settings.midi_controls.clone()
}

#[test]
fn midi_devices_listed() {
    let mut s = settings_after_plug(&[("Desk Out", true)], words::PAGE_MIDI_OUTPUTS);
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    // A new patch takes the output present, named after it.
    assert_eq!(
        midi_patches(&s),
        [("Desk Out".to_owned(), Some("Desk Out".to_owned()))]
    );
    // Its pop-up lists the device and says so when there is none.
    let at = s.h.get_by_role_and_label(Role::ComboBox, "Output device 1").rect();
    s.click_at(at.center(), NONE);
    assert!(
        s.h.query_all_by_role_and_label(Role::Button, "Desk Out")
            .next()
            .is_some()
    );
    s.key(NONE, Key::Escape);
    pick(&mut s, "Output device 1", words::MIDI_NO_DEVICE);
    assert_eq!(midi_patches(&s)[0].1, None);
    assert_eq!(popup_text(&s, "Output device 1"), words::MIDI_NO_DEVICE);
    typed(&mut s, "Name 1", "Front of house");
    assert_eq!(midi_patches(&s)[0].0, "Front of house");
}

/// Plugs devices (name, output) into a new workspace and opens its settings on a page.
fn settings_after_plug(devices: &[(&str, bool)], page: &str) -> Screen {
    let mut s = Screen::workspace();
    for (name, output) in devices {
        s.plug(name, *output);
    }
    s.key(CTRL, Key::Comma);
    s.click(page);
    s.settle();
    s
}

#[test]
fn midi_new_workspace_gets_patches() {
    let mut s = Screen::new();
    s.plug("Out A", true);
    s.plug("Out B", true);
    s.click("New Workspace");
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    assert_eq!(
        midi_patches(&s),
        [
            ("Out A".to_owned(), Some("Out A".to_owned())),
            ("Out B".to_owned(), Some("Out B".to_owned()))
        ]
    );
    s.key(CTRL, Key::Comma);
    s.click(words::PAGE_MIDI_OUTPUTS);
    s.settle();
    assert_eq!(popup_text(&s, "Output device 2"), "Out B");
}

#[test]
fn midi_patch_edits() {
    let mut s = settings_after_plug(&[("Out A", true), ("Out B", true)], words::PAGE_MIDI_OUTPUTS);
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    // Each takes an output no patch has.
    let names = |s: &Screen| midi_patches(s).into_iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(names(&s), ["Out A", "Out B"]);
    click_nth(&mut s, words::MOVE_UP, 1);
    assert_eq!(names(&s), ["Out B", "Out A"]);
    // A patch a MIDI cue sends through stays, and the refusal names the cue.
    let first = s.store().workspace().midi_patches[0].id;
    let kind = CueKind::Midi {
        patch: Some(first),
        message: Box::default(),
    };
    add_cue(&mut s, kind);
    click_nth(&mut s, words::REMOVE, 0);
    assert_eq!(names(&s), ["Out B", "Out A"]);
    assert!(s.shows("cannot be removed"));
    click_nth(&mut s, words::REMOVE, 1);
    assert_eq!(names(&s), ["Out B"]);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(names(&s), ["Out B", "Out A"]);
}

/// Adds a cue of `kind` to the list.
fn add_cue(s: &mut Screen, kind: CueKind) {
    let key = s.window().key;
    let list = s.window().list;
    let index = s.store().workspace().cue_lists[0].cues.len();
    let n = (index + 1) as u128;
    let add = Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index,
        },
        cue: common::cue(n, kind),
        auto_number: true,
    };
    s.h.state_mut().client.edit(key, add, None);
    s.settle();
}
