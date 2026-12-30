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
use eframe::egui::{self, Key, Modifiers, Role};
use egui_kittest::kittest::{NodeT as _, Queryable};
use openlab_app::client::DocKey;
use openlab_app::strings::{self, settings as words};
use openlab_app::ui::actions::Action;
use openlab_app::ui::settings::Page;
use openlab_app::ui::settings::transfer::Group;
use openlab_app::ui::tool_window::{Tool, Which};
use openlab_core::protocol::{
    PatchMappingEntry, Request, ResultData, TransportAction, WireCueState, WireResolution,
};
use openlab_core::{
    Command, CueKind, CueProperty, MediaRef, NetworkPatchProperty, OscControlAction, OscRights,
    Position, WorkspaceSetting,
};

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
    go_to(&mut s, page);
    s
}

/// Shows a settings page as the operator does: its category in the list down the left, then,
/// where the category has several pages, the page in the bar over them.
fn go_to(s: &mut Screen, name: &str) {
    let page = Page::ALL
        .into_iter()
        .find(|p| p.name() == name)
        .unwrap_or_else(|| panic!("no settings page {name}"));
    let category = page.category();
    let click = |s: &mut Screen, role: Role, label: &str| {
        let at =
            s.h.query_all_by_label(label)
                .find(|n| n.accesskit_node().role() == role)
                .unwrap_or_else(|| panic!("no {role:?} {label}"))
                .rect()
                .center();
        s.click_at(at, NONE);
        s.settle();
    };
    click(s, Role::ListItem, category.name());
    if category.pages().len() > 1 {
        click(s, Role::Tab, page.name());
    }
    assert_eq!(s.window().settings_page, page);
}

/// The General category's three pages, as the bar over them shows them: each setting is on one
/// of them, a tick there is the show's, and the window comes back on the page it was left on.
#[test]
fn the_general_category_is_three_pages_and_each_setting_is_on_its_own() {
    let mut s = settings(strings::PAGE_GENERAL);
    narrowed(&mut s);
    let own = [
        (strings::PAGE_GENERAL, words::LOCK_PLAYHEAD),
        (words::PAGE_FILES, words::COPY_MEDIA_ON_ADD),
        (words::PAGE_DISPLAY, words::NEWEST_ON_TOP),
    ];
    for (page, box_) in own {
        go_to(&mut s, page);
        for (other, elsewhere) in own {
            assert_eq!(s.shows(elsewhere), other == page, "{elsewhere} on {page}");
        }
        let frame = s.h.get_by_label(box_).rect();
        let bar = s.h.get_by_role_and_label(Role::Tab, page).rect();
        assert!(frame.top() > bar.bottom() && frame.width() > 0.0, "{box_}");
    }
    go_to(&mut s, words::PAGE_FILES);
    let reveal = s.h.get_by_label(words::REVEAL_BACKUPS).rect();
    let done = s.h.get_by_label(words::DONE).rect();
    assert!(reveal.bottom() <= done.top(), "{reveal:?} {done:?}");
    assert!(reveal.top() > s.h.get_by_label(words::ROTATE_BACKUPS).rect().bottom());
    go_to(&mut s, words::PAGE_DISPLAY);
    s.click(words::NEWEST_ON_TOP);
    s.until("the tick", |s| {
        s.store().workspace().settings.active_cues_newest_top
    });
    s.click(words::DONE);
    s.settle();
    s.key(CTRL, Key::Comma);
    s.settle();
    assert_eq!(s.window().settings_page, Page::Display);
    go_to(&mut s, words::PAGE_FILES);
    // On in a new show.
    assert!(s.store().workspace().settings.copy_media_on_add);
    s.click(words::COPY_MEDIA_ON_ADD);
    s.until("the other tick to go", |s| {
        !s.store().workspace().settings.copy_media_on_add
    });
}

/// The Files page's backups row: nothing to show before the show is saved; once it is, the
/// size of its backups folder beside the button that shows the folder, as the macOS app's.
#[test]
fn the_files_page_shows_the_backups_folders_size_once_the_show_is_saved() {
    let mut s = settings(words::PAGE_FILES);
    let reveal = |s: &Screen| {
        s.h.get_by_label(words::REVEAL_BACKUPS)
            .accesskit_node()
            .is_disabled()
    };
    assert!(reveal(&s), "nothing to show before the first save");
    assert!(!s.shows(&words::backups_size(0)));

    let folder = s.dir.path().join("show");
    std::fs::create_dir(&folder).unwrap();
    s.picks
        .borrow_mut()
        .push_back(folder.join("Hamlet.openlab"));
    s.key(CTRL | Modifiers::SHIFT, Key::S);
    s.until("the save", |s| s.store().document.path.is_some());
    let backups = folder.join("Hamlet backups");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::write(backups.join("by hand.openlab"), vec![0u8; 2_500]).unwrap();
    let size = || {
        std::fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum::<u64>()
    };

    // The page is read again when it is shown again.
    go_to(&mut s, words::PAGE_AUDIO);
    go_to(&mut s, words::PAGE_FILES);
    s.until("the size", |s| s.shows(&words::backups_size(size())));
    assert!(size() >= 2_500);
    assert!(!reveal(&s));
}

/// The settings window closed and opened again comes back on the page it was left on, as the
/// macOS app's, which is hidden and shown again rather than made anew.
#[test]
fn the_settings_window_closed_and_opened_again_is_on_the_page_it_was_left_on() {
    let mut s = settings(words::PAGE_AUDIO);
    assert!(s.shows(words::NEW_PATCH));
    s.click(words::DONE);
    s.settle();
    assert!(!s.window().settings_open);
    assert!(!s.shows(words::NEW_PATCH));
    s.key(CTRL, Key::Comma);
    s.settle();
    assert!(s.shows(words::NEW_PATCH), "back on the Audio Outputs page");
}

/// The settings window closed leaves the patch and stage editors it opened open, as the macOS
/// app's does, and the patch editor then says a refusal itself.
#[test]
fn closing_the_settings_window_leaves_its_editors_open() {
    let close = |s: &mut Screen| {
        // Brought to the front, off the editor over its close button.
        s.key(CTRL, Key::Comma);
        close_front(s, Which::of(Tool::Settings));
        s.settle();
        assert!(!s.window().settings_open);
    };
    let mut s = stage_editor();
    let stage = s.store().workspace().stages[0].name.clone();
    close(&mut s);
    assert!(s.shows(&words::stage_editor_title(&stage)));

    let mut s = settings(words::PAGE_AUDIO);
    let patch = s.store().workspace().patches[0].name.clone();
    s.click(&words::patch_edit_for(&patch));
    s.settle();
    close(&mut s);
    assert!(s.shows(&words::patch_editor_title(&patch)));
    typed(&mut s, words::OUTPUT_COUNT, "0");
    let most = f64::from(openlab_core::MAX_CUE_OUTPUTS);
    assert!(s.shows(&words::out_of_range(1.0, most)));
}

/// Ctrl+, shows Workspace Settings and never hides it: pressed with the window open, it stays
/// open and comes in front of the workspace's other windows.
#[test]
fn ctrl_comma_twice_leaves_settings_open_and_in_front() {
    let mut s = Screen::workspace();
    s.key(CTRL, Key::Comma);
    s.settle();
    assert!(s.window().settings_open);
    // Another window comes over it.
    s.menu(strings::menu::VIEW, strings::action(Action::Warnings));
    let settings_layer = egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::unique(("tool window", s.window().key.0, Which::of(Tool::Settings))),
    );
    let top = |s: &Screen| {
        s.h.ctx
            .memory(|m| m.areas().top_layer_id(egui::Order::Middle))
    };
    assert_ne!(top(&s), Some(settings_layer));
    s.key(CTRL, Key::Comma);
    s.settle();
    assert!(s.window().settings_open);
    assert_eq!(top(&s), Some(settings_layer));
    s.key(CTRL, Key::Comma);
    s.settle();
    assert!(s.window().settings_open, "a second press leaves it open");
    assert_eq!(top(&s), Some(settings_layer));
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

/// Types a level into a crosspoint's box: a double-click on the box opens its field with the
/// level selected, so typing replaces it.
fn on_board(s: &mut Screen, field: &str, text: &str) {
    let at =
        s.h.get_by_role_and_label(Role::SpinButton, field)
            .rect()
            .center();
    s.double_click_at(at);
    s.settle();
    s.h.get_by_role_and_label(Role::TextInput, field);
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
    // The reason is under GO's name, and goes when its next wait ends with no key.
    let taken = words::key_of_action("load_selected");
    let name = s.h.get_by_role_and_label(Role::Label, "GO").rect();
    assert!(s.at(&taken).top() >= name.bottom() - 1.0);
    assert!((s.at(&taken).left() - name.left()).abs() < 1.0);

    // Esc while waiting is panic, never a key.
    click_nth(&mut s, words::CAPTURE, 0);
    s.key(NONE, Key::Escape);
    assert!(!s.shows(words::PRESS_A_KEY));
    assert!(!s.shows(&taken));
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
    // Where a console is to be pointed.
    let adapters = openlab_adapters::adapters().unwrap();
    let own = words::addresses(&openlab_app::addresses::ipv4(&adapters));
    s.until("this computer's addresses", |s| s.shows(&own));
    let access = |s: &Screen| s.store().workspace().settings.osc_access.clone();
    let before = access(&s).passcodes.len();
    // As the Mac's, the page's only ticks are OSC control and the passcodes' rights: what the
    // log records is chosen on the Logs page.
    let rights = [words::RIGHT_VIEW, words::RIGHT_EDIT, words::RIGHT_CONTROL];
    for tick in s.h.query_all_by_role(Role::CheckBox) {
        let label = tick.accesskit_node().label().unwrap_or_default();
        assert!(
            label == words::OSC_ENABLED || rights.iter().any(|r| label.starts_with(r)),
            "{label}"
        );
    }
    // New Passcode adds four digits no row has, with every right.
    s.click(words::NEW_PASSCODE);
    s.settle();
    assert_eq!(access(&s).passcodes.len(), before + 1);
    let added = access(&s).passcodes[before].clone();
    assert!(added.passcode.len() == 4 && added.passcode.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(added.rights, OscRights::ALL);

    // Its code typed over keeps its place and rights; anything but four digits is said and
    // changes nothing.
    let field = words::row_field(words::PASSCODE, before);
    typed(&mut s, &field, "24680");
    assert!(s.shows(words::PASSCODE_INVALID));
    assert_eq!(access(&s).passcodes[before].passcode, added.passcode);
    typed(&mut s, &field, "2468");
    assert_eq!(access(&s).passcodes[before].passcode, "2468");
    assert_eq!(access(&s).entry("2468").unwrap().rights, OscRights::ALL);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(access(&s).passcodes[before].passcode, added.passcode);
    s.key(CTRL | Modifiers::SHIFT, Key::Z);
    s.settle();
    assert_eq!(access(&s).passcodes[before].passcode, "2468");

    // Without View there is neither Edit nor Control.
    let view = format!("{} 2468", words::RIGHT_VIEW);
    let at = s.h.get_by_role_and_label(Role::CheckBox, &view).rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(access(&s).entry("2468").unwrap().rights, OscRights::NONE);

    // Delete takes the row out.
    s.click(&words::delete_passcode("2468"));
    s.settle();
    assert!(access(&s).entry("2468").is_none());

    // A full table shows the row just added, under those in view before.
    while access(&s).passcodes.len() < 16 {
        s.click(words::NEW_PASSCODE);
        s.settle();
    }
    s.frame();
    let last = s.at(&words::row_field(words::PASSCODE, 15));
    assert!(last.bottom() < s.at(words::DONE).top(), "{last:?}");
    s.click(&words::delete_passcode(
        &access(&s).passcodes[15].passcode.clone(),
    ));
    s.settle();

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
    let why = openlab_core::OscAddressProblem::NoLeadingSlash;
    assert!(s.shows(&words::osc_address("no slash", why)));
    // An emptied field clears the address.
    let at = s.h.get_by_role_and_label(Role::TextInput, "GO").rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.key(NONE, Key::Backspace);
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(go(&s), None);

    // A wait for an address would swallow the next OSC message: it ends with the window, and Esc.
    let waiting = |s: &Screen| s.store().document.osc_capture.is_some();
    click_nth(&mut s, words::CAPTURE, 0);
    s.until("the wait", |s| waiting(s));
    assert!(s.shows(words::WAITING));
    s.click(words::DONE);
    s.until("the wait ends", |s| !waiting(s));
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_OSC_CONTROLS);
    click_nth(&mut s, words::CAPTURE, 0);
    s.until("the wait", |s| waiting(s));
    s.key(NONE, Key::Escape);
    s.until("the wait ends", |s| !waiting(s));
    assert!(!s.shows(words::WAITING));
}

/// The button beside the line about OSC Access shows that page.
#[test]
fn the_osc_controls_page_goes_to_osc_access() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    assert!(s.shows(&words::osc_access_line()));
    s.click(words::TO_OSC_ACCESS);
    s.settle();
    assert_eq!(s.window().settings_page, Page::Osc);
    assert!(s.shows(words::OSC_ENABLED));
}

/// A page's list with nothing in it says so and how to add one, whole and inside the list.
#[test]
fn a_list_with_no_patches_says_so_inside_it() {
    use openlab_app::ui::tool_window::{Tool, Which};
    let mut s = settings(words::PAGE_NETWORK);
    // The window at its narrowest.
    let id = eframe::egui::Id::unique(("tool window", s.window().key.0, Which::of(Tool::Settings)));
    let frame = s.h.ctx.memory(|m| m.area_rect(id)).unwrap();
    let corner = frame.max - egui::vec2(2.0, 2.0);
    s.drag(corner, corner - egui::vec2(200.0, 0.0));
    let said = |s: &Screen, text: &str, button: &str| {
        let drawn = s.drawn().into_iter().find(|(t, _)| t == text);
        let rect = drawn.unwrap_or_else(|| panic!("not said: {text}")).1;
        let (left, right) = (s.at(button).left(), s.at(words::DONE).right());
        assert!(
            left < rect.left() && rect.right() < right,
            "{rect:?} in {left} to {right}"
        );
    };
    for patch in s.store().workspace().network_patches.clone() {
        s.edit(Command::RemoveNetworkPatch {
            id: patch.id,
            even_if_used: false,
        });
    }
    s.settle();
    said(&s, words::NETWORK_EMPTY, words::NEW_DESTINATION);
    go_to(&mut s, words::PAGE_AUDIO);
    for patch in s.store().workspace().patches.clone() {
        s.edit(Command::RemovePatch {
            id: patch.id,
            even_if_used: false,
        });
    }
    s.settle();
    said(&s, words::AUDIO_EMPTY, words::NEW_PATCH);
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
    // Its interface is a pop-up showing the system's choice, which it offers.
    let interface = words::row_field(words::COL_INTERFACE, row);
    let popup = s.h.get_by_role_and_label(Role::ComboBox, &interface);
    let shown = popup.accesskit_node().value().map(|v| v.to_string());
    assert_eq!(shown.as_deref(), Some(words::INTERFACE_AUTOMATIC));
    let at = popup.rect().center();
    s.click_at(at, NONE);
    s.click(words::INTERFACE_AUTOMATIC);
    s.settle();
    assert_eq!(patches(&s)[row].interface, None);
    // A second destination's grip dragged above the first row puts it first.
    s.click(words::NEW_DESTINATION);
    s.settle();
    let second = patches(&s)[row + 1].id;
    let grips: Vec<_> = (s.h.query_all_by_label(words::GRIP))
        .map(|n| n.rect().center())
        .collect();
    s.drag(grips[row + 1], grips[0] - egui::vec2(0.0, 8.0));
    assert_eq!(patches(&s)[0].id, second);
    let row = patches(&s).iter().position(|p| p.id == patch.id).unwrap();
    click_nth(&mut s, words::REMOVE, row);
    assert_eq!(patches(&s).len(), count + 1);
}

/// A show from a Mac names an interface this computer lacks: its pop-up says so, and offers
/// the system's choice.
#[test]
fn an_interface_this_computer_lacks_is_said_on_the_destination() {
    let mut s = settings(words::PAGE_NETWORK);
    s.click(words::NEW_DESTINATION);
    s.settle();
    let row = s.store().workspace().network_patches.len() - 1;
    let id = s.store().workspace().network_patches[row].id;
    s.edit(Command::SetNetworkPatchProperty {
        id,
        property: NetworkPatchProperty::Interface {
            value: Some("en7".to_owned()),
        },
    });
    let interface = words::row_field(words::COL_INTERFACE, row);
    let missing = words::interface_missing("en7");
    s.until("the interface said to be missing", |s| {
        popup_text(s, &interface) == missing
    });
    pick(&mut s, &interface, words::INTERFACE_AUTOMATIC);
    assert_eq!(s.store().workspace().network_patches[row].interface, None);
}

/// The pop-up lists this computer's adapters by the names Windows shows, and one chosen is
/// the destination's.
#[cfg(windows)]
#[test]
fn an_adapter_of_this_computer_is_chosen_for_a_destination() {
    let adapters = openlab_adapters::adapters().unwrap();
    let (name, address) = openlab_adapters::listed(&adapters)[0];
    let item = words::interface_item(name, address);
    let mut s = settings(words::PAGE_NETWORK);
    s.click(words::NEW_DESTINATION);
    s.settle();
    let row = s.store().workspace().network_patches.len() - 1;
    let interface = words::row_field(words::COL_INTERFACE, row);
    let at =
        s.h.get_by_role_and_label(Role::ComboBox, &interface)
            .rect()
            .center();
    s.click_at(at, NONE);
    s.until("the adapters listed", |s| {
        s.h.query_by_role_and_label(Role::Button, &item).is_some()
    });
    let at =
        s.h.get_by_role_and_label(Role::Button, &item)
            .rect()
            .center();
    s.click_at(at, NONE);
    s.settle();
    let stored = s.store().workspace().network_patches[row].interface.clone();
    assert_eq!(stored.as_deref(), Some(name));
    assert_eq!(popup_text(&s, &interface), item);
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
    // Its grip dragged above the first row puts it first, and back.
    let grips: Vec<_> = (s.h.query_all_by_label(words::GRIP))
        .map(|n| n.rect().center())
        .collect();
    s.drag(grips[1], grips[0] - egui::vec2(0.0, 8.0));
    assert_eq!(patches(&s)[0].id, new);
    s.drag(grips[0], grips[1] + egui::vec2(0.0, 8.0));
    assert_eq!(patches(&s)[1].id, new);

    // Editing opens the patch editor on it: a level typed into the matrix routes cue output 1 to
    // device output 2.
    let name = patches(&s)[1].name.clone();
    s.click(&words::patch_edit_for(&name));
    s.settle();
    assert!(s.shows(&words::patch_editor_title(&name)));
    let cell = words::crosspoint(0, 1);
    on_board(&mut s, &cell, "-6");
    let patch = patches(&s)[1].clone();
    assert_eq!(patch.id, new);
    assert_eq!(patch.crosspoint(0, 1), Some(-6.0));
    // Typed fast, a key in each frame from the box's first: none is lost.
    let at = (s.h.get_by_role_and_label(Role::SpinButton, &cell).rect()).center();
    s.click_at(at, NONE);
    for pressed in [true, false] {
        s.h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        });
    }
    let mut frames = 0;
    while (s.h.query_by_role_and_label(Role::TextInput, &cell)).is_none() {
        s.frame();
        frames += 1;
        assert!(frames < 10, "the box never opened");
    }
    s.type_text("1");
    s.type_text("2");
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(patches(&s)[1].crosspoint(0, 1), Some(-12.0));
    // No route where the mapping sends none takes the pair out of the list.
    on_board(&mut s, &cell, "-");
    assert_eq!(patches(&s)[1].crosspoint(0, 1), None);

    // Copy Routing: the defaults take the routing back to a new patch's, in one step.
    on_board(&mut s, &cell, "-6");
    assert_eq!(patches(&s)[1].crosspoint(0, 1), Some(-6.0));
    s.click(words::COPY_ROUTING);
    s.settle();
    s.click(words::COPY_DEFAULTS);
    s.until("the defaults", |s| patches(s)[1].crosspoints.is_empty());
    // A level is read as a cue's is: above the most it is held there, with no sign it is below
    // 0 dB, words are silence, spaces alone change nothing.
    let most = s.store().workspace().settings.limits().max_db;
    for (text, db) in [
        ("+40", most),
        ("4", -4.0),
        ("  ", -4.0),
        ("loud", openlab_core::SILENCE_DB),
    ] {
        typed(&mut s, &words::output_level(0), text);
        assert_eq!(patches(&s)[1].outputs[0].level_db, db, "{text:?}");
    }
    typed(&mut s, &words::output_level(0), "-3");
    assert_eq!(patches(&s)[1].outputs[0].level_db, -3.0);
    // Another patch's routing comes over with this one's names kept.
    let main = patches(&s)[0].name.clone();
    s.click(words::COPY_ROUTING);
    s.settle();
    s.click(&words::copy_from(&main));
    s.until("the main patch's levels", |s| {
        patches(s)[1].outputs[0].level_db == patches(s)[0].outputs[0].level_db
    });

    // Unmute All takes off every mute in one step.
    let mute = format!("{} {}", words::MUTE, words::device_output(0));
    let at = s.h.get_by_label(&mute).rect().center();
    s.click_at(at, NONE);
    s.settle();
    assert!(patches(&s)[1].device_output(0).mute);
    s.click(words::UNMUTE_ALL);
    s.settle();
    assert!(!patches(&s)[1].device_output(0).mute);

    // Its cue outputs: four, the third named.
    s.click(words::TAB_CUE_OUTPUTS);
    typed(&mut s, words::OUTPUT_COUNT, "4");
    s.until("four outputs", |s| patches(s)[1].outputs.len() == 4);
    typed(&mut s, &words::output_name(2), "Sub");
    assert_eq!(patches(&s)[1].outputs[2].name, "Sub");
}

/// One of openLab's effects, its id `n`, as the only one of a chain that pairs two outputs.
fn chain(n: u128) -> openlab_core::OutputChain {
    let id = openlab_core::EffectId(uuid::Uuid::from_u128(n));
    openlab_core::OutputChain {
        channels: 2,
        effects: vec![openlab_core::Effect::new(id, openlab_core::EffectKind::Eq)].into(),
    }
}

/// A cue output muted at `db` and a device output `d` likewise, both with `chain`.
fn put_chains(s: &mut Screen, patch: usize, d: u32, db: f64, chain: &openlab_core::OutputChain) {
    use openlab_core::PatchProperty;
    let patch = s.store().workspace().patches[patch].clone();
    let mut outputs = patch.outputs.clone();
    (outputs[0].level_db, outputs[0].mute) = (db, true);
    outputs[0].chain = chain.clone();
    let mut device = patch.device_output(d);
    (device.level_db, device.mute) = (db, true);
    device.chain = chain.clone();
    for property in [
        PatchProperty::Outputs { value: outputs },
        PatchProperty::DeviceOutputs {
            value: vec![device],
        },
    ] {
        s.edit(Command::SetPatchProperty {
            id: patch.id,
            property,
        });
    }
}

/// Unmute All, Copy Routing from another patch and its defaults change the routing alone: the
/// effects and pairs of the patch's own cue outputs and device outputs stay, and the other
/// patch's do not come over.
#[test]
fn copying_a_patchs_routing_keeps_its_own_effects() {
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    s.click(words::NEW_PATCH);
    s.settle();
    let (own, theirs) = (chain(1), chain(2));
    put_chains(&mut s, 0, 0, -3.0, &theirs);
    put_chains(&mut s, 1, 1, -6.0, &own);
    let patches = |s: &Screen| s.store().workspace().patches.clone();
    let (main, name) = (patches(&s)[0].name.clone(), patches(&s)[1].name.clone());
    s.click(&words::patch_edit_for(&name));
    s.settle();
    let levels = |s: &Screen| {
        let p = patches(s)[1].clone();
        assert_eq!(p.outputs[0].chain, own);
        assert_eq!(p.device_output(1).chain, own);
        assert!(p.device_output(0).chain.is_default());
        [
            (p.outputs[0].level_db, p.outputs[0].mute),
            (p.device_output(0).level_db, p.device_output(0).mute),
            (p.device_output(1).level_db, p.device_output(1).mute),
        ]
    };
    s.click(words::UNMUTE_ALL);
    s.settle();
    assert!(!levels(&s)[2].1);
    s.click(words::COPY_ROUTING);
    s.settle();
    s.click(&words::copy_from(&main));
    s.settle();
    assert_eq!(levels(&s), [(-3.0, true), (-3.0, true), (0.0, false)]);
    s.click(words::COPY_ROUTING);
    s.settle();
    s.click(words::COPY_DEFAULTS);
    s.settle();
    assert_eq!(levels(&s), [(0.0, false); 3]);
    assert_eq!(patches(&s)[1].device_outputs.len(), 1);
}

/// Routing to device outputs past the device's two is kept with the show: the editor has their
/// columns and says up to which, and Unmute All takes off a mute among them. The rows of a patch
/// with more cue outputs than fit stay inside the matrix.
#[test]
fn routing_past_the_devices_outputs_is_shown_in_the_patch_editor() {
    use openlab_core::PatchProperty;
    let mut s = settings(words::PAGE_AUDIO);
    s.until("the devices", |s| {
        s.window().settings.devices.is_some() && s.window().settings.mappings.is_some()
    });
    let patch = s.store().workspace().patches[0].clone();
    for property in [
        PatchProperty::ChannelCount { value: 24 },
        PatchProperty::Crosspoint {
            output: 0,
            device_output: 2,
            value: Some(-3.0),
        },
        PatchProperty::DeviceOutputMute {
            device_output: 5,
            value: true,
        },
    ] {
        s.edit(Command::SetPatchProperty {
            id: patch.id,
            property,
        });
    }
    s.click(&words::patch_edit_for(&patch.name));
    s.settle();
    s.click(words::TAB_ROUTING);
    s.settle();
    assert!(s.shows(&words::routing_beyond(2, 6)));
    let name = words::crosspoint(0, 2);
    let cell = s.h.get_by_label(&name);
    assert_eq!(cell.accesskit_node().value().as_deref(), Some("-3.0"));
    let foot = s.at(words::COPY_ROUTING).top();
    let rows = s.h.output().shapes.iter().filter(
        |c| matches!(&c.shape, egui::Shape::Text(t) if matches!(t.galley.text(), "20" | "24")),
    );
    for row in rows {
        assert!(row.clip_rect.bottom() < foot, "{:?}", row.clip_rect);
    }
    s.click(words::UNMUTE_ALL);
    s.settle();
    let now = s.store().workspace().patches[0].clone();
    assert!(!now.device_output(5).mute);
    s.click(words::TAB_DEVICE_OUTPUTS);
    s.settle();
    let drawn = s.drawn_words();
    for d in [0, 2] {
        let title = words::device_output_title(d);
        assert!(drawn.iter().any(|(w, ..)| *w == title), "{title}");
    }
}

#[test]
fn the_patch_editor_meters_a_cue_output_only_while_sound_goes_through_it() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("tone.wav");
    wav(&file, 5.0);
    s.drop_files(&[file]);
    s.until("the length", |s| s.store().durations.len() == 1);
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_AUDIO);
    s.until("the mappings", |s| s.window().settings.mappings.is_some());
    let first = s.store().workspace().patches[0].name.clone();
    s.click(&words::patch_edit_for(&first));
    s.settle();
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
    let name = s.store().workspace().patches[0].name.clone();
    assert!(s.shows(&words::patch_editor_title(&name)));
}

#[test]
fn a_cue_template_gives_new_cues_its_values() {
    let mut s = settings(words::PAGE_TEMPLATES);
    // The toolbox's first six types show whole inside the list's border, which ends 8 points
    // above Reset Template; the list scrolls to the rest.
    let reset = s.at(words::TEMPLATE_RESET);
    for kind in ["group", "audio", "mic", "video", "text", "fade"] {
        // The list's row, right of the sidebar's categories of the same names.
        let row =
            s.h.query_all_by_role_and_label(Role::ListItem, strings::kind(kind))
                .map(|n| n.rect())
                .max_by(|a, b| a.left().total_cmp(&b.left()))
                .unwrap();
        assert!(
            row.bottom() <= reset.top() - 8.0 - 1.0 + 0.01,
            "{kind} {row:?} {reset:?}"
        );
    }
    choose(&mut s, strings::kind("fade"));
    // The type starts as openLab makes it; the first edit gives it a template of its own.
    assert!(
        !s.store()
            .workspace()
            .settings
            .cue_templates
            .contains_key("fade")
    );
    typed(&mut s, &words::template_field(strings::DURATION), "7");
    assert!(
        s.store()
            .workspace()
            .settings
            .cue_templates
            .contains_key("fade")
    );
    typed(&mut s, &words::template_field(strings::PRE_WAIT), "1.5");
    let template = s.store().workspace().settings.cue_templates["fade"].clone();
    assert_eq!(template.pre_wait, 1.5);
    assert!(matches!(template.kind, CueKind::Fade { duration, .. } if duration == 7.0));

    // A new Fade cue starts from it.
    s.click(words::DONE);
    s.settle();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("fade"));
    s.until("the cue", |s| {
        s.store().workspace().cue_lists[0].cues.len() == 1
    });
    let cue = s.store().workspace().cue_lists[0].cues[0].clone();
    assert_eq!(cue.pre_wait, 1.5);
    assert!(matches!(cue.kind, CueKind::Fade { duration, .. } if duration == 7.0));

    // Back to openLab's own.
    s.key(CTRL, Key::Comma);
    s.click(words::TEMPLATE_RESET);
    s.settle();
    assert!(
        !s.store()
            .workspace()
            .settings
            .cue_templates
            .contains_key("fade")
    );
}

/// Types into a field and ends the typing, with the engine not answering.
fn typed_unanswered(s: &mut Screen, field: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::TextInput, field).rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text(text);
    s.key_unanswered(NONE, Key::Enter);
}

/// Two ticks of one passcode's rights, and its code typed over after a third, while the engine is
/// too busy to answer: each holds.
#[test]
fn rights_ticked_and_a_code_changed_before_the_engine_answers_all_hold() {
    let mut s = settings(words::PAGE_OSC);
    s.click(words::NEW_PASSCODE);
    s.settle();
    let access = |s: &Screen| s.store().workspace().settings.osc_access.clone();
    let at = access(&s).passcodes.len() - 1;
    let code = access(&s).passcodes[at].passcode.clone();
    let tick = |s: &mut Screen, right: &str| {
        let name = format!("{right} {code}");
        let at = s.h.get_by_role_and_label(Role::CheckBox, &name).rect();
        s.click_at(at.center(), NONE);
    };
    let paused = s.pause_engine();
    tick(&mut s, words::RIGHT_EDIT);
    tick(&mut s, words::RIGHT_CONTROL);
    drop(paused);
    s.settle();
    let view = OscRights {
        view: true,
        edit: false,
        control: false,
    };
    assert_eq!(access(&s).entry(&code).unwrap().rights, view);

    let paused = s.pause_engine();
    tick(&mut s, words::RIGHT_EDIT);
    typed_unanswered(&mut s, &words::row_field(words::PASSCODE, at), "2468");
    drop(paused);
    s.settle();
    let edit = OscRights { edit: true, ..view };
    assert_eq!(access(&s).entry("2468").map(|r| r.rights), Some(edit));
    assert!(access(&s).entry(&code).is_none());
}

/// The first two edits of a type's template while the engine is too busy to answer: the second
/// does not make the template anew. Two ticks of its triggers, which go whole, hold too.
#[test]
fn a_templates_edits_before_the_engine_answers_all_hold() {
    let mut s = settings(words::PAGE_TEMPLATES);
    choose(&mut s, strings::kind("fade"));
    let paused = s.pause_engine();
    typed_unanswered(&mut s, &words::template_field(strings::DURATION), "7");
    typed_unanswered(&mut s, &words::template_field(strings::PRE_WAIT), "1.5");
    drop(paused);
    s.settle();
    let template = |s: &Screen| s.store().workspace().settings.cue_templates["fade"].clone();
    assert_eq!(template(&s).pre_wait, 1.5);
    assert!(matches!(template(&s).kind, CueKind::Fade { duration, .. } if duration == 7.0));
}

/// Notes of a template styled on the Mac: they keep their styles when typed in.
#[test]
fn a_templates_styled_notes_keep_their_styles_when_typed_in() {
    let mut s = settings(words::PAGE_TEMPLATES);
    choose(&mut s, strings::kind("fade"));
    let field = words::template_field(strings::NOTES);
    let bold = openlab_core::TextRun {
        length: 4,
        bold: true,
        ..Default::default()
    };
    typed_unanswered(&mut s, &words::template_field(strings::PRE_WAIT), "1.5");
    s.settle();
    s.edit(Command::SetCueTemplateProperty {
        kind: "fade".into(),
        property: CueProperty::Notes {
            value: "Slow".into(),
            runs: vec![bold.clone()],
        },
    });
    s.settle();
    let at = s.h.get_by_role_and_label(Role::TextInput, &field).rect();
    s.click_at(at.center(), NONE);
    s.key(CTRL, Key::End);
    s.key(NONE, Key::End);
    s.type_text(" one");
    s.click_at(
        s.h.get_by_role_and_label(Role::TextInput, &words::template_field(strings::PRE_WAIT))
            .rect()
            .center(),
        NONE,
    );
    s.settle();
    let template = &s.store().workspace().settings.cue_templates["fade"];
    assert_eq!(template.notes, "Slow one");
    // As in a cue's notes, what is typed on goes on in the style before it.
    let on = openlab_core::TextRun { length: 8, ..bold };
    assert_eq!(template.notes_runs, [on]);
}

/// An output renamed and the routing copied while the engine is too busy to answer: the copy, which
/// sends every output, keeps the name.
#[test]
fn an_output_renamed_just_before_a_routing_is_copied_keeps_its_name() {
    let mut s = settings(words::PAGE_AUDIO);
    let name = s.store().workspace().patches[0].name.clone();
    s.click(&words::patch_edit_for(&name));
    s.settle();
    let output = |s: &Screen| s.store().workspace().patches[0].outputs[0].clone();
    typed(&mut s, &words::output_level(0), "-3");
    assert_eq!(output(&s).level_db, -3.0);
    s.click(words::TAB_CUE_OUTPUTS);
    s.settle();
    let paused = s.pause_engine();
    typed_unanswered(&mut s, &words::output_name(0), "Stalls");
    s.click(words::COPY_ROUTING);
    s.frame();
    s.click(words::COPY_DEFAULTS);
    drop(paused);
    s.settle();
    assert_eq!(output(&s).level_db, 0.0);
    assert_eq!(output(&s).name, "Stalls");
}

/// An output is put on another display and given a layout there while the engine is too busy to
/// answer: the layout does not put it back on the first.
#[test]
fn a_layout_picked_just_after_a_display_goes_with_that_display() {
    if common::stage_host().is_none() {
        return common::skip("openlab-stage is not built beside the test engine");
    }
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    let displays = "V1:1920x1080,V2:1280x720";
    launch
        .arguments
        .extend(["--virtual-displays".into(), displays.into()]);
    let mut s = Screen::starting(launch, common::Look::default(), dir);
    s.until("the stage host lists both", |s| {
        let body = s.request(Request::ListDisplays).unwrap();
        matches!(
            body.data,
            Some(ResultData::Displays { displays, .. }) if displays.len() == 2
        )
    });
    s.click("New Workspace");
    s.until("a workspace", |s| !s.h.state().windows().is_empty());
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_VIDEO_OUTPUTS);
    s.settle();
    let route = s.store().workspace().routes[0].id;
    let choice = |s: &mut Screen| {
        let key = s.window().key;
        let client = &mut s.h.state_mut().client;
        let call = client.request(key, Request::ListRouteDisplays);
        s.settle();
        let body = call.take().unwrap().unwrap();
        let Some(ResultData::RouteDisplays { routes, .. }) = body.data else {
            panic!("no route displays");
        };
        let entry = routes.into_iter().find(|r| r.route == route).unwrap();
        entry.mapping.map(|m| (m.display, m.partial))
    };
    let display = words::row_field(words::COL_DISPLAY, 0);
    pick(&mut s, &display, &words::display("Virtual V1", 1920, 1080));
    assert_eq!(choice(&mut s), Some(("V1".to_owned(), None)));
    let click = |s: &mut Screen, role, name: &str| {
        let at = s.h.get_by_role_and_label(role, name).rect().center();
        s.click_at(at, NONE);
    };
    let paused = s.pause_engine();
    click(&mut s, Role::ComboBox, &display);
    click(
        &mut s,
        Role::Button,
        &words::display("Virtual V2", 1280, 720),
    );
    click(
        &mut s,
        Role::ComboBox,
        &words::row_field(words::COL_LAYOUT, 0),
    );
    s.click(&words::layout_name(2, 1));
    s.click(&words::layout_part(1));
    drop(paused);
    s.settle();
    let (on, part) = choice(&mut s).unwrap();
    assert_eq!(on, "V2");
    assert_eq!(part.map(|p| (p.columns, p.rows, p.index)), Some((2, 1, 1)));
}

/// A value typed for one type's template is that one's, also when a screen reader, which moves no
/// caret and presses no button, picks another type while it is typed.
#[test]
fn a_value_typed_in_a_cue_template_is_not_the_next_types() {
    let mut s = settings(words::PAGE_TEMPLATES);
    choose(&mut s, strings::kind("fade"));
    let field = words::template_field(strings::PRE_WAIT);
    let at = s.h.get_by_role_and_label(Role::TextInput, &field).rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("1.5");
    let rows =
        s.h.query_all_by_role_and_label(Role::ListItem, strings::kind("text"));
    let row = rows.max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
    row.unwrap().click_accesskit();
    s.frame();
    s.frame();
    s.click(words::DONE);
    s.settle();
    let templates = &s.store().workspace().settings.cue_templates;
    assert_eq!(templates.get("fade").map(|t| t.pre_wait), Some(1.5));
    assert!(!templates.contains_key("text"));
}

#[test]
fn a_stage_gets_a_region_on_an_output_in_the_stage_editor() {
    let mut s = settings(words::PAGE_VIDEO);
    // A stage whose output has no display here says so in its row and under it.
    let on_none = s.store().workspace().routes[0].name.clone();
    assert!(s.shows(&openlab_app::strings::route_no_display(&on_none)));
    assert!(s.shows(words::STAGE_SHOWN_NOWHERE));
    // Its two buttons stand apart.
    let stage = s.store().workspace().stages[0].name.clone();
    let gap = s.at(&words::monitor_of(&stage)).left() - s.at(&words::edit_named(&stage)).right();
    assert!(gap >= 4.0, "{gap} between Edit and Monitor");

    // An empty stage opens in the stage editor, which holds its size and layer.
    let stages = s.store().workspace().stages.len();
    // The pull-down names its key, and Ctrl+N on the page opens it: no new workspace.
    let add = s.h.get_by_role_and_label(Role::ComboBox, words::NEW_STAGE);
    let title = add.accesskit_node().value().map(|v| v.to_string());
    assert_eq!(title.as_deref(), Some(words::NEW_STAGE_KEY));
    s.key(CTRL, Key::N);
    assert_eq!(s.h.state().windows().len(), 1);
    s.click(words::ADD_EMPTY_STAGE);
    s.until("the stage", |s| {
        s.store().workspace().stages.len() == stages + 1
    });
    s.settle();
    let name = s.store().workspace().stages[stages].name.clone();
    assert!(s.shows(&words::stage_editor_title(&name)));
    let layer = |s: &Screen| shown_in(s, words::COL_LAYER);
    typed(&mut s, words::COL_LAYER, "3");
    assert_eq!(s.store().workspace().stages[stages].layer, 3);
    typed(&mut s, words::COL_LAYER, words::LAYER_TOP);
    assert_eq!(s.store().workspace().stages[stages].layer, 1000);
    assert_eq!(layer(&s), words::LAYER_TOP);
    typed(&mut s, words::COL_LAYER, "2000");
    assert!(s.shows(words::BAD_LAYER));
    assert_eq!(layer(&s), words::LAYER_TOP);

    // A region on the route: it fills the stage and is chosen, and what was said is gone.
    let stage = |s: &Screen| s.store().workspace().stages[stages].clone();
    let route = s.store().workspace().routes[0].clone();
    let title = s.store().route_title(&route);
    s.click(words::NEW_REGION);
    s.settle();
    s.click(&words::new_region_on(&title));
    s.settle();
    assert!(!s.shows(words::BAD_LAYER));
    let new = |s: &Screen| stage(s).regions.last().unwrap().clone();
    assert_eq!((new(&s).route, new(&s).width), (Some(route.id), 1920));
    // Its size typed keeps its lower left corner.
    typed(&mut s, words::REGION_HEIGHT, "540");
    typed(&mut s, words::REGION_WIDTH, "960");
    let at = |r: openlab_core::Region| (r.x, r.y, r.width, r.height);
    assert_eq!(at(new(&s)), (0, 540, 960, 540));
    assert_eq!(shown_in(&s, words::LOWER_LEFT_X), "-960");
    typed(&mut s, words::LOWER_LEFT_X, "0");
    assert_eq!(at(new(&s)), (960, 540, 960, 540));
    typed(&mut s, words::REGION_WIDTH, "961");
    assert!(s.shows(&words::outside_stage(1920, 1080)));
    assert_eq!(shown_in(&s, words::REGION_WIDTH), "960");

    // A blend width typed, then the automatic blend ticked: the click ends the typing and is
    // an edit of its own.
    s.click(words::BLEND_AUTO);
    s.settle();
    assert!(!new(&s).blend.auto);
    let left = words::BLEND_SIDES[1];
    let field = s.h.get_by_role_and_label(Role::TextInput, left).rect();
    s.click_at(field.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("10");
    s.click(words::BLEND_AUTO);
    s.settle();
    assert!(new(&s).blend.auto);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!((new(&s).blend.auto, new(&s).blend.left), (false, 10));

    // A region's grid shows once ticked, and the grids' settings open over their button.
    let grid = words::region_grid("A");
    s.click(&grid);
    s.advance(0.2);
    let ticked = |s: &Screen| s.h.get_by_label(&grid).accesskit_node().toggled();
    assert_eq!(ticked(&s), Some(egui::accesskit::Toggled::True));
    let button = s.at(words::GRID_SETTINGS);
    s.click(words::GRID_SETTINGS);
    s.settle();
    let hide = s.at(words::GRID_HIDE_ALL);
    assert!(hide.bottom() <= button.top(), "{hide:?} over {button:?}");
    s.click(words::GRID_HIDE_ALL);
    s.advance(0.2);
    assert_eq!(ticked(&s), Some(egui::accesskit::Toggled::False));
    s.key(NONE, Key::Escape);
    s.settle();

    // Esc drops what was typed; closing the window keeps it.
    let field = s.at(words::REGION_WIDTH);
    s.click_at(field.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("100");
    s.key(NONE, Key::Escape);
    s.settle();
    assert_eq!(new(&s).width, 960);
    s.click_at(field.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("200");
    let stage = s.store().workspace().stages.last().unwrap().id.0.as_u128();
    close_front(&mut s, Which::part(Tool::StageEditor, stage));
    s.settle();
    assert_eq!(new(&s).width, 200);
    assert!(!s.shows(&words::stage_editor_title(&name)));
}

/// Opens the pop-up of this name, where its label has the same words.
fn combo(s: &mut Screen, name: &str) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, name).rect();
    s.click_at(at.center(), NONE);
}

/// What a field shows.
fn shown_in(s: &Screen, name: &str) -> String {
    let field = s.h.get_by_role_and_label(Role::TextInput, name);
    field.accesskit_node().value().unwrap_or_default()
}

/// Closes a window by its title bar's button.
fn close_front(s: &mut Screen, which: Which) {
    let id = egui::Id::unique(("tool window", s.window().key.0, which));
    let frame = s.h.ctx.memory(|m| m.area_rect(id)).unwrap();
    let away = |r: &egui::Rect| r.center().distance_sq(frame.right_top());
    let all = s.h.query_all_by_label("Close window").map(|n| n.rect());
    let close = all.min_by(|a, b| away(a).total_cmp(&away(b))).unwrap();
    s.click_at(close.center(), NONE);
}

/// Opens the first stage's editor from the Video page.
fn stage_editor() -> Screen {
    let mut s = settings(words::PAGE_VIDEO);
    let stage = s.store().workspace().stages[0].name.clone();
    s.click(&words::edit_named(&stage));
    s.settle();
    s
}

/// A point of a canvas drawn `size` pixels large, `margin` in from its room, as a fraction of it.
fn canvas_point(
    s: &Screen,
    name: &str,
    size: (f32, f32),
    margin: f32,
    at: (f32, f32),
) -> egui::Pos2 {
    let room = s.at(name).shrink(margin);
    let scale = (room.width() / size.0).min(room.height() / size.1);
    let size = egui::vec2(size.0, size.1) * scale;
    room.center() - size / 2.0 + size * egui::vec2(at.0, at.1)
}

#[test]
fn a_region_is_dragged_sized_and_drawn_on_the_stages_canvas() {
    let mut s = stage_editor();
    let regions = |s: &Screen| s.store().workspace().stages[0].regions.clone();
    let at = |r: &openlab_core::Region| (r.x, r.y, r.width, r.height);
    let on =
        |s: &Screen, x: f32, y: f32| canvas_point(s, words::CANVAS, (1920.0, 1080.0), 12.0, (x, y));
    assert_eq!(at(&regions(&s)[0]), (0, 0, 1920, 1080));
    // Its right side dragged to the middle, where it snaps.
    let (from, to) = (on(&s, 1.0, 0.7), on(&s, 0.505, 0.7));
    s.drag(from, to);
    s.settle();
    assert_eq!(at(&regions(&s)[0]), (0, 0, 960, 1080));
    // The whole drag is one undo step.
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(at(&regions(&s)[0]), (0, 0, 1920, 1080));
    s.key(CTRL | Modifiers::SHIFT, Key::Z);
    s.settle();
    // Moved by its inside, held on the stage; then by the arrows, which are the canvas's now.
    let (from, to) = (on(&s, 0.25, 0.7), on(&s, 0.9, 0.9));
    s.drag(from, to);
    s.settle();
    assert_eq!(at(&regions(&s)[0]), (960, 0, 960, 1080));
    s.key(NONE, Key::ArrowLeft);
    s.key(Modifiers::SHIFT, Key::ArrowLeft);
    s.settle();
    assert_eq!(regions(&s)[0].x, 949);
    // One drawn in Draw mode, on no route and chosen.
    s.click(words::MODE_DRAW);
    s.settle();
    let (from, to) = (on(&s, 0.0, 0.0), on(&s, 0.25, 0.5));
    s.drag(from, to);
    s.settle();
    let drawn = regions(&s)[1].clone();
    assert_eq!(drawn.route, None);
    let near = |a: u32, b: u32| a.abs_diff(b) <= 3;
    assert!(
        near(drawn.width, 480) && near(drawn.height, 540),
        "{drawn:?}"
    );
    assert_eq!(shown_in(&s, words::REGION_WIDTH), drawn.width.to_string());
}

/// A drag's last step made while the engine is slow to answer is sent before the drag of another
/// region and before the next edit, so none of them puts an older place back.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_drags_last_step_goes_out_before_the_edits_made_after_it() {
    let mut s = stage_editor();
    let on =
        |s: &Screen, x: f32, y: f32| canvas_point(s, words::CANVAS, (1920.0, 1080.0), 12.0, (x, y));
    let at = |s: &Screen, n: usize| {
        let r = &s.store().workspace().stages[0].regions[n];
        (r.x, r.y, r.width, r.height)
    };
    // The first region on the right half; one drawn at the top left.
    let (from, to) = (on(&s, 0.0, 0.7), on(&s, 0.505, 0.7));
    s.drag(from, to);
    s.click(words::MODE_DRAW);
    s.settle();
    let (from, to) = (on(&s, 0.0, 0.0), on(&s, 0.25, 0.5));
    s.drag(from, to);
    s.click(words::MODE_MOVE);
    s.settle();
    assert_eq!(at(&s, 0), (960, 0, 960, 1080));

    let paused = s.pause_engine();
    let drag = |s: &mut Screen, from: egui::Pos2, to: egui::Pos2| {
        s.h.event(egui::Event::PointerMoved(from));
        s.h.drag_at(from);
        s.frame();
        for part in [0.3, 0.6, 1.0] {
            s.h.hover_at(from + (to - from) * part);
            s.frame();
        }
        s.h.drop_at(to);
        s.frame();
    };
    let (from, to) = (on(&s, 0.75, 0.7), on(&s, 0.5, 0.7));
    drag(&mut s, from, to);
    let (from, to) = (on(&s, 0.125, 0.25), on(&s, 0.125, 0.75));
    drag(&mut s, from, to);
    s.key_unanswered(NONE, Key::ArrowUp);
    drop(paused);
    s.settle();
    assert_eq!(at(&s, 0), (480, 0, 960, 1080));
    assert_eq!(at(&s, 1).1, 539);
}

/// A region past the most a stage has is refused in the engine's words, and the one chosen stays
/// chosen and in view; the rows past the list's foot are cut there, off the buttons under it.
#[test]
fn a_seventeenth_region_is_refused_and_the_sixteenth_stays_chosen() {
    let mut s = stage_editor();
    let regions = |s: &Screen| s.store().workspace().stages[0].regions.len();
    let (stage, first) = {
        let stage = &s.store().workspace().stages[0];
        (stage.id, stage.regions[0].clone())
    };
    for n in regions(&s)..15 {
        let mut region = first.clone();
        region.id = openlab_core::RegionId(uuid::Uuid::from_u128(100 + n as u128));
        region.route = None;
        s.edit(Command::AddRegion {
            stage,
            index: n,
            region,
        });
    }
    let foot =
        s.h.get_by_role_and_label(Role::ComboBox, words::NEW_REGION)
            .rect()
            .top();
    let cut = |s: &Screen| {
        let rows: Vec<_> = (s.h.output().shapes.iter())
            .filter(
                |c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == words::NO_ROUTE),
            )
            .map(|c| c.clip_rect.bottom())
            .collect();
        assert!(!rows.is_empty());
        rows.iter().all(|bottom| *bottom <= foot)
    };
    assert!(cut(&s), "rows drawn over the buttons");
    let sixteenth = words::region("P");
    let chosen = |s: &Screen| {
        let row = s.h.get_by_role_and_label(Role::RadioButton, &sixteenth);
        row.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    let add = |s: &mut Screen| {
        combo(s, words::NEW_REGION);
        s.click(words::NEW_REGION_NONE);
        s.settle();
    };
    add(&mut s);
    assert_eq!(regions(&s), 16);
    assert!(chosen(&s));
    add(&mut s);
    assert_eq!(regions(&s), 16);
    assert!(s.shows("A stage has at most 16 regions."));
    assert!(chosen(&s));
}

/// A corner dragged on the Warping tab warps the region in one undo step, and takes the points
/// linked to it along; the resets put it back.
#[test]
fn a_regions_corner_is_dragged_with_the_points_linked_to_it() {
    let mut s = stage_editor();
    let (stage, first) = {
        let stage = &s.store().workspace().stages[0];
        (stage.id, stage.regions[0].clone())
    };
    // A second region on the same route, filling it as every region does.
    let mut second = first.clone();
    second.id = openlab_core::RegionId(uuid::Uuid::from_u128(77));
    s.edit(Command::AddRegion {
        stage,
        index: 1,
        region: second,
    });
    s.click(words::TAB_WARPING);
    s.settle();
    let warp = |s: &Screen, i: usize| s.store().workspace().stages[0].regions[i].warp.clone();
    let on = |s: &Screen, x: f32, y: f32| {
        canvas_point(s, words::WARP_CANVAS, (1920.0, 1080.0), 16.0, (x, y))
    };
    s.click(words::WARP_LINKS);
    s.settle();
    s.click(words::WARP_LINK);
    s.settle();
    assert_eq!(warp(&s, 1).unwrap().linked.len(), 4);
    let (from, to) = (on(&s, 0.0, 0.0), on(&s, 0.25, 0.25));
    s.drag(from, to);
    s.settle();
    for i in 0..2 {
        assert_eq!(warp(&s, i).unwrap().points[0], [250_000, 250_000]);
    }
    assert_eq!(shown_in(&s, words::WARP_POINT_X), "-480");
    s.key(CTRL, Key::Z);
    s.settle();
    for i in 0..2 {
        assert_eq!(warp(&s, i).unwrap().points[0], [0, 0]);
    }
    // The point chosen by the drag, moved by an arrow and then by typing.
    s.click_at(on(&s, 0.0, 0.0), NONE);
    s.key(Modifiers::SHIFT, Key::ArrowDown);
    s.settle();
    assert_eq!(shown_in(&s, words::WARP_POINT_Y), "530");
    typed(&mut s, words::WARP_POINT_Y, "270");
    assert_eq!(warp(&s, 1).unwrap().points[0], [0, 250_000]);
    // Two cells across, then one filling the route again.
    s.click(&format!("{} +", words::MESH_ACROSS_STEPPER));
    s.settle();
    assert_eq!(warp(&s, 0).unwrap().columns, 2);
    s.click(words::WARP_WHOLE_ROUTE);
    s.settle();
    assert!(warp(&s, 0).is_none());
}

/// With Change Size open over the stage editor a screen reader's press on a tab of the editor does
/// nothing, as a click does not; with the dialog gone it goes there.
#[test]
fn a_readers_press_under_the_size_dialog_leaves_the_editors_tab() {
    let mut s = stage_editor();
    let warping = |s: &Screen| {
        let tab = s.h.get_by_role_and_label(Role::Tab, words::TAB_WARPING);
        tab.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    let press = |s: &mut Screen| {
        s.h.get_by_role_and_label(Role::Tab, words::TAB_WARPING)
            .click_accesskit();
        s.settle();
    };
    s.click(words::RESIZE);
    s.settle();
    press(&mut s);
    assert!(s.shows(words::RESIZE_TITLE) && !warping(&s));
    s.key(NONE, Key::Escape);
    assert!(!s.shows(words::RESIZE_TITLE));
    press(&mut s);
    assert!(warping(&s));
}

#[test]
fn a_stages_size_is_changed_in_its_dialog() {
    let mut s = stage_editor();
    let stage = |s: &Screen| s.store().workspace().stages[0].clone();
    let typed_in = |s: &mut Screen, name: &str, text: &str| {
        let field = s.h.get_by_role_and_label(Role::TextInput, name).rect();
        s.click_at(field.center(), NONE);
        s.key_down(CTRL, Key::A, false);
        s.type_text(text);
    };
    s.click(words::RESIZE);
    s.settle();
    // The width typed takes the height along; what cannot be is said as it is typed.
    // It opens with the width selected to type over, and Tab goes to the height the same way.
    s.type_text("960");
    assert_eq!(shown_in(&s, words::WIDTH_PIXELS), "960");
    assert_eq!(shown_in(&s, words::HEIGHT_PIXELS), "540");
    s.until_stages(true);
    s.key(NONE, Key::Tab);
    s.type_text("0");
    assert_eq!(shown_in(&s, words::HEIGHT_PIXELS), "0");
    let refused = words::bad_stage_size(openlab_core::MAX_STAGE_PIXELS);
    assert!(s.shows(&refused));
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(
        s.shows(words::RESIZE_TITLE),
        "it stays with a size that cannot be"
    );
    typed_in(&mut s, words::HEIGHT_PIXELS, "540");
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(!s.shows(words::RESIZE_TITLE));
    s.until_stages(false);
    let region = stage(&s).regions[0].clone();
    assert_eq!((stage(&s).width, stage(&s).height), (960, 540));
    assert_eq!((region.width, region.height), (960, 540));

    // Wider, its regions keeping their size at the right.
    s.click(words::RESIZE);
    s.settle();
    s.click(words::KEEP_SHAPE);
    typed_in(&mut s, words::WIDTH_PIXELS, "1200");
    combo(&mut s, words::RESIZE_REGIONS);
    s.settle();
    s.click(words::RESIZE_CROP);
    s.settle();
    s.click(&words::anchor(1, 2));
    s.click(openlab_app::strings::OK);
    s.settle();
    let region = stage(&s).regions[0].clone();
    assert_eq!((stage(&s).width, stage(&s).height), (1200, 540));
    assert_eq!((region.x, region.width), (240, 960));
}

/// Edit on a route opens its dialog: nothing changes before OK, which is one undo step.
#[test]
fn a_press_on_a_video_row_selects_it_and_so_does_adding_one() {
    let mut s = settings(words::PAGE_VIDEO_OUTPUTS);
    let grey = openlab_app::ui::theme::Look::of(true).selection_behind;
    // The row drawn as the selected one, by its name field.
    let selected = |s: &Screen| -> Option<usize> {
        let boxes: Vec<_> = (s.h.output().shapes.iter())
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r) if r.fill == grey => Some(r.rect),
                _ => None,
            })
            .collect();
        (0..s.store().workspace().routes.len()).find(|i| {
            let name = words::row_field(words::COL_NAME, *i);
            let field = s.h.get_by_role_and_label(Role::TextInput, &name).rect();
            boxes.iter().any(|b| b.contains(field.center()))
        })
    };
    assert_eq!(selected(&s), None);
    let routes = s.store().workspace().routes.len();
    s.click(words::NEW_ROUTE);
    s.settle();
    s.click(words::ADD_ROUTE_NONE);
    s.until("the route", |s| {
        s.store().workspace().routes.len() == routes + 1
    });
    s.settle();
    assert_eq!(selected(&s), Some(routes));
    // On the first row, over its size, which is no control.
    let first = words::row_field(words::COL_NAME, 0);
    let first = s.h.get_by_role_and_label(Role::TextInput, &first).rect();
    s.click_at(first.right_center() + egui::vec2(12.0, 0.0), NONE);
    s.settle();
    assert_eq!(selected(&s), Some(0));
}

#[test]
fn a_route_is_edited_in_its_dialog() {
    let mut s = settings(words::PAGE_VIDEO_OUTPUTS);
    let routes = s.store().workspace().routes.len();
    s.click(words::NEW_ROUTE);
    s.settle();
    s.click(words::ADD_ROUTE_NONE);
    s.until("the route", |s| {
        s.store().workspace().routes.len() == routes + 1
    });
    let field = words::row_field(words::COL_DISPLAY, routes);
    let display = s.h.get_by_label(&field);
    assert_eq!(
        display.accesskit_node().value().as_deref(),
        Some(words::NO_DISPLAY)
    );
    let route = |s: &Screen| s.store().workspace().routes[routes].clone();
    let before = route(&s);
    let field = |s: &mut Screen, name: &str, text: &str| {
        let field = s.h.get_by_role_and_label(Role::TextInput, name).rect();
        s.click_at(field.center(), NONE);
        s.key_down(CTRL, Key::A, false);
        s.type_text(text);
    };
    s.click(&words::edit_named(&before.name));
    s.settle();
    field(&mut s, words::WIDTH_PIXELS, "1280");
    s.click(words::CANCEL);
    s.settle();
    assert_eq!(route(&s), before);

    s.click(&words::edit_named(&before.name));
    s.settle();
    field(&mut s, words::WIDTH_PIXELS, "0");
    s.click(openlab_app::strings::OK);
    s.settle();
    assert!(s.shows(&words::bad_route_size(openlab_core::MAX_ROUTE_PIXELS)));
    field(&mut s, words::WIDTH_PIXELS, "1280");
    // A quarter turn takes the size with it.
    combo(&mut s, words::ROTATION_LABEL);
    s.settle();
    s.click(&words::degrees(90));
    s.settle();
    s.click(words::REAR);
    s.click(openlab_app::strings::OK);
    s.until("the dialog closed", |s| !s.shows(words::ROUTE_TITLE));
    let now = route(&s);
    assert_eq!((now.width, now.height, now.rotation), (1080, 1280, 90));
    assert!(now.rear_projection);
    assert!(s.shows(&words::pixel_size(1080, 1280)));
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(route(&s), before);
}

/// A stage cues are on asks before it goes, naming them; Return and Cancel keep it.
#[test]
fn a_stage_with_cues_on_it_asks_before_it_is_deleted() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, strings::kind("text"));
    s.settle();
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_VIDEO);
    s.settle();
    let stage = s.store().workspace().stages[0].name.clone();
    let title = words::delete_stage_title(&stage);
    s.click(&words::remove_named(&stage));
    s.settle();
    assert!(s.shows(&title));
    let cue = s.store().workspace().cues().next().unwrap().clone();
    assert!(!cue.number.as_deref().unwrap_or_default().is_empty());
    let named = strings::problems::cue_label(cue.number.as_deref(), None, strings::kind("text"));
    assert!(s.shows(&words::delete_stage_text(&[named])));
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(s.store().workspace().stages.len(), 1);
    assert!(s.shows(&title) && s.window().settings_open);
    s.until_stages(true);
    s.click(strings::CANCEL);
    s.settle();
    s.until_stages(false);
    assert!(!s.shows(&title));
    assert_eq!(s.store().workspace().stages.len(), 1);
    s.click(&words::remove_named(&stage));
    s.settle();
    s.click(strings::action(Action::Delete));
    s.settle();
    assert!(s.store().workspace().stages.is_empty());
}

/// A stage a cue is on that waits to play cannot go: said at once, with no question.
#[test]
fn a_stage_a_cue_is_using_is_refused_without_a_question() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, strings::kind("text"));
    s.settle();
    let (id, number) = {
        let cue = s.store().workspace().cues().next().unwrap();
        (cue.id, cue.number.clone().unwrap())
    };
    s.edit(Command::SetCueProperty {
        id,
        property: CueProperty::PreWait { value: 30.0 },
    });
    s.key(NONE, Key::Space);
    s.until("it waits", |s| {
        s.store().state(id).state == WireCueState::PreWaiting
    });
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_VIDEO);
    s.settle();
    let stage = s.store().workspace().stages[0].name.clone();
    s.click(&words::remove_named(&stage));
    s.frame();
    assert!(!s.shows(&words::delete_stage_title(&stage)));
    assert!(s.shows(&words::stage_in_use(&stage, &number)));
    assert_eq!(s.store().workspace().stages.len(), 1);
}

/// Chooses where Import brings settings in from.
fn import(s: &mut Screen, from: &str) {
    s.click(words::IMPORT);
    s.choose_in_menu(&[from]);
}

/// Ticks a group in the Import sheet: the page behind it may have the same words.
fn tick(s: &mut Screen, group: Group) {
    let name = words::group(group);
    let at = s.h.get_by_role_and_label(Role::CheckBox, name).rect();
    s.click_at(at.center(), NONE);
}

/// Exports the settings to a new file of this name.
fn exported(s: &mut Screen, name: &str) -> PathBuf {
    let file = s.dir.path().join(format!("{name}.openlabsettings"));
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| file.is_file());
    file
}

/// The Import sheet up over a file's groups.
fn offered(s: &mut Screen, file: PathBuf) {
    s.picks.borrow_mut().push_back(file);
    import(s, words::FROM_FILE);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
}

fn said(s: &Screen) -> String {
    s.window().settings.problem.clone().unwrap_or_default()
}

#[test]
fn settings_go_to_a_file_and_come_back_from_it() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    typed(&mut s, "GO", "/desk/go");
    let file: PathBuf = s.dir.path().join("house.openlabsettings");
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| file.is_file());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("openlab_settings"));

    // Changed here, then brought back from the file in one step.
    typed(&mut s, "GO", "/other");
    s.picks.borrow_mut().push_back(file);
    import(&mut s, words::FROM_FILE);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    // Nothing is brought in until a group is ticked.
    s.click(words::IMPORT_GO);
    s.settle();
    assert!(s.shows(words::IMPORT_KEYS));
    s.until_stages(true);
    s.click(words::group(Group::OscControls));
    s.click(words::IMPORT_GO);
    s.settle();
    s.until_stages(false);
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
    import(&mut s, words::FROM_FILE);
    s.until("the refusal", |s| s.shows(words::FILE_DAMAGED));
    assert!(!s.shows(words::IMPORT_KEYS));
}

/// Under the Import sheet a screen reader presses nothing of the window behind it, as the mouse does
/// not; the sheet's own boxes it does.
#[test]
fn a_readers_press_is_the_import_sheets_alone_while_it_is_up() {
    let mut s = settings(strings::PAGE_GENERAL);
    import(&mut s, words::FROM_DEFAULTS);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    let page = s.window().settings_page;
    let midi = Page::MidiOutputs.category().name();
    s.h.get_by_role_and_label(Role::ListItem, midi)
        .click_accesskit();
    s.settle();
    assert_eq!(s.window().settings_page, page);
    let keys = words::group(Group::Keys);
    s.h.get_by_role_and_label(Role::CheckBox, keys)
        .click_accesskit();
    s.settle();
    let import = s.window().settings.import.as_ref().unwrap();
    assert_eq!(import.ticked.len(), 1);
}

/// The sheet's list takes the keys (SettingsImportSheet.swift:15-32): Up and Down move the row,
/// Space ticks it, A ticks all and N none, Return imports and Esc leaves. A cue's hotkey plays
/// nothing under it, and the window does not close.
#[test]
fn the_import_sheet_is_worked_with_the_keys_alone() {
    let mut s = settings(strings::PAGE_GENERAL);
    import(&mut s, words::FROM_DEFAULTS);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    let ticked = |s: &Screen| {
        let import = s.window().settings.import.as_ref();
        import.map(|i| (i.row, i.ticked.len()))
    };
    s.key(NONE, Key::Enter);
    assert_eq!(ticked(&s), Some((0, 0)), "nothing ticked, nothing imported");
    s.key(NONE, Key::ArrowDown);
    s.key(NONE, Key::Space);
    assert_eq!(ticked(&s), Some((1, 1)));
    assert!(
        s.window()
            .settings
            .import
            .as_ref()
            .unwrap()
            .ticked
            .contains(&Group::Keys)
    );
    s.key(NONE, Key::A);
    // Every group but the network's and the video's, which the defaults have none of.
    assert_eq!(ticked(&s), Some((1, 7)));
    s.key(NONE, Key::N);
    s.key(NONE, Key::ArrowUp);
    s.key(NONE, Key::ArrowUp);
    assert_eq!(ticked(&s), Some((0, 0)));
    s.key(NONE, Key::Escape);
    assert_eq!(ticked(&s), None);
    assert!(s.window().settings_open);
}

/// The app's defaults go into the ticked groups alone, as one undo step.
#[test]
fn the_defaults_come_in_as_one_undo_step() {
    let mut s = settings(strings::PAGE_GENERAL);
    let before = {
        s.edit(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::PanicDuration { value: 7.0 },
        });
        s.edit(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::CartTileSize {
                value: openlab_core::RowSize::Large,
            },
        });
        s.edit(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::OscPort { value: 53100 },
        });
        s.store().workspace().settings.clone()
    };
    import(&mut s, words::FROM_DEFAULTS);
    tick(&mut s, Group::General);
    s.click(words::IMPORT_GO);
    s.settle();
    let now = s.store().workspace().settings.clone();
    assert_eq!(now.panic_duration, 1.0);
    assert_eq!(now.cart_tile_size, openlab_core::RowSize::Medium);
    assert_eq!(now.osc_port, 53100, "not ticked");
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(s.store().workspace().settings, before);
}

/// Import lists each other open workspace by its name, and says when there is none; what it holds
/// comes in with where its patches play. In Show Mode it says so and offers nothing, and a sheet
/// already up brings nothing in; Export goes on.
#[test]
fn import_takes_another_open_workspaces_settings_but_nothing_in_show_mode() {
    let mut s = settings(words::PAGE_AUDIO);
    s.click(words::IMPORT);
    assert!(s.menu_item(words::FROM_NONE).accesskit_node().is_disabled());
    s.key(NONE, Key::Escape);
    assert!(!s.shows(words::FROM_NONE));
    let call = s.h.state_mut().client.new_workspace();
    drop(call);
    s.until("the other", |s| s.h.state().windows().len() == 2);
    s.settle();
    let (other, name) = {
        let doc = &s.h.state().client.docs()[1];
        (doc.key, doc.name().to_owned())
    };
    let patch = {
        let app = s.h.state_mut();
        let mut patch = app.client.doc(other).unwrap().store.workspace().patches[0].clone();
        patch.name = "Balcony".to_owned();
        let property = openlab_core::PatchProperty::Name {
            value: patch.name.clone(),
        };
        let rename = Command::SetPatchProperty {
            id: patch.id,
            property,
        };
        app.client.edit_settings(other, rename, None);
        patch
    };
    s.settle();
    // The other's window, drawn inside this one here, lies over the button.
    s.h.get_by_label(words::IMPORT).click_accesskit();
    s.frame();
    s.frame();
    s.choose_in_menu(&[&words::from_workspace(&name)]);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    assert!(s.shows(&words::import_prompt(&words::quoted(&name))));
    let audio = words::group(Group::Audio);
    s.h.get_by_role_and_label(Role::CheckBox, audio)
        .click_accesskit();
    s.frame();
    s.frame();
    s.h.get_by_label(words::IMPORT_GO).click_accesskit();
    s.frame();
    s.settle();
    let patches = &s.store().workspace().patches;
    assert_eq!(patches.iter().map(|p| p.id).collect::<Vec<_>>(), [patch.id]);
    assert_eq!(patches[0].name, "Balcony");

    s.h.state_mut().client.close(other, true);
    s.until("one window", |s| s.h.state().windows().len() == 1);
    import(&mut s, words::FROM_DEFAULTS);
    tick(&mut s, Group::General);
    let key = s.window().key;
    let on = Request::SetShowMode { on: true };
    drop(s.h.state_mut().client.request(key, on));
    s.until("Show Mode", |s| s.store().document.show_mode);
    let before = s.store().workspace().clone();
    s.click(words::IMPORT_GO);
    s.settle();
    assert_eq!(said(&s), words::IMPORT_SHOW_MODE);
    assert_eq!(s.store().workspace(), &before);
    s.click(words::IMPORT);
    assert_eq!(said(&s), words::IMPORT_SHOW_MODE);
    assert!(!s.shows(words::FROM_FILE));
    exported(&mut s, "show");
    assert_eq!(said(&s), "");
}

/// An export holds where the patches play whatever page is shown, and the file's order of the
/// patches is the workspace's again after an import, those a cue names kept after them and said,
/// a Fade's target too. A device this computer lacks stays with its patch, and that is said.
#[test]
fn an_import_keeps_what_cues_name_and_says_what_it_could_not_place() {
    let mut s = settings(strings::PAGE_GENERAL);
    let first = s.store().workspace().patches[0].clone();
    let added = |s: &mut Screen, n: u128, name: &str| {
        let mut patch = first.clone();
        patch.id = openlab_core::PatchId(uuid::Uuid::from_u128(n));
        patch.name = name.to_owned();
        let index = s.store().workspace().patches.len();
        let id = patch.id;
        s.edit(Command::AddPatch { index, patch });
        id
    };
    let second = added(&mut s, 0x200, "Second");
    let file = exported(&mut s, "two");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mapping = &mut json["patch_mappings"][first.id.0.to_string()];
    assert!(
        mapping.is_object(),
        "where it plays is in the file: {mapping}"
    );
    *mapping = serde_json::json!({ "device": "Not Here", "channels": [0, 1] });
    std::fs::write(&file, json.to_string()).unwrap();

    s.edit(Command::MovePatch {
        id: second,
        index: 0,
    });
    let named = added(&mut s, 0x300, "A Fade's");
    added(&mut s, 0x400, "Nobody's");
    s.menu(strings::menu::CUES, strings::kind("fade"));
    let fade = s.store().workspace().cues().next().unwrap().clone();
    let mut kind = fade.kind.clone();
    let CueKind::Fade { target_patch, .. } = &mut kind else {
        panic!("not a Fade: {kind:?}");
    };
    *target_patch = Some(named);
    s.edit(Command::SetCueProperty {
        id: fade.id,
        property: CueProperty::Kind { value: kind },
    });
    let before = s.store().workspace().patches.clone();
    offered(&mut s, file);
    tick(&mut s, Group::Audio);
    s.click(words::IMPORT_GO);
    s.until("what was kept", |s| !said(s).is_empty());
    let ids: Vec<_> = s.store().workspace().patches.iter().map(|p| p.id).collect();
    assert_eq!(ids, [first.id, second, named]);
    let line = format!("{} {}", words::kept_patches(1), words::devices_away(1));
    assert_eq!(said(&s), line);
    assert_eq!(first_patch(&mut s).mapping.unwrap().device, "Not Here");
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(s.store().workspace().patches, before);
}

/// An import the engine refuses changes nothing: the reason stays at the window's foot, and where
/// the patches play on this computer is as it was.
#[test]
fn a_refused_import_leaves_the_devices_as_they_were_and_says_why() {
    let mut s = settings(words::PAGE_AUDIO);
    let was = first_patch(&mut s).mapping;
    let file = exported(&mut s, "refused");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    // The OSC dictionary's own address is the engine's to refuse.
    json["settings"]["osc_controls"] = serde_json::json!({ "go": "/go" });
    for (_, mapping) in json["patch_mappings"].as_object_mut().unwrap() {
        *mapping = serde_json::json!({ "device": "Not Here", "channels": [0, 1] });
    }
    std::fs::write(&file, json.to_string()).unwrap();
    offered(&mut s, file);
    s.key(NONE, Key::A);
    s.key(NONE, Key::Enter);
    s.until("the refusal", |s| !said(s).is_empty());
    s.settle();
    assert_ne!(said(&s), "", "it stays");
    assert_eq!(first_patch(&mut s).mapping, was);
}

/// An OSC number in a file's template that no float argument holds is refused as it is in an edit, and
/// the engine is still there after it.
#[test]
fn an_import_whose_template_has_an_osc_number_too_large_is_refused() {
    let mut s = settings(words::PAGE_AUDIO);
    let workspace = s.store().workspace();
    let patch = workspace.network_patches.first().map(|p| p.id);
    let mut cue = openlab_app::cues::new_cue("network", workspace, patch).unwrap();
    cue.number = None;
    if let CueKind::Network { args, .. } = &mut cue.kind {
        *args = vec![openlab_core::OscArg::Float { value: 1.5 }];
    }
    s.edit(Command::SetCueTemplate {
        kind: "network".into(),
        template: Some(Box::new(cue)),
    });
    let file = exported(&mut s, "too large");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let args = &mut json["settings"]["cue_templates"]["network"]["kind"]["args"];
    assert_eq!(args[0]["value"], 1.5);
    args[0]["value"] = 1e39.into();
    std::fs::write(&file, json.to_string()).unwrap();
    let was = s.store().workspace().clone();
    offered(&mut s, file);
    tick(&mut s, Group::Templates);
    s.key(NONE, Key::Enter);
    s.until("the refusal", |s| !said(s).is_empty());
    assert_eq!(s.store().workspace(), &was);
    let cues = was.cues().count();
    s.menu(strings::menu::CUES, strings::kind("memo"));
    s.until("a cue", |s| {
        s.store().workspace().cues().count() == cues + 1
    });
}

/// Two actions that trade their OSC addresses in the file trade them here.
#[test]
fn an_import_trades_two_actions_osc_addresses() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    let set = |s: &mut Screen, action, address: Option<&str>| {
        s.edit(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::OscControl {
                action,
                address: address.map(str::to_owned),
            },
        });
    };
    let (go, panic) = (OscControlAction::Go, OscControlAction::PanicAll);
    set(&mut s, go, Some("/one"));
    set(&mut s, panic, Some("/two"));
    let file = exported(&mut s, "traded");
    set(&mut s, go, None);
    set(&mut s, panic, Some("/one"));
    set(&mut s, go, Some("/two"));
    offered(&mut s, file);
    tick(&mut s, Group::OscControls);
    s.click(words::IMPORT_GO);
    s.settle();
    assert_eq!(said(&s), "");
    let controls = &s.store().workspace().settings.osc_controls;
    assert_eq!(
        (controls.get(go), controls.get(panic)),
        (Some("/one"), Some("/two"))
    );
}

/// A settings file from before a key existed still brings its keys in: the missing one gets its
/// default, or none where the file gives that key to another action.
#[test]
fn an_older_settings_file_without_the_audition_keys_still_brings_its_keys() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    let file: PathBuf = s.dir.path().join("older.openlabsettings");
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| file.is_file());
    let text = std::fs::read_to_string(&file).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let keys = json["settings"]["hotkeys"].as_object_mut().unwrap();
    let preview = keys.remove("audition_preview").unwrap();
    let go = keys.remove("audition_go").unwrap();
    keys.insert("pause_all".into(), preview);
    std::fs::write(&file, json.to_string()).unwrap();
    s.picks.borrow_mut().push_back(file);
    import(&mut s, words::FROM_FILE);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    s.click(words::group(Group::Keys));
    s.click(words::IMPORT_GO);
    s.settle();
    let keys = s.store().workspace().settings.hotkeys.clone();
    let default = openlab_core::TransportHotkeys::default();
    assert_eq!(keys.pause_all, default.audition_preview);
    assert_eq!(keys.audition_preview, None);
    assert_eq!(serde_json::to_value(keys.audition_go).unwrap(), go);
}

/// The Audition page goes to a settings file and comes back as one step, its defaults too. A row
/// that names a patch the workspace does not have goes nowhere, never to the show's output, and the
/// window says so; with the Audio group ticked the patch comes along and the row keeps it.
#[test]
fn audition_outputs_come_from_a_file_and_one_whose_patch_is_not_here_goes_nowhere() {
    use openlab_core::{AuditionOutput, AuditionOutputs, AuditionRow, AuditionVideo};
    let mut s = settings(words::PAGE_AUDIO);
    let row = |row| Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Audition { row },
    };
    let mut far = s.store().workspace().patches[0].clone();
    far.id = openlab_core::PatchId(uuid::Uuid::from_u128(0xFA2));
    far.name = "Phones".into();
    let chosen = AuditionOutput::Patch(far.id);
    s.edit(Command::AddPatch {
        index: 1,
        patch: far.clone(),
    });
    s.edit(row(AuditionRow::Audio { value: chosen }));
    s.edit(row(AuditionRow::Video {
        value: AuditionVideo::None,
    }));
    let exported = s.store().workspace().settings.audition;
    let file = self::exported(&mut s, "audition");

    s.edit(Command::RemovePatch {
        id: far.id,
        even_if_used: false,
    });
    let network = AuditionOutput::Unchanged;
    s.edit(row(AuditionRow::Network { value: network }));
    let audition = |s: &Screen| s.store().workspace().settings.audition;
    let before = audition(&s);
    let import = |s: &mut Screen, groups: &[Group]| {
        offered(s, file.clone());
        for group in groups {
            // The last of them are below the rows in view.
            let name = words::group(*group);
            (s.h.get_by_role_and_label(Role::CheckBox, name)).scroll_to_me();
            s.settle();
            tick(s, *group);
        }
        s.click(words::IMPORT_GO);
        s.settle();
    };
    import(&mut s, &[Group::Audition]);
    let silent = AuditionOutputs {
        audio: AuditionOutput::None,
        ..exported
    };
    assert_eq!(audition(&s), silent);
    assert_eq!(said(&s), words::auditions_silenced(1));
    s.key(CTRL, Key::Z);
    assert_eq!(audition(&s), before, "one step");

    import(&mut s, &[Group::Audio, Group::Audition]);
    assert_eq!(audition(&s), exported);
    assert!(s.store().workspace().patches.iter().any(|p| p.id == far.id));

    // The app's defaults have the page too.
    self::import(&mut s, words::FROM_DEFAULTS);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    let name = words::group(Group::Audition);
    (s.h.get_by_role_and_label(Role::CheckBox, name)).scroll_to_me();
    s.settle();
    tick(&mut s, Group::Audition);
    s.click(words::IMPORT_GO);
    s.settle();
    assert_eq!(audition(&s), AuditionOutputs::default());
}

/// Both controls pages have a row for each audition action, beside the action it is like.
#[test]
fn the_controls_pages_have_the_audition_rows() {
    for page in [words::PAGE_OSC_CONTROLS, words::PAGE_MIDI_CONTROLS] {
        let s = settings(page);
        assert!(s.shows(OscControlAction::PreviewSelected.words()), "{page}");
        for action in [
            OscControlAction::AuditionGo,
            OscControlAction::AuditionPreview,
        ] {
            assert!(s.shows(action.words()), "{page}");
        }
    }
}

/// Ctrl+N adds a MIDI patch; its row let go with Alt held leaves it and puts a copy there, with a
/// name of its own; spaces round a name are not kept; and what was said of a patch goes when the
/// patches change (MidiSettingsPane.swift:158-163, 432-447, 383, 251).
#[test]
fn midi_patches_are_added_by_a_key_and_copied_with_alt() {
    let mut s = settings_after_plug(&[("Out A", true)], words::PAGE_MIDI_OUTPUTS);
    s.key(CTRL, Key::N);
    s.key(CTRL, Key::N);
    let out = Some("Out A".to_owned());
    let all = |names: &[&str]| -> Vec<_> {
        (names.iter().map(|n| ((*n).to_owned(), out.clone()))).collect()
    };
    assert_eq!(midi_patches(&s), all(&["Out A", "Out A 2"]));
    assert_eq!(s.h.state().windows().len(), 1, "no new workspace");
    let grips: Vec<_> = (s.h.query_all_by_label(words::MIDI_GRIP))
        .map(|n| n.rect().center())
        .collect();
    s.h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    s.drag(grips[1], grips[0] - egui::vec2(0.0, 8.0));
    s.h.event(egui::Event::ModifiersChanged(NONE));
    assert_eq!(midi_patches(&s), all(&["Out A 2 copy", "Out A", "Out A 2"]));
    typed(&mut s, "Name 1", "  Desk  ");
    assert_eq!(midi_patches(&s), all(&["Desk", "Out A", "Out A 2"]));

    let used = s.store().workspace().midi_patches[0].id;
    s.menu(strings::menu::CUES, strings::kind("midi"));
    let midi = s.store().workspace().cues().next().unwrap().id;
    s.edit(Command::SetCueProperty {
        id: midi,
        property: CueProperty::Kind {
            value: CueKind::Midi {
                patch: Some(used),
                message: Box::default(),
            },
        },
    });
    click_nth(&mut s, words::REMOVE, 0);
    assert!(
        said(&s).starts_with("Desk cannot be removed"),
        "{}",
        said(&s)
    );
    s.edit(Command::MoveMidiPatch { id: used, index: 2 });
    assert_eq!(said(&s), "");
}

/// The Audio group brings a patch the workspace already has the effects and pairs of its cue
/// outputs and device outputs with their levels, and takes away what the file does not list.
#[test]
fn an_import_into_an_existing_patch_brings_its_effects() {
    let mut s = settings(words::PAGE_AUDIO);
    put_chains(&mut s, 0, 1, -6.0, &chain(1));
    let patches = |s: &Screen| s.store().workspace().patches.clone();
    let exported = patches(&s);
    let file: PathBuf = s.dir.path().join("effects.openlabsettings");
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| file.is_file());

    put_chains(&mut s, 0, 0, -3.0, &chain(2));
    assert_ne!(patches(&s), exported);
    s.picks.borrow_mut().push_back(file);
    import(&mut s, words::FROM_FILE);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    tick(&mut s, Group::Audio);
    s.click(words::IMPORT_GO);
    s.settle();
    assert_eq!(patches(&s), exported);
}

#[test]
fn preferences_show_what_the_engine_keeps_and_change_it() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the values", |s| {
        s.shows(words::AUTOSAVE_AFTER) && !s.shows(words::ASKING)
    });
    let autosave = |s: &Screen| {
        (s.h.state().preferences.state.machine)
            .as_ref()
            .and_then(|m| m.values)
            .map(|v| v.0)
    };
    // The window is as high as its rows.
    let last = s.h.get_by_label(words::LOG_LEVEL_NOTE).rect().bottom();
    let first = s.h.get_by_role_and_label(Role::ComboBox, words::AT_LAUNCH);
    let height = Tool::Preferences.spec().size.y;
    assert!(
        last - first.rect().top() + 52.0 < height,
        "{last} of {height}"
    );
    typed(&mut s, words::AUTOSAVE_AFTER, "45");
    s.until("the new value", |s| autosave(s) == Some(45));
    // Out of range: said, and not sent.
    typed(&mut s, words::AUTOSAVE_AFTER, "2");
    assert!(s.shows(&words::out_of_range(5.0, 600.0)));
    assert_eq!(autosave(&s), Some(45));

    // The Audio tab: the clock device and each device's buffer size.
    let tab =
        s.h.query_all_by_label(words::PREFS_AUDIO)
            .find(|n| n.accesskit_node().role() == Role::Tab)
            .unwrap()
            .rect()
            .center();
    s.click_at(tab, NONE);
    s.until("the devices", |s| {
        s.shows(words::OUTPUT_DEVICE) && s.shows(words::BUFFER_NOTE)
    });
    assert!(s.shows(words::CLOCK_DEVICE));
}

#[test]
fn a_groups_template_takes_its_mode_and_triggers_from_their_tabs() {
    use openlab_app::ui::inspector::Tab;
    let mut s = settings(words::PAGE_TEMPLATES);
    let tab = |s: &mut Screen, tab: Tab| {
        let at =
            s.h.query_all_by_role_and_label(Role::Tab, strings::tab(tab))
                .map(|n| n.rect().center())
                .next_back()
                .unwrap();
        s.click_at(at, NONE);
        s.settle();
    };
    let template = |s: &Screen| {
        s.store()
            .workspace()
            .settings
            .cue_templates
            .get("group")
            .cloned()
    };
    // The Group's template has Basics, Triggers and Mode, as the inspector of a group.
    tab(&mut s, Tab::Mode);
    let enter = strings::group_mode(openlab_core::GroupMode::StartFirstAndEnter).0;
    s.click(enter);
    s.settle();
    let made = template(&s).expect("its first edit stores the template");
    assert!(matches!(
        made.kind,
        CueKind::Group {
            mode: openlab_core::GroupMode::StartFirstAndEnter,
            ..
        }
    ));

    // A playlist's template has the Playlist tab, and keeps its crossfade.
    s.click(
        strings::group_mode(openlab_core::GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        })
        .0,
    );
    s.settle();
    tab(&mut s, Tab::Playlist);
    s.click(strings::CROSSFADE);
    s.settle();
    let made = template(&s).expect("the template");
    assert!(matches!(made.kind, CueKind::Group { crossfade, .. } if crossfade.on));
    tab(&mut s, Tab::Mode);
    s.click(enter);
    s.settle();

    tab(&mut s, Tab::Triggers);
    s.click(strings::FADE_OTHERS);
    s.settle();
    typed(&mut s, strings::FADE_OTHERS_TIME, "4");
    let made = template(&s).unwrap();
    assert!(made.fade_and_stop_others.enabled);
    assert_eq!(made.fade_and_stop_others.duration, 4.0);

    // A new Group starts from it.
    s.click(words::DONE);
    s.settle();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("group"));
    s.until("the cue", |s| {
        !s.store().workspace().cue_lists[0].cues.is_empty()
    });
    let cue = s.store().workspace().cue_lists[0].cues[0].clone();
    assert_eq!(cue.fade_and_stop_others.duration, 4.0);
    assert!(matches!(
        cue.kind,
        CueKind::Group {
            mode: openlab_core::GroupMode::StartFirstAndEnter,
            ..
        }
    ));
}

/// A type's template keeps no hotkey (a new cue starts without one): on its Triggers tab the
/// hotkey's tick and field are off, and a press there waits for no key.
#[test]
fn a_templates_hotkey_cannot_be_set() {
    use openlab_app::ui::inspector::Tab;
    let mut s = settings(words::PAGE_TEMPLATES);
    let at =
        s.h.query_all_by_role_and_label(Role::Tab, strings::tab(Tab::Triggers))
            .map(|n| n.rect().center())
            .next_back()
            .unwrap();
    s.click_at(at, NONE);
    s.settle();
    let field = s.h.get_by_role_and_label(Role::Button, strings::HOTKEY_SET);
    assert!(field.accesskit_node().is_disabled());
    let at = field.rect().center();
    s.click_at(at, NONE);
    s.settle();
    assert!(!s.shows(strings::HOTKEY_PRESS), "no key is waited for");
    let tick =
        s.h.get_by_role_and_label(Role::CheckBox, strings::HOTKEY_ON);
    assert!(tick.accesskit_node().is_disabled());
}

#[test]
fn the_open_cue_box_is_ticked_first_then_takes_a_number_and_unticking_keeps_the_cue() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.key(CTRL, Key::Comma);
    s.settle();
    let open = |s: &Screen| {
        let set = &s.store().workspace().settings;
        (set.open_cue_on, set.open_cue)
    };
    let field_on = |s: &Screen| {
        !s.h.get_by_role_and_label(Role::TextInput, words::OPEN_CUE_NUMBER)
            .accesskit_node()
            .is_disabled()
    };
    let tick = |s: &mut Screen| {
        let at =
            s.h.get_by_role_and_label(Role::CheckBox, words::OPEN_CUE_NUMBER)
                .rect()
                .center();
        s.click_at(at, NONE);
        s.settle();
    };
    // Nothing named yet: the box can be ticked, the number field waits shut.
    assert!(!field_on(&s));
    tick(&mut s);
    // The tick opens the field with the keys in it, and stores nothing yet.
    assert!(field_on(&s));
    assert_eq!(open(&s), (false, None));
    s.type_text("1");
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(open(&s), (true, Some(cue_id(1))));
    // Unticked, the cue is kept and the field shut; ticked again, that cue runs again.
    tick(&mut s);
    assert_eq!(open(&s), (false, Some(cue_id(1))));
    assert!(!field_on(&s));
    tick(&mut s);
    assert_eq!(open(&s), (true, Some(cue_id(1))));

    // The close cue's box ticked and left with no number given: not kept, and said so.
    let at =
        s.h.get_by_role_and_label(Role::CheckBox, words::CLOSE_CUE_NUMBER)
            .rect()
            .center();
    s.click_at(at, NONE);
    s.settle();
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(s.shows(words::START_CUE_EMPTY));
    assert!(!s.store().workspace().settings.close_cue_on);

    // The open cue deleted: the box says so until it is back.
    assert!(!s.shows(words::START_CUE_GONE));
    s.edit(Command::RemoveCue { id: cue_id(1) });
    assert!(s.shows(words::START_CUE_GONE));
}

/// A workspace whose open cue is cue 1 (a wait), saved and closed: the launcher is back.
fn saved_with_open_cue(s: &mut Screen, file: &std::path::Path) {
    s.add_waits(&[30.0]);
    saved_with_open_cue_1(s, file);
}

/// [`saved_with_open_cue`], cue 1 being there already.
fn saved_with_open_cue_1(s: &mut Screen, file: &std::path::Path) {
    let key = s.window().key;
    let setting = openlab_core::WorkspaceSetting::OpenCue {
        on: true,
        cue: Some(cue_id(1)),
    };
    let set = Command::SetWorkspaceSetting { setting };
    s.h.state_mut().client.edit(key, set, None);
    s.settle();
    s.picks.borrow_mut().push_back(file.to_owned());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| s.h.state().windows().is_empty());
}

fn open_cue_state(s: &Screen) -> WireCueState {
    s.store().state(cue_id(1)).state
}

/// Closes the workspace, stopping its cues if asked.
fn close_playing(s: &mut Screen) {
    s.key(CTRL, Key::W);
    if s.shows(strings::STOP_AND_CLOSE) {
        s.click(strings::STOP_AND_CLOSE);
    }
    s.until("the launcher", |s| s.h.state().windows().is_empty());
}

#[test]
fn a_workspaces_open_cue_starts_as_it_opens_unless_ctrl_and_alt_are_held() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("open cue.openlab");
    saved_with_open_cue(&mut s, &file);

    s.open_recent("open cue");
    s.until("the open cue plays", |s| {
        !s.h.state().windows().is_empty() && open_cue_state(s) == WireCueState::Running
    });
    close_playing(&mut s);

    // Ctrl and Alt held as it is opened: the cue stays, and the footer says why.
    let held = Modifiers {
        ctrl: true,
        alt: true,
        ..Modifiers::NONE
    };
    s.h.event(egui::Event::ModifiersChanged(held));
    s.frame();
    s.hand_over(vec![file]);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    s.h.event(egui::Event::ModifiersChanged(NONE));
    s.until("the notice", |s| {
        notices(s).contains(&strings::open_cue_skipped("1"))
    });
    s.settle();
    assert_eq!(open_cue_state(&s), WireCueState::Idle);
}

/// What the system is asked for, as the app asks it: whether the keys are held, and the app not slowed down.
fn asked(s: &Screen) -> (bool, bool) {
    let asked = s.h.state().hold.asked();
    (asked.keys, asked.awake)
}

fn show_mode(s: &mut Screen, on: bool) {
    let key = s.window().key;
    let client = &mut s.h.state_mut().client;
    client.tell(key, Request::SetShowMode { on });
    s.until("the mode", |s| s.store().document.show_mode == on);
    s.settle();
}

/// Show Mode -> the Preferences tick is on and the keys are held. Unticked: let go at once, the app still not
/// slowed down, and kept so for the next start. Ticked again: held at once. Edit Mode: nothing is asked.
#[test]
fn the_tick_in_preferences() {
    let mut s = Screen::workspace();
    assert_eq!(asked(&s), (false, false));
    show_mode(&mut s, true);
    assert_eq!(asked(&s), (true, true));
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the window", |s| s.shows(words::HOLD_KEYS));
    s.click(words::HOLD_KEYS);
    assert_eq!(asked(&s), (false, true));
    assert!(!openlab_app::prefs::Prefs::load(s.dir.path()).hold_keys());
    s.click(words::HOLD_KEYS);
    assert_eq!(asked(&s), (true, true));
    assert!(openlab_app::prefs::Prefs::load(s.dir.path()).hold_keys());
    show_mode(&mut s, false);
    assert_eq!(asked(&s), (false, false));
}

/// The system refuses both: Show Mode is entered all the same, and each refusal is said in the footer, once
/// however often Show Mode comes on.
#[test]
fn a_refused_hold_is_said_once_and_show_mode_comes_on_all_the_same() {
    use openlab_app::ui::show_hold::Hold;
    use std::io::Error;
    let mut s = Screen::workspace();
    s.h.state_mut().hold = Hold::with(
        Box::new(|_, _| Err(Error::other("no hook"))),
        Box::new(|_| Err(Error::other("no pace"))),
    );
    for _ in 0..2 {
        show_mode(&mut s, true);
        show_mode(&mut s, false);
    }
    show_mode(&mut s, true);
    let said = |why: String| notices(&s).iter().filter(|n| **n == why).count();
    assert_eq!(said(strings::keys_not_held(&"no hook")), 1);
    assert_eq!(said(strings::may_be_slowed(&"no pace")), 1);
}

#[test]
fn asked_first_the_open_cue_runs_only_when_run_is_chosen() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the window", |s| s.shows(words::ASK_OPEN_CUE));
    s.click(words::ASK_OPEN_CUE);
    assert!(openlab_app::prefs::Prefs::load(s.dir.path()).ask_open_cue());
    s.h.state_mut().preferences.open = false;
    s.frame();
    let file = s.dir.path().join("asked.openlab");
    saved_with_open_cue(&mut s, &file);

    s.open_recent("asked");
    let title = strings::open_cue_title("1", "asked");
    s.until("the question", |s| s.shows(&title));
    // Don't Run is the default: Return starts nothing.
    s.key(NONE, Key::Enter);
    assert!(!s.shows(&title));
    assert_eq!(open_cue_state(&s), WireCueState::Idle);
    close_playing(&mut s);

    s.open_recent("asked");
    s.until("the question", |s| s.shows(&title));
    s.click(strings::OPEN_CUE_RUN);
    s.until("the open cue plays", |s| {
        open_cue_state(s) == WireCueState::Running
    });
}

#[test]
fn a_disarmed_open_cue_is_not_started_and_the_footer_says_so() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("disarmed.openlab");
    s.add_waits(&[30.0]);
    let key = s.window().key;
    let disarm = CueProperty::Armed { value: false };
    let disarm = Command::SetCueProperty {
        id: cue_id(1),
        property: disarm,
    };
    s.h.state_mut().client.edit(key, disarm, None);
    s.settle();
    // Cue 1 now is the disarmed one; the second wait made by the helper is cue 2.
    saved_with_open_cue(&mut s, &file);
    s.open_recent("disarmed");
    s.until("the notice", |s| {
        !s.h.state().windows().is_empty() && notices(s).contains(&strings::open_cue_disarmed("1"))
    });
    assert_eq!(open_cue_state(&s), WireCueState::Idle);
}

/// A workspace whose close cue is cue 2, a wait `close` seconds long after a 30-second one;
/// returns its name.
fn with_close_cue(s: &mut Screen, close: f64) -> String {
    s.add_waits(&[30.0, close]);
    let key = s.window().key;
    let setting = openlab_core::WorkspaceSetting::CloseCue {
        on: true,
        cue: Some(cue_id(2)),
    };
    let set = Command::SetWorkspaceSetting { setting };
    s.h.state_mut().client.edit(key, set, None);
    s.settle();
    s.h.state().client.doc(key).unwrap().name().to_owned()
}

#[test]
fn closing_a_workspace_with_a_close_cue_asks_first_and_runs_it_only_once_nothing_can_cancel() {
    let mut s = Screen::workspace();
    let name = with_close_cue(&mut s, 1.0);
    let state = |s: &Screen, n| s.store().state(cue_id(n)).state;
    s.key(NONE, Key::Space);
    s.until("cue 1 plays", |s| state(s, 1) == WireCueState::Running);
    let title = strings::close_cue_title("2", &name);
    // The question says cues play, and stands in for the playing confirmation.
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(&title));
    let said = format!("{} {}", strings::CLOSE_CUE_TEXT, strings::CLOSE_CUE_PLAYING);
    assert!(s.shows(&said));
    assert!(!s.shows(strings::STOP_AND_CLOSE));
    // Cancel keeps the workspace and starts nothing.
    s.click(strings::CANCEL);
    s.settle();
    assert!(!s.shows(&title));
    assert_eq!(s.h.state().windows().len(), 1);
    assert_eq!(state(&s, 2), WireCueState::Idle);
    assert_eq!(state(&s, 1), WireCueState::Running);
    // Don't Run, then Cancel at the save question: still open, the cue never started.
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(&title));
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::CANCEL);
    s.settle();
    assert_eq!(s.h.state().windows().len(), 1);
    assert_eq!(state(&s, 2), WireCueState::Idle);
    // Run Cue: not before the save question is answered, then it plays and the workspace
    // stays until it has ended.
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(&title));
    s.click(strings::CLOSE_CUE_RUN);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    assert_eq!(state(&s, 2), WireCueState::Idle);
    s.click(strings::DONT_SAVE);
    s.until("the close cue plays", |s| {
        state(s, 2) == WireCueState::Running
    });
    assert_eq!(s.h.state().windows().len(), 1);
    s.advance(1.5);
    s.until("the workspace closes", |s| s.h.state().windows().is_empty());
}

/// A close cue that runs on is waited for a while, not for ever.
#[test]
fn a_close_cue_that_runs_on_does_not_hold_the_close_up() {
    let mut s = Screen::workspace();
    let name = with_close_cue(&mut s, 60.0);
    s.key(CTRL, Key::W);
    s.until("the question", |s| {
        s.shows(&strings::close_cue_title("2", &name))
    });
    // Nothing plays: the question does not say so.
    assert!(s.shows(strings::CLOSE_CUE_TEXT));
    s.key(NONE, Key::Enter);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::DONT_SAVE);
    s.until("the close cue plays", |s| {
        s.store().state(cue_id(2)).state == WireCueState::Running
    });
    let now = s.h.ctx.input(|i| i.time);
    s.h.input_mut().time = Some(now + 4.0);
    s.frame();
    s.settle();
    assert_eq!(s.h.state().windows().len(), 1);
    s.h.input_mut().time = Some(now + 5.5);
    s.until("the workspace closes", |s| s.h.state().windows().is_empty());
}

/// Where the second workspace's cue ids start: the harness draws both windows in one, where
/// the same cue in both would give two inspector fields one id.
const B: u128 = 100;

/// A second workspace (Ctrl+N) holding Wait cues `lengths` seconds long (ids from [`B`]), its
/// close cue the last; its key and name.
fn second_with_close_cue(s: &mut Screen, lengths: &[f64]) -> (DocKey, String) {
    s.key(CTRL, Key::N);
    s.until("the second workspace", |s| s.h.state().windows().len() == 2);
    let (key, list) = {
        let window = &s.h.state().windows()[1];
        (window.key, window.list)
    };
    let mut commands: Vec<Command> = lengths
        .iter()
        .enumerate()
        .map(|(i, length)| Command::AddCue {
            at: Position {
                list,
                parent: None,
                index: i,
            },
            cue: common::cue(B + i as u128 + 1, CueKind::Wait { duration: *length }),
            auto_number: true,
        })
        .collect();
    let setting = openlab_core::WorkspaceSetting::CloseCue {
        on: true,
        cue: Some(cue_id(B + lengths.len() as u128)),
    };
    commands.push(Command::SetWorkspaceSetting { setting });
    let client = &mut s.h.state_mut().client;
    client.edit(key, Command::Transaction { commands }, None);
    s.settle();
    (key, s.h.state().client.doc(key).unwrap().name().to_owned())
}

/// Saves workspace `key` as `<name>.openlab` in the test's folder: named, and nothing unsaved.
fn saved_as(s: &mut Screen, key: DocKey, name: &str) {
    let path = s.dir.path().join(format!("{name}.openlab"));
    let path = path.to_str().unwrap().to_owned();
    let call =
        s.h.state_mut()
            .client
            .request(key, Request::SaveAs { path });
    let mut answered = None;
    s.until("it is saved", |_| {
        answered = answered.take().or_else(|| call.take());
        answered.is_some()
    });
    assert!(answered.unwrap().is_ok());
    s.until("it is named", |s| {
        s.h.state().client.doc(key).unwrap().name() == name
    });
}

fn state_in(s: &Screen, key: DocKey, n: u128) -> WireCueState {
    let store = &s.h.state().client.doc(key).unwrap().store;
    store.state(cue_id(n)).state
}

/// The notices of workspace `key`; none while it has no window (a close that ended it).
fn notices_of(s: &Screen, key: DocKey) -> Vec<String> {
    let Some(doc) = s.h.state().client.doc(key) else {
        return Vec::new();
    };
    doc.notices.iter().cloned().collect()
}

/// The engine closes a workspace while the operator is being asked about closing it (an engine
/// that restarted and could not take it up again): its question goes with its window, and Close
/// and Quit work as before for the workspaces after it.
#[test]
fn a_workspace_the_engine_closes_while_its_close_question_is_up_leaves_close_and_quit_working() {
    let mut s = Screen::workspace();
    let name = with_close_cue(&mut s, 1.0);
    let key = s.window().key;
    s.key(CTRL, Key::W);
    s.until("the question", |s| {
        s.shows(&strings::close_cue_title("2", &name))
    });
    let _closed = s.h.state_mut().client.close(key, true);
    s.until("the engine has closed it", |s| {
        s.h.state().windows().is_empty()
    });
    s.click(strings::LAUNCH_NEW);
    s.until("a new workspace", |s| s.h.state().windows().len() == 1);
    s.key(CTRL, Key::W);
    s.until("it closes", |s| s.h.state().windows().is_empty());

    // The same while it is asked whether its playing cues may be stopped.
    s.click(strings::LAUNCH_NEW);
    s.until("a new workspace", |s| s.h.state().windows().len() == 1);
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.until("it plays", |s| s.store().is_playing());
    s.key(CTRL, Key::W);
    assert!(s.shows(strings::CLOSE_PLAYING));
    let key = s.window().key;
    let _closed = s.h.state_mut().client.close(key, true);
    s.until("the engine has closed it", |s| {
        s.h.state().windows().is_empty()
    });
    s.click(strings::LAUNCH_NEW);
    s.until("a new workspace", |s| s.h.state().windows().len() == 1);
    s.key(CTRL, Key::Q);
    s.until("the app has ended", |s| s.h.state().has_ended());
}

/// A save asked for at the close while another file dialog is still up cannot ask where: the
/// close ends rather than waiting for a dialog that never comes, and the next Close asks again.
#[test]
fn a_close_whose_save_cannot_ask_where_ends_and_the_next_close_asks_again() {
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    // An Open dialog the operator has not answered.
    s.picks.borrow_mut().push_back(PathBuf::new());
    s.key(CTRL, Key::O);
    s.key(CTRL, Key::W);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::SAVE);
    s.settle();
    assert_eq!(s.h.state().windows().len(), 1);
    s.key(CTRL, Key::W);
    s.until("asked again", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::DONT_SAVE);
    s.until("it closes", |s| s.h.state().windows().is_empty());
}

/// Quit asks about each workspace's close cue in turn; Cancel on the second keeps both and
/// starts nothing. Asked again, only the cue chosen runs.
#[test]
fn quitting_asks_about_each_close_cue_in_turn_and_cancel_on_the_second_starts_nothing() {
    let mut s = Screen::workspace();
    with_close_cue(&mut s, 1.0);
    let a = s.window().key;
    saved_as(&mut s, a, "alpha");
    let (b, _) = second_with_close_cue(&mut s, &[30.0, 1.0]);
    saved_as(&mut s, b, "beta");
    let (a_title, b_title) = (
        strings::close_cue_title("2", "alpha"),
        strings::close_cue_title("2", "beta"),
    );
    s.key(CTRL, Key::Q);
    s.until("the first question", |s| s.shows(&a_title));
    assert!(!s.shows(&b_title));
    s.click(strings::CLOSE_CUE_RUN);
    s.until("the second question", |s| s.shows(&b_title));
    s.click(strings::CANCEL);
    s.settle();
    assert!(!s.h.state().has_ended());
    assert_eq!(s.h.state().windows().len(), 2);
    assert_eq!(state_in(&s, a, 2), WireCueState::Idle);
    assert_eq!(state_in(&s, b, B + 2), WireCueState::Idle);

    s.key(CTRL, Key::Q);
    s.until("the first question", |s| s.shows(&a_title));
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("the second question", |s| s.shows(&b_title));
    s.click(strings::CLOSE_CUE_RUN);
    s.until("the chosen close cue plays", |s| {
        state_in(s, b, B + 2) == WireCueState::Running
    });
    assert_eq!(state_in(&s, a, 2), WireCueState::Idle);
    assert!(!s.h.state().has_ended());
    // Waited for a while, then the app goes.
    let now = s.h.ctx.input(|i| i.time);
    s.h.input_mut().time = Some(now + 5.5);
    s.until("the app has ended", |s| s.h.state().has_ended());
}

/// Close All closes one workspace after another, as Close closes each: the first is asked about
/// and closed, and only then the second; Cancel there keeps it and starts nothing.
#[test]
fn close_all_closes_each_workspace_in_turn_and_cancel_keeps_the_rest() {
    let mut s = Screen::workspace();
    with_close_cue(&mut s, 1.0);
    let a = s.window().key;
    saved_as(&mut s, a, "alpha");
    let (b, _) = second_with_close_cue(&mut s, &[30.0, 1.0]);
    saved_as(&mut s, b, "beta");
    let b_title = strings::close_cue_title("2", "beta");
    let ctrl_alt = Modifiers { alt: true, ..CTRL };
    s.key(ctrl_alt, Key::W);
    s.until("the first question", |s| {
        s.shows(&strings::close_cue_title("2", "alpha"))
    });
    assert!(!s.shows(&b_title));
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("the second question", |s| s.shows(&b_title));
    s.until("the first is closed", |s| s.h.state().windows().len() == 1);
    s.click(strings::CANCEL);
    s.settle();
    assert_eq!(s.h.state().windows().len(), 1);
    assert_eq!(s.window().key, b);
    assert_eq!(state_in(&s, b, B + 2), WireCueState::Idle);
    assert!(!s.h.state().has_ended());
}

/// Close All asked for while a Close of one workspace asks about its close cue closes the other
/// too once that close is done, each asked about in turn.
#[test]
fn close_all_while_a_close_is_asked_about_closes_the_others_after_it() {
    let mut s = Screen::workspace();
    with_close_cue(&mut s, 1.0);
    let a = s.window().key;
    saved_as(&mut s, a, "alpha");
    let (b, _) = second_with_close_cue(&mut s, &[30.0, 1.0]);
    saved_as(&mut s, b, "beta");
    let a_title = strings::close_cue_title("2", "alpha");
    let b_title = strings::close_cue_title("2", "beta");
    s.key(CTRL, Key::W);
    s.until("a question", |s| s.shows(&a_title) || s.shows(&b_title));
    let (first, then, other) = if s.shows(&a_title) {
        (a_title, b_title, b)
    } else {
        (b_title, a_title, a)
    };
    s.key(Modifiers { alt: true, ..CTRL }, Key::W);
    s.settle();
    assert!(s.shows(&first));
    assert!(!s.shows(&then));
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("the other's question", |s| s.shows(&then));
    assert_eq!(s.window().key, other);
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("both closed", |s| s.h.state().windows().is_empty());
    assert!(!s.h.state().has_ended());
}

/// With one workspace asking about its close cue and another playing with none, Quit still asks
/// whether the playing cues may be stopped, Cancel first, and only then about the close cue.
#[test]
fn quitting_with_a_playing_workspace_that_has_no_close_cue_still_asks_to_stop_its_cues() {
    let mut s = Screen::workspace();
    let a_name = with_close_cue(&mut s, 1.0);
    s.key(CTRL, Key::N);
    s.until("the second workspace", |s| s.h.state().windows().len() == 2);
    let b = s.h.state().windows()[1].key;
    let list = s.h.state().windows()[1].list;
    let add = Command::AddCue {
        at: Position {
            list,
            parent: None,
            index: 0,
        },
        cue: common::cue(B + 1, CueKind::Wait { duration: 30.0 }),
        auto_number: true,
    };
    s.h.state_mut().client.edit(b, add, None);
    s.settle();
    let start = TransportAction::Start {
        cue: cue_id(B + 1),
        audition: false,
    };
    let _playing = s.h.state_mut().client.transport(b, start);
    s.until("it plays", |s| {
        state_in(s, b, B + 1) == WireCueState::Running
    });
    let a_title = strings::close_cue_title("2", &a_name);
    s.key(CTRL, Key::Q);
    s.until("the playing question", |s| s.shows(strings::QUIT_PLAYING));
    assert!(!s.shows(&a_title));
    // Cancel comes first, so Return answers nothing.
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(s.shows(strings::QUIT_PLAYING));
    s.click(strings::CANCEL);
    s.settle();
    assert!(!s.shows(strings::QUIT_PLAYING));
    assert_eq!(state_in(&s, b, B + 1), WireCueState::Running);
    s.key(CTRL, Key::Q);
    s.until("the playing question", |s| s.shows(strings::QUIT_PLAYING));
    s.click(strings::STOP_AND_CLOSE);
    s.until("the close cue question", |s| s.shows(&a_title));
    // The workspace asked about plays nothing: its question does not say so.
    assert!(!s.shows(strings::CLOSE_CUE_PLAYING));
}

/// A close cue that is gone, disarmed or broken is not offered; the footer says why, and the
/// close goes on to the save question.
#[test]
fn a_close_cue_that_is_gone_disarmed_or_broken_is_not_offered_and_the_footer_says_so() {
    let mut s = Screen::workspace();
    let name = with_close_cue(&mut s, 1.0);
    let key = s.window().key;
    let title = strings::close_cue_title("2", &name);
    let asked = |s: &mut Screen, said: &str| {
        s.key(CTRL, Key::W);
        s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
        assert!(!s.shows(&title));
        assert!(notices(s).iter().any(|n| n == said), "{:?}", notices(s));
        s.click(strings::CANCEL);
        s.settle();
    };
    let disarm = Command::SetCueProperty {
        id: cue_id(2),
        property: CueProperty::Armed { value: false },
    };
    s.h.state_mut().client.edit(key, disarm, None);
    s.settle();
    asked(&mut s, &strings::close_cue_disarmed("2"));

    let bad = s.dir.path().join("bad.wav");
    std::fs::write(&bad, b"this is no sound").unwrap();
    s.drop_files(&[bad]);
    s.until("it is broken", |s| s.shows("bad.wav, broken"));
    let broken = s.window().rows.all().iter().map(|r| r.cue);
    let broken = broken
        .clone()
        .find(|c| s.store().state(*c).state == WireCueState::Broken)
        .unwrap();
    let number = s.store().cue(broken).unwrap().number.clone().unwrap();
    let setting = openlab_core::WorkspaceSetting::CloseCue {
        on: true,
        cue: Some(broken),
    };
    let set = Command::SetWorkspaceSetting { setting };
    s.h.state_mut().client.edit(key, set, None);
    s.settle();
    asked(&mut s, &strings::close_cue_broken(&number));

    let remove = Command::RemoveCue { id: broken };
    s.h.state_mut().client.edit(key, remove, None);
    s.settle();
    asked(&mut s, strings::CLOSE_CUE_GONE);
}

/// Closing with a close cue whose start fails because the engine went: the failure is said in
/// the footer and by the alert, the window stays, and once a new engine has the workspace Close
/// asks again. `one_frame`: the refusal and the new engine's connection are taken in by one frame.
fn close_cue_start_fails_as_the_engine_restarts(one_frame: bool) {
    let mut s = Screen::workspace();
    with_close_cue(&mut s, 1.0);
    let key = s.window().key;
    saved_as(&mut s, key, "alpha");
    let title = strings::close_cue_title("2", "alpha");
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(&title));
    // Held, so the start waits there; then ended before it answers.
    let paused = s.pause_engine();
    s.click(strings::CLOSE_CUE_RUN);
    s.frame();
    use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch.clone()).end(info.pid);
    drop(paused);
    if one_frame {
        s.wait_unframed("a new engine is up", |_| {
            read_info(&launch.info_path()).is_ok_and(|i| i.pid != info.pid && !i.stopping)
        });
    }
    s.until("the failure is said", |s| {
        notices_of(s, key)
            .iter()
            .any(|n| n.starts_with("Close cue 2 could not be started"))
    });
    assert!(
        s.h.state().client.doc(key).is_some(),
        "the workspace is kept"
    );
    s.until("the alert", |s| s.shows(strings::NOT_CLOSED));
    s.click(strings::OK);
    assert_eq!(s.h.state().windows().len(), 1, "its window stays");
    s.until("a new engine has it", |s| {
        let client = &s.h.state().client;
        client.is_connected() && !client.is_reattaching() && client.is_bound(key)
    });
    s.key(CTRL, Key::W);
    s.until("asked again", |s| s.shows(&title));
    s.click(strings::CLOSE_CUE_SKIP);
    s.until("it closes", |s| s.h.state().windows().is_empty());
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_close_cue_whose_start_fails_is_said_and_close_still_works() {
    close_cue_start_fails_as_the_engine_restarts(false);
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_close_cue_whose_start_fails_as_the_engine_restarts_keeps_the_window_and_says_so() {
    close_cue_start_fails_as_the_engine_restarts(true);
}

/// Quit, Run Cue, and the engine goes before it answers: the quit goes on and the app ends, as the
/// Mac's does (AppController+Lifecycle.swift prepareToQuit), with no "not closed" alert.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_quit_whose_close_cue_fails_as_the_engine_restarts_still_quits() {
    let mut s = Screen::workspace();
    with_close_cue(&mut s, 1.0);
    let key = s.window().key;
    saved_as(&mut s, key, "alpha");
    let title = strings::close_cue_title("2", "alpha");
    s.key(CTRL, Key::Q);
    s.until("the question", |s| s.shows(&title));
    let paused = s.pause_engine();
    s.click(strings::CLOSE_CUE_RUN);
    s.frame();
    use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch.clone()).end(info.pid);
    drop(paused);
    s.wait_unframed("a new engine is up", |_| {
        read_info(&launch.info_path()).is_ok_and(|i| i.pid != info.pid && !i.stopping)
    });
    s.until("the quit ends or is refused", |s| {
        s.h.state().has_ended() || s.shows(strings::NOT_CLOSED)
    });
    assert!(!s.shows(strings::NOT_CLOSED), "no not-closed alert");
    assert!(s.h.state().has_ended(), "the app quits");
}

/// Show Mode: a workspace with a close cue says so in that question, which stands in for the Show
/// Mode one; without one, closing and quitting ask first, Cancel the default (as the Mac's
/// AppController+Lifecycle.swift:99-110, :160-166).
#[test]
fn closing_or_quitting_in_show_mode_asks_first_and_return_keeps_the_show() {
    let mut s = Screen::workspace();
    let name = with_close_cue(&mut s, 1.0);
    let key = s.window().key;
    s.click(strings::action(Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.key(CTRL, Key::W);
    s.until("the close cue question", |s| {
        s.shows(&strings::close_cue_title("2", &name))
    });
    let said = format!(
        "{} {}",
        strings::CLOSE_CUE_TEXT,
        strings::CLOSE_CUE_SHOW_MODE
    );
    assert!(s.shows(&said));
    assert!(!s.shows(&strings::close_show_mode_title(&name)));
    s.click(strings::CANCEL);
    s.settle();

    // Show Mode locks the edit: out of it, the close cue off, and in again.
    s.click(strings::action(Action::EditMode));
    s.until("Edit Mode", |s| !s.store().document.show_mode);
    let setting = openlab_core::WorkspaceSetting::CloseCue {
        on: false,
        cue: Some(cue_id(2)),
    };
    let set = Command::SetWorkspaceSetting { setting };
    s.h.state_mut().client.edit(key, set, None);
    s.settle();
    s.click(strings::action(Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    let title = strings::close_show_mode_title(&name);
    s.key(CTRL, Key::W);
    s.until("the Show Mode question", |s| s.shows(&title));
    assert!(s.shows(strings::CLOSE_SHOW_MODE));
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(s.shows(&title), "Return answers nothing");
    s.key(NONE, Key::Escape);
    s.settle();
    assert!(!s.shows(&title));
    assert_eq!(s.h.state().windows().len(), 1);
    s.key(CTRL, Key::W);
    s.until("the Show Mode question", |s| s.shows(&title));
    s.click(strings::CLOSE_WORKSPACE);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    s.click(strings::DONT_SAVE);
    s.until("it closes", |s| s.h.state().windows().is_empty());

    s.click(strings::LAUNCH_NEW);
    s.until("a new workspace", |s| s.h.state().windows().len() == 1);
    s.click(strings::action(Action::ShowMode));
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.key(CTRL, Key::Q);
    s.until("the Show Mode question", |s| {
        s.shows(strings::QUIT_SHOW_MODE_TITLE)
    });
    assert!(s.shows(strings::QUIT_SHOW_MODE));
    s.key(NONE, Key::Enter);
    s.settle();
    assert!(
        s.shows(strings::QUIT_SHOW_MODE_TITLE),
        "Return answers nothing"
    );
    s.key(NONE, Key::Escape);
    s.settle();
    assert!(!s.shows(strings::QUIT_SHOW_MODE_TITLE));
    assert!(!s.h.state().has_ended());
    s.key(CTRL, Key::Q);
    s.until("the Show Mode question", |s| {
        s.shows(strings::QUIT_SHOW_MODE_TITLE)
    });
    s.click(strings::QUIT);
    s.until("the app has ended", |s| s.h.state().has_ended());
}

#[test]
fn at_launch_the_last_workspaces_reopen_or_a_new_blank_one_opens() {
    let shows = tempfile::tempdir().unwrap();
    let file = shows.path().join("last.openlab");
    let mut s = Screen::workspace();
    s.add_waits(&[30.0]);
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| s.store().document.path.is_some());
    // Chosen in Preferences, kept on this computer with the workspaces open.
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the window", |s| s.shows(words::AT_LAUNCH));
    let popup = s.h.get_by_role_and_label(Role::ComboBox, words::AT_LAUNCH);
    let popup = popup.rect().center();
    s.click_at(popup, NONE);
    s.click(words::launch(openlab_app::prefs::Launch::Restore));
    s.settle();
    let shown = s.h.get_by_role_and_label(Role::ComboBox, words::AT_LAUNCH);
    let shown = shown.accesskit_node().value().map(|v| v.to_string());
    assert_eq!(
        shown.as_deref(),
        Some(words::launch(openlab_app::prefs::Launch::Restore))
    );
    let kept = openlab_app::prefs::Prefs::load(s.dir.path());
    assert_eq!(kept.launch(), openlab_app::prefs::Launch::Restore);
    assert_eq!(kept.open_files(), [file.to_str().unwrap()]);
    s.menu(strings::menu::FILE, strings::menu::EXIT);
    s.until("the app has ended", |s| s.h.state().has_ended());
    drop(s);

    // The next start reopens them; one that is gone is said in the footer, never a dialog.
    let dir = tempfile::tempdir().unwrap();
    let gone = shows.path().join("gone.openlab");
    let mut prefs = openlab_app::prefs::Prefs::load(dir.path());
    prefs.set_launch(openlab_app::prefs::Launch::Restore);
    let files = [&gone, &file].map(|f| f.to_str().unwrap().to_owned());
    prefs.set_open_files(files.to_vec());
    let mut s = Screen::with(common::Look::default(), dir);
    s.until("it is open again", |s| !s.h.state().windows().is_empty());
    assert_eq!(s.store().document.path.as_deref(), file.to_str());
    assert_eq!(s.row_names(), ["1 \u{b7} cue 1"]);
    s.until("the footer says what was not", |s| {
        notices(s)
            .iter()
            .any(|n| n.starts_with("gone was not reopened"))
    });
    assert!(s.h.state().question().is_none());
    drop(s);

    // A new blank workspace instead.
    let dir = tempfile::tempdir().unwrap();
    let mut prefs = openlab_app::prefs::Prefs::load(dir.path());
    prefs.set_launch(openlab_app::prefs::Launch::NewBlank);
    let mut s = Screen::with(common::Look::default(), dir);
    s.until("a new workspace", |s| s.h.state().windows().len() == 1);
    assert_eq!(s.store().document.path, None);
    assert!(s.row_names().is_empty());
}

/// Preferences are the computer's, not a workspace's: asked for from a second workspace window,
/// the one Preferences window comes to the front and no second one opens.
#[test]
fn preferences_opened_from_two_workspaces_is_one_window() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the values", |s| s.shows(words::AUTOSAVE_AFTER));
    s.key(CTRL, Key::N);
    s.until("the second workspace", |s| s.h.state().windows().len() == 2);
    s.settle();
    // The second window's File menu, then its Preferences.
    let file =
        s.h.query_all_by_label(strings::menu::FILE)
            .nth(1)
            .expect("the second window's menu")
            .rect()
            .center();
    s.click_at(file, NONE);
    let item =
        s.h.query_all_by_label_contains(strings::menu::PREFERENCES)
            .last()
            .expect("its Preferences item")
            .rect()
            .center();
    s.click_at(item, NONE);
    s.settle();
    assert!(s.h.state().preferences.open);
    let windows =
        s.h.query_all_by_label(words::PREFERENCES)
            .filter(|n| n.accesskit_node().role() == Role::Window)
            .count();
    assert_eq!(windows, 1);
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
    // The menu's item is there to choose only while a file is missing.
    let offered = |s: &mut Screen| {
        s.click(strings::menu::TOOLS);
        let item = s.h.get_by_label_contains(strings::menu::FIND_MISSING);
        let on = !item.accesskit_node().is_disabled();
        s.click(strings::menu::TOOLS);
        on
    };
    assert!(!offered(&mut s));
    s.h.state_mut().client.edit(key, set, None);
    s.until("the missing file", |s| {
        s.store()
            .problems(id)
            .iter()
            .any(|p| matches!(p, openlab_core::protocol::WireProblem::MediaMissing { .. }))
    });
    assert!(offered(&mut s));
    s.menu(strings::menu::TOOLS, strings::menu::FIND_MISSING);
    s.picks.borrow_mut().push_back(found.clone());
    s.click(strings::MISSING_CHOOSE);
    s.until("the search", |s| s.shows(&strings::missing_found(1, 1)));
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
    // Close puts the window away, as the Mac's.
    s.click(strings::MISSING_CLOSE);
    assert!(!s.shows(strings::MISSING_CHOOSE));
    assert!(!offered(&mut s));
}

/// A stage's missing mask is found and relinked as a cue's file is: the Warnings row leads to the
/// window, which lists the stage's mask after the cues, ticked, and Relink points it at the file.
#[test]
fn a_stages_missing_mask_is_found_in_a_folder_and_relinked() {
    if common::stage_host().is_none() {
        return common::skip("openlab-stage is not built beside the test engine");
    }
    let mut s = Screen::workspace_with_display();
    let found = s.dir.path().join("found");
    std::fs::create_dir_all(&found).unwrap();
    std::fs::write(found.join("mask.png"), b"found by its name").unwrap();
    let stage = s.store().workspace().stages[0].clone();
    let gone = s.dir.path().join("elsewhere").join("mask.png");
    s.edit(Command::SetStageProperty {
        id: stage.id,
        property: openlab_core::StageProperty::Mask {
            value: Some(MediaRef::new(gone.to_str().unwrap())),
        },
    });
    // The stage host's word on the mask is taken in as device time moves.
    s.advance(1.0);
    s.until("the missing mask", |s| {
        s.store().stages.iter().any(|e| e.mask_missing)
    });
    // From its row on the Warnings page, as the operator meets it.
    s.key(CTRL, Key::B);
    let title = strings::problems::mask_title(&stage.name);
    assert!(warning_row(&s, &title).is_some());
    s.click(strings::WARNINGS_RELINK);
    s.settle();
    s.picks.borrow_mut().push_back(found);
    s.click(strings::MISSING_CHOOSE);
    s.until("the search", |s| s.shows(&strings::missing_found(1, 1)));
    let row = s.h.get_by_role_and_label(Role::CheckBox, &title);
    assert_eq!(
        row.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    s.click(words::RELINK);
    s.until("the mask relinked", |s| {
        let mask = s.store().workspace().stages[0].mask.as_ref();
        mask.is_some_and(|m| m.as_str().ends_with("found/mask.png"))
    });
    // Said when the edit's answer comes, which can be after the change.
    s.until("what was done", |s| s.shows(&words::relinked(1, 0)));
}

#[test]
fn a_file_found_twice_asks_which_one_and_relinks_the_one_chosen() {
    let mut s = Screen::workspace();
    let found = s.dir.path().join("found");
    for sub in ["a", "b"] {
        std::fs::create_dir_all(found.join(sub)).unwrap();
        wav(&found.join(sub).join("gone.wav"), 2.0);
    }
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
    s.menu(strings::menu::TOOLS, strings::menu::FIND_MISSING);
    s.picks.borrow_mut().push_back(found.clone());
    s.click(strings::MISSING_CHOOSE);
    // The sheet comes up on its own, listing both from the searched folder down.
    s.until("the sheet", |s| s.shows(words::FOUND_USE));
    assert!(s.shows(&format!("a{}gone.wav", std::path::MAIN_SEPARATOR)));
    assert!(s.shows(&format!("b{}gone.wav", std::path::MAIN_SEPARATOR)));
    // Skip leaves the cue unticked, with its row saying how many were found.
    s.click(words::FOUND_SKIP);
    s.settle();
    assert!(!s.shows(words::FOUND_USE));
    assert!(s.shows(&words::found_several(2)));
    // The cue's own inspector has a Choose button too: this one is the small one in the row.
    let pick =
        s.h.query_all_by_label(words::FOUND_PICK)
            .map(|n| n.rect())
            .min_by(|a, b| a.height().total_cmp(&b.height()))
            .unwrap();
    // How many there are stands at the column's left, not against the button.
    let several = s.at(&words::found_several(2));
    assert!(several.right() + 40.0 < pick.left(), "{several} {pick}");
    s.click_at(pick.center(), Modifiers::NONE);
    s.until("the sheet again", |s| s.shows(words::FOUND_USE));
    s.click(&format!("b{}gone.wav", std::path::MAIN_SEPARATOR));
    s.click(words::FOUND_USE);
    s.settle();
    assert!(s.shows(words::FOUND_CHANGE));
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
    assert!(media.ends_with("found/b/gone.wav"), "{media}");
}

/// The network input switches as the engine last said them.
fn input_off(s: &Screen) -> (bool, bool) {
    let input = openlab_app::ui::settings::NetworkInput::of(s.store());
    (input.external_off, input.local_off)
}

/// Clicks one and waits until the engine says both as wanted.
fn input_switch(s: &mut Screen, name: &str, want: (bool, bool)) {
    s.overrides_known();
    s.click(name);
    s.until("the engine says the switch moved", |s| {
        s.advance(0.3);
        input_off(s) == want
    });
}

/// Where the footer's mark for input that is off is drawn.
fn input_mark(s: &Screen) -> Option<egui::Rect> {
    let name = strings::ALL_INPUT_OFF_LONG;
    let node =
        s.h.query_all_by_label(name)
            .find(|n| n.rect().width() <= 16.5);
    node.map(|n| n.rect())
}

/// Both network input switches off: the footer says so wide and at the least size, in Edit and Show
/// Mode; so do entering Show Mode, the Warnings page and the OSC pages, where Capture
/// hears nothing. On again, all of it goes.
#[test]
fn input_off_is_seen_everywhere() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    input_switch(&mut s, words::OVERRIDE_LOCAL_INPUT, (false, true));
    assert!(s.shows(strings::LOCAL_INPUT_OFF));
    input_switch(&mut s, words::OVERRIDE_LOCAL_INPUT, (false, false));
    input_switch(&mut s, words::OVERRIDE_EXTERNAL_INPUT, (true, false));
    assert!(s.shows(strings::EXTERNAL_INPUT_OFF));
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    s.settle();
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_OSC_CONTROLS);
    assert!(!s.shows(words::CAPTURE_HEARS_NOTHING));
    click_nth(&mut s, words::CAPTURE, 0);
    s.until("the wait", |s| s.store().document.osc_capture.is_some());
    assert!(s.shows(words::WAITING), "this computer is still heard");
    // The other kind goes off elsewhere, as by a remote.
    let both = Request::SetNetworkInputOverrides {
        external_disabled: true,
        local_disabled: true,
    };
    s.request(both).unwrap();
    s.until("both are off", |s| {
        s.advance(0.3);
        input_off(s) == (true, true)
    });
    s.until("the wait ends", |s| {
        s.store().document.osc_capture.is_none()
    });
    assert!(s.shows(words::CAPTURE_HEARS_NOTHING));
    assert!(!s.shows(words::WAITING));
    let captures = s.h.query_all_by_label(words::CAPTURE);
    assert!(
        captures
            .into_iter()
            .all(|b| b.accesskit_node().is_disabled())
    );
    go_to(&mut s, words::PAGE_OSC);
    assert!(s.shows(strings::ALL_INPUT_OFF_LONG));
    s.click(words::DONE);
    s.settle();

    let warned = |s: &Screen| {
        let rows = openlab_app::ui::warnings::rows(s.store());
        rows.iter()
            .any(|r| format!("{} {}", r.title, r.detail).contains("OSC input is off"))
    };
    s.until("the Warnings page lists it", |s| warned(s));
    let words = format!(
        "{} \u{b7} {}",
        strings::EXTERNAL_INPUT_OFF,
        strings::LOCAL_INPUT_OFF
    );
    let size = s.h.ctx.content_rect().size();
    for (show_mode, action) in [(false, Key::OpenBracket), (true, Key::CloseBracket)] {
        s.key(CTRL | Modifiers::SHIFT, action);
        s.until("the mode", |s| s.store().document.show_mode == show_mode);
        for size in [size, openlab_app::ui::window::MIN_SIZE] {
            s.h.set_size(size);
            s.frame();
            s.frame();
            let mark = input_mark(&s).expect("the mark is there");
            assert_eq!(mark.size(), egui::vec2(16.0, 16.0), "{size} {show_mode}");
            assert!(s.h.ctx.content_rect().contains_rect(mark), "{mark}");
            let whole =
                |(t, r): &(String, egui::Rect)| t.is_empty() && mark.expand(1.0).contains_rect(*r);
            assert!(s.drawn().iter().any(whole), "its picture is drawn whole");
        }
        s.h.set_size(size);
        s.frame();
        s.frame();
        assert!(s.shows(&words), "{show_mode}");
        let notice = s.drawn().iter().any(|(t, _)| {
            t.starts_with("All OSC is off")
                || strings::ALL_INPUT_OFF_LONG.starts_with(t.trim_end_matches('\u{2026}'))
                    && t.len() > 8
        });
        assert_eq!(notice, show_mode, "said on entering Show Mode");
    }
    assert!(s.h.state().question().is_none(), "nothing asks");

    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    input_switch(&mut s, words::OVERRIDE_EXTERNAL_INPUT, (false, true));
    input_switch(&mut s, words::OVERRIDE_LOCAL_INPUT, (false, false));
    assert!(input_mark(&s).is_none() && !s.shows(&words));
    let still = s.drawn_words().into_iter().any(|(t, _, _)| {
        t.starts_with("All OSC is off") || t.starts_with("OSC from this computer is off")
    });
    assert!(!still, "nothing says it is off");
    s.until("the warning goes", |s| !warned(s));
}

/// Network input off stays off over a close and an open of the show; with a new engine it is on, the
/// footer says nothing and the switches agree.
#[test]
fn input_is_on_after_a_restart() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("show.openlab");
    s.picks.borrow_mut().push_back(file.clone());
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    input_switch(&mut s, words::OVERRIDE_EXTERNAL_INPUT, (true, false));
    input_switch(&mut s, words::OVERRIDE_LOCAL_INPUT, (true, true));
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    s.key_unanswered(CTRL, Key::W);
    s.until("it is closed", |s| s.h.state().windows().is_empty());
    s.hand_over(vec![file]);
    s.until("it is open", |s| !s.h.state().windows().is_empty());
    s.until("it says so again", |s| {
        s.advance(0.3);
        input_mark(s).is_some()
    });

    let launch = common::launch(s.dir.path());
    let old = openlab_app::processes::read_info(&launch.info_path()).unwrap();
    {
        use openlab_app::processes::{Processes as _, SystemProcesses};
        SystemProcesses::new(launch).end(old.pid);
    }
    let key = s.window().key;
    s.until("a new engine", |s| {
        s.has_engine_after(Some(old.pid)) && s.h.state().client.is_bound(key)
    });
    s.until("the new engine's status", |s| {
        s.advance(0.3);
        s.store().status.is_some() && input_off(s) == (false, false)
    });
    assert!(input_mark(&s).is_none());
    assert!(!s.shows(strings::EXTERNAL_INPUT_OFF));
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    for name in [words::OVERRIDE_EXTERNAL_INPUT, words::OVERRIDE_LOCAL_INPUT] {
        let node = s.h.get_by_label(name);
        let ticked = node.accesskit_node().toggled();
        assert_eq!(ticked, Some(egui::accesskit::Toggled::True), "{name}");
    }
}

/// A switch clicked before the engine has answered the one before it leaves that one as clicked,
/// and what a remote changes afterwards is shown.
#[test]
fn a_second_override_switch_keeps_the_first() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    s.overrides_known();
    let paused = s.pause_engine();
    for name in [
        words::OVERRIDE_EXTERNAL_INPUT,
        words::OVERRIDE_LOCAL_INPUT,
        words::OVERRIDE_EXTERNAL_OUTPUT,
        words::OVERRIDE_LOCAL_OUTPUT,
        words::OVERRIDE_TIMECODE,
    ] {
        s.click(name);
    }
    drop(paused);
    s.settle();
    s.until("all are off", |s| {
        s.advance(0.3);
        let outputs = s.store().status.as_ref().is_some_and(|status| {
            status.network_output_disabled && status.timecode_output_disabled
        });
        outputs && input_off(s) == (true, true)
    });
    let on = Request::SetNetworkInputOverrides {
        external_disabled: false,
        local_disabled: true,
    };
    s.request(on).unwrap();
    s.until("the remote's change is ticked", |s| {
        s.advance(0.3);
        let node = s.h.get_by_label(words::OVERRIDE_EXTERNAL_INPUT);
        node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    });
}

#[test]
fn output_overrides_stop_network_cues_sending_until_switched_back() {
    let mut s = Screen::workspace();
    for kind in ["network", "timecode"] {
        s.menu(strings::menu::CUES, &strings::menu::new_cue(kind));
        s.settle();
    }
    let cues = &s.store().workspace().cue_lists[0].cues;
    let (network, timecode) = (cues[0].id, cues[1].id);
    let held = |s: &Screen, id| {
        openlab_app::ui::cue_list::held_back(s.store(), s.store().cue(id).unwrap())
    };
    let marked = |s: &Screen| {
        s.h.query_all_by_label_contains(", output switched off")
            .count()
    };
    assert_eq!(marked(&s), 0);
    assert!(!s.shows(strings::FOOTER_OUTPUT_OVERRIDE));
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    let status = |s: &Screen| {
        s.store().status.as_ref().map(|st| {
            let network = st.network_output();
            (
                network.external_disabled,
                network.local_disabled,
                st.timecode_output_disabled,
            )
        })
    };
    let switch = |s: &mut Screen, name: &str, want| {
        s.overrides_known();
        let at = s.h.get_by_label(name).rect();
        s.click_at(at.center(), NONE);
        s.settle();
        s.until("the status", |s| {
            s.advance(0.3);
            status(s) == Some(want)
        });
    };
    // Output to other devices off: the footer names it, and the cue, which sends to this computer,
    // goes on.
    switch(
        &mut s,
        words::OVERRIDE_EXTERNAL_OUTPUT,
        (true, false, false),
    );
    s.until("the footer", |s| s.shows(strings::EXTERNAL_OUTPUT_OFF));
    assert!(!held(&s, network));
    assert_eq!(marked(&s), 0);
    // The other way round: its row is marked and said so.
    switch(
        &mut s,
        words::OVERRIDE_EXTERNAL_OUTPUT,
        (false, false, false),
    );
    switch(&mut s, words::OVERRIDE_LOCAL_OUTPUT, (false, true, false));
    s.until("the mark", |s| held(s, network) && marked(s) == 1);
    assert!(!held(&s, timecode));
    assert!(s.shows(strings::LOCAL_OUTPUT_OFF));
    assert!(!s.shows(strings::EXTERNAL_OUTPUT_OFF));
    // Both, and timecode too.
    switch(&mut s, words::OVERRIDE_EXTERNAL_OUTPUT, (true, true, false));
    s.until("the footer", |s| s.shows(strings::ALL_OUTPUT_OFF));
    switch(&mut s, words::OVERRIDE_TIMECODE, (true, true, true));
    assert!(held(&s, network) && held(&s, timecode));
    assert_eq!(marked(&s), 2);
    // Network back on: only the Timecode cue stays marked, and the footer still says so.
    switch(&mut s, words::OVERRIDE_EXTERNAL_OUTPUT, (false, true, true));
    switch(&mut s, words::OVERRIDE_LOCAL_OUTPUT, (false, false, true));
    s.until("the mark goes", |s| !held(s, network) && marked(s) == 1);
    assert!(held(&s, timecode));
    assert!(s.shows(strings::FOOTER_OUTPUT_OVERRIDE));
    switch(&mut s, words::OVERRIDE_TIMECODE, (false, false, false));
    assert_eq!(marked(&s), 0);
    assert!(!s.shows(strings::FOOTER_OUTPUT_OVERRIDE));
}

#[test]
fn a_qlab_workspace_opens_as_a_new_workspace_after_its_choices() {
    let mut s = Screen::new();
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_OUTPUTS_HEADING));
    s.click(words::QLAB_CREATE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    assert!(s.store().document.path.is_none());
    // The notes come with it: the counts and a row a note; Save Notes writes them as text and
    // leaves the sheet up, Done puts it away.
    s.until("the notes", |s| {
        s.shows(&words::qlab_notes_title("outputs-and-notes.qlab5"))
    });
    assert!(s.shows(&words::qlab_notes_deleted(0)));
    let saved = s.dir.path().join("notes.txt");
    s.picks.borrow_mut().push_back(saved.clone());
    s.click(words::QLAB_NOTES_SAVE);
    s.until("the notes are written", |_| saved.exists());
    let text = std::fs::read_to_string(&saved).unwrap();
    assert!(text.starts_with("Converted from outputs-and-notes.qlab5\n\nConverted: "));
    assert!(s.shows(words::QLAB_NOTES_DONE));
    s.click(words::QLAB_NOTES_DONE);
    s.settle();
    assert!(!s.shows(words::QLAB_NOTES_DONE));
}

/// The import sheet's pop-ups leave the row's own ground between one row's and the next's, as the
/// Mac's small ones do.
#[test]
fn the_qlab_choices_pop_ups_stand_apart_from_row_to_row() {
    let mut s = Screen::new();
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_OUTPUTS_HEADING));
    let all: Vec<_> = (s.h.query_all_by_role(Role::ComboBox))
        .map(|n| n.rect())
        .collect();
    let [patch, display] = all.as_slice() else {
        panic!("the patch, the display: {all:?}");
    };
    assert!(
        display.top() - patch.bottom() >= 5.0,
        "{patch:?} over {display:?}"
    );
}

/// The open workspace's first audio patch on this computer: what plays it, and why not.
fn first_patch(s: &mut Screen) -> PatchMappingEntry {
    let key = s.window().key;
    let call = (s.h.state_mut().client).request(key, Request::ListPatchMappings);
    let mut answer = None;
    s.until("the patches", |_| {
        answer = call.take();
        answer.is_some()
    });
    match answer.unwrap().unwrap().data {
        Some(ResultData::PatchMappings { patches }) => patches[0].clone(),
        other => panic!("not the patches: {other:?}"),
    }
}

/// An imported patch whose device this computer lacks plays on nothing (Q1394): the sheet shows
/// it unmapped and not found, and GO on a cue of it makes no sound on another device.
#[test]
fn an_imported_patch_whose_device_is_missing_plays_on_nothing() {
    let mut s = Screen::new();
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab-synthetic/outputs-and-notes.qlab5");
    s.picks.borrow_mut().push_back(file);
    s.click(words::LAUNCH_QLAB);
    s.until("the choices", |s| s.shows(words::QLAB_OUTPUTS_HEADING));
    let shown: Vec<_> = (s.h.query_all_by_role(Role::ComboBox))
        .filter_map(|n| n.accesskit_node().value())
        .collect();
    assert_eq!(shown, [words::QLAB_NOT_MAPPED; 2], "the patch, the display");
    s.click(words::QLAB_CREATE);
    s.until("the notes", |s| s.shows(words::QLAB_NOTES_DONE));
    s.click(words::QLAB_NOTES_DONE);
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    s.settle();
    let patch = first_patch(&mut s);
    assert_eq!(
        (patch.mapping, patch.resolution),
        (None, Some(WireResolution::Unmapped))
    );
    let sound = s.dir.path().join("sound.wav");
    wav(&sound, 5.0);
    s.drop_files(&[sound]);
    s.until("the cue is broken", |s| s.shows("sound.wav, broken"));
}

#[test]
fn copy_media_says_why_a_never_saved_workspace_cannot() {
    let mut s = Screen::workspace();
    s.menu_path(&[
        strings::menu::FILE,
        strings::menu::SHOW_FILES,
        strings::menu::COPY_MEDIA,
    ]);
    s.until("the refusal", |s| s.window().settings.problem.is_some());
}

#[test]
fn copy_media_brings_a_file_from_outside_the_show_folder_in_and_points_the_cue_at_it() {
    let mut s = Screen::workspace();
    let outside = s.dir.path().join("elsewhere");
    std::fs::create_dir(&outside).unwrap();
    let file = outside.join("storm.wav");
    wav(&file, 2.0);
    s.drop_files(std::slice::from_ref(&file));
    s.until("the length", |s| s.store().durations.len() == 1);
    let media = |s: &Screen| {
        let cue = &s.store().workspace().cue_lists[0].cues[0];
        cue.kind.media().expect("an audio cue's file").clone()
    };
    assert!(std::path::Path::new(media(&s).as_str()).is_absolute());

    // Saved into a folder of its own, the file is outside it.
    let show = s.dir.path().join("show");
    std::fs::create_dir(&show).unwrap();
    s.picks.borrow_mut().push_back(show.join("show.openlab"));
    s.key(CTRL | Modifiers::SHIFT, Key::S);
    s.until("the save", |s| s.store().document.path.is_some());

    s.menu_path(&[
        strings::menu::FILE,
        strings::menu::SHOW_FILES,
        strings::menu::COPY_MEDIA,
    ]);
    s.until("the report", |s| {
        s.store().copied.as_ref().is_some_and(|r| r.copied == 1)
    });
    assert!(s.window().settings.problem.is_none());
    // The cue now names a file inside the folder, whose bytes are the original's.
    let now = media(&s);
    assert!(!std::path::Path::new(now.as_str()).is_absolute(), "{now:?}");
    let inside = show.join(now.as_str());
    assert!(inside.starts_with(&show) && inside.is_file(), "{inside:?}");
    assert_eq!(
        std::fs::read(&inside).unwrap(),
        std::fs::read(&file).unwrap()
    );
    assert!(file.is_file(), "the original stays where it was");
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
    // Each step moves the playhead through the engine; its answer is taken before the next
    // step, so the step starts from the cue it chose.
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(s.selected(), ["3 \u{b7} more rain.wav"]);
    assert!(s.shows(&strings::find_of(2, 2)));
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(s.selected(), ["1 \u{b7} rain.wav"]);
    // Ctrl-F back into the bar takes its words to type over.
    s.click_at(s.row("2 \u{b7} thunder.wav").center(), NONE);
    s.settle();
    s.key(CTRL, Key::F);
    s.type_text("thunder");
    s.settle();
    assert_eq!(s.window().find.query, "thunder");
    s.key(CTRL, Key::F);
    s.key(CTRL, Key::F);
    s.type_text("rain");
    s.settle();
    s.click_at(s.row("1 \u{b7} rain.wav").center(), NONE);
    s.settle();
    s.key(CTRL | Modifiers::SHIFT, Key::G);
    s.settle();
    assert_eq!(s.selected(), ["3 \u{b7} more rain.wav"]);
    s.click(strings::FIND_SELECT_FOUND);
    s.settle();
    assert_eq!(s.selected().len(), 2);
    // Typing in the bar is text, not GO.
    assert_eq!(s.store().state(ids[0]).state, WireCueState::Idle);

    // Esc panics and closes the bar; Show Mode keeps it shut.
    let at =
        s.h.get_by_role_and_label(Role::SearchInput, strings::FIND_LABEL)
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

/// A Text cue with a name of its own is found by the words it draws, on any line of them (QLab 5
/// manual p. 153).
#[test]
fn find_searches_all_the_words_of_a_text_cue() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("rain.wav");
    wav(&file, 1.0);
    s.drop_files(&[file]);
    s.until("the cue", |s| s.store().durations.len() == 1);
    let ws = s.store().workspace();
    let list = ws.cue_lists[0].id;
    let mut cue = openlab_app::cues::new_cue("text", ws, None).unwrap();
    cue.name = "Surtitle".into();
    if let CueKind::Text { style, .. } = &mut cue.kind {
        style.text = "To be, or not to be\nthat is the QUESTION".into();
    }
    let id = cue.id;
    s.edit(Command::AddCue {
        at: Position {
            list,
            parent: None,
            index: 1,
        },
        cue,
        auto_number: false,
    });
    s.click_at(s.row("1 \u{b7} rain.wav").center(), NONE);
    s.settle();

    s.key(CTRL, Key::F);
    s.type_text("question");
    s.settle();
    assert!(s.shows(&strings::find_found(1)));
    assert_eq!(s.window().find.matches, [id]);
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(s.window().selection.one(), Some(id));
}

// MIDI: the Windows half of each flow of the MIDI issue, on the real engine's virtual devices.

const KEYS: &str = "Keys";

/// Chooses an item of a pop-up by its name.
fn pick(s: &mut Screen, popup: &str, item: &str) {
    let at =
        s.h.get_by_role_and_label(Role::ComboBox, popup)
            .rect()
            .center();
    s.click_at(at, NONE);
    let at =
        s.h.get_by_role_and_label(Role::Button, item)
            .rect()
            .center();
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
    let at =
        s.h.get_by_role_and_label(Role::ComboBox, "Output device 1")
            .rect();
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
    go_to(&mut s, page);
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
    go_to(&mut s, words::PAGE_MIDI_OUTPUTS);
    s.settle();
    assert_eq!(popup_text(&s, "Output device 2"), "Out B");
}

#[test]
fn midi_patch_edits() {
    let mut s = settings_after_plug(
        &[("Out A", true), ("Out B", true)],
        words::PAGE_MIDI_OUTPUTS,
    );
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    // Each takes an output no patch has.
    let names = |s: &Screen| midi_patches(s).into_iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(names(&s), ["Out A", "Out B"]);
    // The second row's grip, dragged over the first row, puts it first.
    let grips: Vec<_> = (s.h.query_all_by_label(words::MIDI_GRIP))
        .map(|n| n.rect().center())
        .collect();
    s.drag(grips[1], grips[0] - egui::vec2(0.0, 8.0));
    assert_eq!(names(&s), ["Out B", "Out A"]);
    // Let go where it was, nothing moves.
    let grip =
        s.h.query_all_by_label(words::MIDI_GRIP)
            .next()
            .unwrap()
            .rect()
            .center();
    s.drag(grip, grip + egui::vec2(0.0, 2.0));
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

/// A MIDI Show Control message in the lighting format: `F0 7F id 02 01 command [number] F7`.
fn msc(id: u8, command: u8, number: Option<&str>) -> Vec<u8> {
    let mut bytes = vec![0xF0, 0x7F, id, 0x02, 0x01, command];
    if let Some(number) = number {
        bytes.extend(number.bytes());
    }
    bytes.push(0xF7);
    bytes
}

/// Lets the engine's answers to what was just played be taken in.
fn quiet(s: &mut Screen) {
    s.advance(0.1);
}

/// A row of the controls page set by hand: its message, then its two bytes.
fn set_row(s: &mut Screen, action: &str, command: &str, byte1: &str, byte2: Option<&str>) {
    pick(s, &format!("{action} Message"), command);
    typed(s, &format!("{action} Byte 1"), byte1);
    if let Some(byte2) = byte2 {
        typed(s, &format!("{action} Byte 2"), byte2);
    }
}

#[test]
fn midi_workspace_controls_by_note_cc_and_program() {
    let mut s = settings_after_plug(&[(KEYS, false)], words::PAGE_MIDI_CONTROLS);
    s.add_waits(&[30.0, 30.0, 30.0]);
    s.click(words::MIDI_MUSICAL);
    s.settle();
    set_row(&mut s, "GO", "Note on", "60", None);
    set_row(&mut s, "Panic All", "Control change", "7", Some("127"));
    set_row(&mut s, "Playhead Next", "Program change", "4", None);
    let controls = midi_controls(&s);
    assert!(controls.musical);
    assert_eq!(controls.controls.len(), 3);

    // GO starts the cue standing by and the playhead moves on.
    s.play(KEYS, &[0x90, 60, 64]);
    until_state(&mut s, 1, WireCueState::Running);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
    // Playhead Next moves it one cue.
    s.play(KEYS, &[0xC0, 4]);
    s.until("the playhead moves", |s| {
        s.advance(0.05);
        s.standby().as_deref() == Some("3 \u{b7} cue 3")
    });
    // Panic All stops everything at once.
    s.play(KEYS, &[0xB0, 7, 127]);
    until_state(&mut s, 1, WireCueState::Idle);
    // A control left at (None) does nothing, as one the message does not match.
    s.play(KEYS, &[0xB0, 7, 100]);
    s.play(KEYS, &[0xC0, 5]);
    quiet(&mut s);
    assert_eq!(s.standby().as_deref(), Some("3 \u{b7} cue 3"));

    // A channel set on the page ignores the others.
    pick(&mut s, words::MIDI_CHANNEL, "Channel 3");
    s.play(KEYS, &[0x93, 60, 64]);
    quiet(&mut s);
    assert_eq!(state_of(&s, 3), WireCueState::Idle);
    s.play(KEYS, &[0x92, 60, 64]);
    until_state(&mut s, 3, WireCueState::Running);

    // With the box off every row is silent.
    s.click(words::MIDI_MUSICAL);
    s.settle();
    assert!(!midi_controls(&s).musical);
    s.play(KEYS, &[0xB0, 7, 127]);
    quiet(&mut s);
    assert_eq!(state_of(&s, 3), WireCueState::Running);
}

#[test]
fn midi_msc_go_stop_resume_with_device_id() {
    let mut s = settings_after_plug(&[(KEYS, false)], words::PAGE_MIDI_CONTROLS);
    s.add_waits(&[30.0, 30.0, 30.0]);
    let key = s.window().key;
    let numbers = Command::SetCueNumbers {
        numbers: vec![openlab_core::NumberAssignment {
            id: cue_id(3),
            number: Some("1.0".to_owned()),
        }],
    };
    s.h.state_mut().client.edit(key, numbers, None);
    s.settle();
    s.click(words::MIDI_MSC);
    typed(&mut s, words::MIDI_MSC_DEVICE, "5");
    let controls = midi_controls(&s);
    assert!(controls.msc);
    assert_eq!(controls.msc_device_id, 5);
    // A device ID above what a device answers as is refused, with the old one kept.
    typed(&mut s, words::MIDI_MSC_DEVICE, "127");
    assert_eq!(midi_controls(&s).msc_device_id, 5);

    // GO with no number starts the cue standing by and moves the playhead.
    s.play(KEYS, &msc(5, 0x01, None));
    until_state(&mut s, 1, WireCueState::Running);
    assert_eq!(s.standby().as_deref(), Some("2 \u{b7} cue 2"));
    // GO "2" starts that cue only; numbers are strings, so "1" is not "1.0".
    s.play(KEYS, &msc(5, 0x01, Some("2")));
    until_state(&mut s, 2, WireCueState::Running);
    s.play(KEYS, &msc(5, 0x01, Some("1")));
    quiet(&mut s);
    assert_eq!(state_of(&s, 3), WireCueState::Idle);
    // Another device ID does nothing; 127 is for every device.
    s.play(KEYS, &msc(6, 0x02, None));
    quiet(&mut s);
    assert_eq!(state_of(&s, 1), WireCueState::Running);
    s.play(KEYS, &msc(127, 0x02, None));
    until_state(&mut s, 1, WireCueState::Paused);
    s.play(KEYS, &msc(5, 0x03, Some("1")));
    until_state(&mut s, 1, WireCueState::Running);
    // A cut-off message is ignored and the show goes on.
    s.play(KEYS, &[0xF0, 0x7F, 5, 0x02, 0xF7]);
    quiet(&mut s);
    assert_eq!(state_of(&s, 1), WireCueState::Running);
}

#[test]
fn midi_msc_device_typed_then_the_msc_box_clicked_keeps_both() {
    let mut s = settings_after_plug(&[], words::PAGE_MIDI_CONTROLS);
    // The click on the box ends the typing in the same frame: both edits hold.
    let at =
        s.h.get_by_role_and_label(Role::TextInput, words::MIDI_MSC_DEVICE)
            .rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("5");
    s.click(words::MIDI_MSC);
    s.settle();
    let controls = midi_controls(&s);
    assert_eq!(controls.msc_device_id, 5);
    assert!(controls.msc);
}

#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn midi_msc_device_typed_then_the_msc_box_clicked_before_a_slow_engine_answers_keeps_both() {
    let mut s = settings_after_plug(&[], words::PAGE_MIDI_CONTROLS);
    let at =
        s.h.get_by_role_and_label(Role::TextInput, words::MIDI_MSC_DEVICE)
            .rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("5");
    let paused = s.pause_engine();
    // Tab ends the typing in one frame and the box is clicked in a later one, both before the
    // engine answers the device ID: the tick is built on the controls sent.
    s.key_unanswered(NONE, Key::Tab);
    let at = s.at(words::MIDI_MSC).center();
    s.click_at(at, NONE);
    assert_eq!(s.window().sent.len(), 2);
    drop(paused);
    s.settle();
    let controls = midi_controls(&s);
    assert_eq!(controls.msc_device_id, 5);
    assert!(controls.msc);
    assert!(s.window().sent.is_empty());
}

#[test]
fn midi_pages_are_locked_in_show_mode() {
    let mut s = Screen::workspace();
    s.plug("Synth", true);
    s.key(CTRL | Modifiers::SHIFT, Key::CloseBracket);
    s.until("Show Mode", |s| s.h.state().client.docs()[0].show_mode());
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_MIDI_CONTROLS);
    s.settle();
    let before = midi_controls(&s);
    s.click(words::MIDI_MSC);
    s.settle();
    let at =
        s.h.get_by_role_and_label(Role::TextInput, words::MIDI_MSC_DEVICE)
            .rect();
    s.click_at(at.center(), NONE);
    s.type_text("5");
    s.key(NONE, Key::Tab);
    s.settle();
    assert_eq!(midi_controls(&s), before);
    go_to(&mut s, words::PAGE_MIDI_OUTPUTS);
    s.settle();
    let patches = midi_patches(&s);
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    assert_eq!(midi_patches(&s), patches);
}

#[test]
fn midi_capture_a_control_row() {
    let mut s = settings_after_plug(&[(KEYS, false)], words::PAGE_MIDI_CONTROLS);
    pick(&mut s, words::MIDI_CHANNEL, "Channel 3");
    let capture = |s: &mut Screen| click_nth(s, words::CAPTURE, 0);
    capture(&mut s);
    assert!(s.window().midi_wait.is_some());
    // A message on another channel could never run the row: it says so and goes on waiting.
    s.play(KEYS, &[0x91, 64, 100]);
    assert!(s.shows("came on channel 2"));
    assert!(s.window().midi_wait.is_some());
    s.play(KEYS, &[0x92, 64, 100]);
    let row = *midi_controls(&s).controls.first().unwrap();
    assert_eq!(row.action, OscControlAction::Go);
    assert_eq!(row.command, openlab_core::MidiCommand::NoteOn);
    assert_eq!(row.byte1, openlab_core::ByteMatch::Is(64));
    assert_eq!(row.byte2, openlab_core::ByteMatch::Is(100));
    assert!(s.window().midi_wait.is_none());
    // A second click on the button, which says it waits, cancels with no change.
    capture(&mut s);
    assert!(s.window().midi_wait.is_some());
    click_nth(&mut s, words::WAITING, 0);
    assert!(s.window().midi_wait.is_none());
    s.play(KEYS, &[0x92, 65, 90]);
    assert_eq!(midi_controls(&s).controls, [row]);
}

#[test]
fn midi_log_rows() {
    let mut s = Screen::workspace();
    s.plug(KEYS, false);
    s.menu(strings::menu::WINDOW, strings::menu::STATUS);
    s.click(strings::STATUS_LOGS);
    // Nothing is logged while the box is off.
    s.play(KEYS, &[0x90, 60, 64]);
    quiet(&mut s);
    let midi_rows = |s: &Screen| {
        s.store()
            .log
            .iter()
            .filter(|(_, e)| e.kind == openlab_core::protocol::LogKind::MidiIn)
            .count()
    };
    assert_eq!(midi_rows(&s), 0);
    s.click(strings::LOG_MIDI_IN);
    s.settle();
    s.play(KEYS, &[0x90, 61, 64]);
    s.until("the row", |s| {
        s.advance(0.05);
        midi_rows(s) == 1
    });
    let line = s
        .store()
        .log
        .iter()
        .find(|(_, e)| e.kind == openlab_core::protocol::LogKind::MidiIn);
    assert!(line.unwrap().1.message.contains("note on 61 64 channel 1"));
    // The log window lists it.
    assert!(s.shows("note on 61 64 channel 1"));
}

/// The engine's MIDI overrides as the status last said them.
fn midi_overrides_now(s: &Screen) -> openlab_core::MidiOverrides {
    s.store()
        .status
        .as_ref()
        .map(|st| st.midi_overrides)
        .unwrap_or_default()
}

/// Clicks an override switch and waits until the engine says it is as clicked.
fn override_switch(s: &mut Screen, name: &str, check: fn(&openlab_core::MidiOverrides) -> bool) {
    s.overrides_known();
    let before = check(&midi_overrides_now(s));
    s.click(name);
    s.until("the engine says the switch moved", |s| {
        s.advance(0.3);
        check(&midi_overrides_now(s)) != before
    });
}

#[test]
fn midi_overrides() {
    let mut s = settings_after_plug(&[("Synth", true), (KEYS, false)], words::PAGE_MIDI_OUTPUTS);
    s.click(words::NEW_MIDI_PATCH);
    s.settle();
    let patch = s.store().workspace().midi_patches[0].id;
    s.click(words::DONE);
    s.settle();
    assert!(!s.window().settings_open);
    let note = CueKind::Midi {
        patch: Some(patch),
        message: Box::default(),
    };
    let sysex = openlab_core::MidiCue {
        message_type: openlab_core::MidiMessageType::Sysex,
        sysex: "43 10 3E 0D".to_owned(),
        ..Default::default()
    };
    add_cue(&mut s, note);
    add_cue(
        &mut s,
        CueKind::Midi {
            patch: Some(patch),
            message: Box::new(sysex),
        },
    );
    s.add_waits(&[30.0]);
    // Cue 3 starts by a note on 61.
    let key = s.window().key;
    let mut triggers = s.store().cue(cue_id(3)).unwrap().triggers.clone();
    triggers.midi.enabled = true;
    triggers.midi.byte1 = openlab_core::ByteMatch::Is(61);
    let edit = common_set(3, CueProperty::Triggers { value: triggers });
    s.h.state_mut().client.edit(key, edit, None);
    s.settle();
    let revision = s.store().revision();

    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    override_switch(&mut s, words::OVERRIDE_VOICE_OUT, |m| {
        m.voice_output_disabled
    });
    // The note cue runs and sends nothing, with its mark; the SysEx cue is another kind.
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.1);
    s.key(NONE, Key::Space);
    s.advance(0.1);
    let got = s.sent();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1, [0xF0, 0x43, 0x10, 0x3E, 0x0D, 0xF7]);
    let held = |s: &Screen, n: u128| {
        openlab_app::ui::cue_list::held_back(s.store(), s.store().cue(cue_id(n)).unwrap())
    };
    assert!(held(&s, 1) && !held(&s, 2));
    assert!(s.shows("1 \u{b7} cue 1, output switched off"));
    assert!(s.shows(strings::FOOTER_OUTPUT_OVERRIDE));
    // The switch is the engine's memory only: the workspace is not edited.
    assert_eq!(s.store().revision(), revision);
    // Switched back on, the cue sends.
    override_switch(&mut s, words::OVERRIDE_VOICE_OUT, |m| {
        m.voice_output_disabled
    });
    s.click_at(s.row("1 \u{b7} cue 1").center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    s.advance(0.1);
    assert_eq!(
        s.sent()
            .iter()
            .filter(|(_, b)| b == &[0x90, 60, 64])
            .count(),
        1
    );
    // MIDI input off: a cue's trigger does nothing, and the footer says so.
    override_switch(&mut s, words::OVERRIDE_VOICE_IN, |m| m.voice_input_disabled);
    assert!(s.shows(strings::FOOTER_INPUT_OVERRIDE));
    s.play(KEYS, &[0x90, 61, 64]);
    quiet(&mut s);
    assert_eq!(state_of(&s, 3), WireCueState::Idle);
    override_switch(&mut s, words::OVERRIDE_VOICE_IN, |m| m.voice_input_disabled);
    s.play(KEYS, &[0x90, 61, 64]);
    until_state(&mut s, 3, WireCueState::Running);
}

fn common_set(n: u128, property: CueProperty) -> Command {
    openlab_app::cues::set(cue_id(n), property)
}

const CTRL_SHIFT: Modifiers = Modifiers {
    shift: true,
    ..CTRL
};

/// The Warnings page's row whose words hold `words`, by its place.
fn warning_row(s: &Screen, words: &str) -> Option<eframe::egui::Rect> {
    s.h.query_all_by_label_contains(words)
        .find(|n| n.accesskit_node().role() == Role::Row)
        .map(|n| n.rect())
}

/// A cue with no file is listed on the status window's Warnings page, which Workspace Status
/// opens; choosing the row selects the cue; Hide takes it off the list until Show hidden.
#[test]
fn workspace_status_lists_a_broken_cue_and_hides_it() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("audio"));
    s.menu(strings::menu::CUES, &strings::menu::new_cue("wait"));
    s.until("two cues", |s| {
        s.store().workspace().cue_lists[0].cues.len() == 2
    });
    let audio = s.store().workspace().cue_lists[0].cues[0].clone();
    let audio_title = openlab_app::cues::title(s.store(), &audio);
    s.key(CTRL_SHIFT, Key::W);
    s.until("the status window", |s| s.window().warnings_open);
    assert!(s.shows("Workspace Status: "));
    assert!(s.shows(strings::WARNINGS_ONE));
    let no_file = "No file is chosen";
    let row = warning_row(&s, no_file).expect("the broken cue's row");
    assert_ne!(s.selected(), std::slice::from_ref(&audio_title));
    s.click_at(row.center(), NONE);
    s.settle();
    assert_eq!(s.selected(), [audio_title]);
    // View > Warnings with the window open keeps it open, on its Warnings page.
    s.key(CTRL, Key::B);
    s.settle();
    assert!(s.window().warnings_open);

    s.click(strings::WARNINGS_HIDE);
    s.settle();
    assert!(s.shows("1 warning (1 hidden)"));
    assert!(warning_row(&s, no_file).is_none());
    s.click(strings::WARNINGS_SHOW_HIDDEN);
    s.settle();
    assert!(warning_row(&s, no_file).is_some());
}

/// A GO on a broken cue is refused by the engine: the Warnings page tells it on that cue's own
/// row, under the words of its problem, not as a row of its own.
#[test]
fn the_warnings_page_tells_a_refusal_on_the_broken_cues_row() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("audio"));
    s.until("a cue", |s| {
        s.store().workspace().cue_lists[0].cues.len() == 1
    });
    s.key(CTRL_SHIFT, Key::W);
    s.until("the status window", |s| s.window().warnings_open);
    s.key(NONE, Key::Space);
    s.until("a refusal", |s| {
        s.store()
            .runtime_warnings
            .iter()
            .any(|w| matches!(w, openlab_core::protocol::WireWarning::CueBroken { .. }))
    });
    s.settle();
    let rows = openlab_app::ui::warnings::rows(s.store());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].broken);
    assert!(rows[0].detail.starts_with("No file is chosen yet."));
    assert!(rows[0].detail.ends_with(&strings::problems::refused(1)));
    assert!(s.shows(strings::WARNINGS_ONE));
    assert!(warning_row(&s, "It was asked to start while it had a problem").is_some());
}

/// The Logs page lists the engine's records; a search that matches none says so, and Empty
/// Log empties the page.
#[test]
fn the_logs_page_searches_and_empties() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::CUES, &strings::menu::new_cue("wait"));
    s.key(CTRL_SHIFT, Key::W);
    s.click(strings::STATUS_LOGS);
    s.until("a record", |s| !s.store().log.is_empty());
    s.settle();
    assert!(!s.shows(strings::LOG_EMPTY));
    assert!(!s.shows(strings::LOG_EMPTY_FILTERED));
    // Its time is the computer's own, as a clock in the room has it.
    let ms = s.store().log[0].1.time_ms;
    let zone = openlab_app::local_time::utc_offset_at(ms / 1_000).expect("the computer's zone");
    let minutes = (ms / 60_000 + zone / 60).rem_euclid(24 * 60);
    let at = format!("{:02}:{:02}:", minutes / 60, minutes % 60);
    let words = s.drawn_words();
    assert!(
        words.iter().any(|(w, ..)| w.starts_with(&at)),
        "{at} {words:?}"
    );
    s.click(strings::LOG_SEARCH);
    s.type_text("no record says this");
    s.settle();
    assert!(s.shows(strings::LOG_EMPTY_FILTERED));
    // The cross at the box's end empties it, and is gone with the words.
    s.click(strings::SEARCH_CLEAR);
    s.settle();
    assert!(!s.shows(strings::LOG_EMPTY_FILTERED));
    assert!(!s.shows(strings::SEARCH_CLEAR));
    s.click(strings::LOG_CLEAR);
    s.settle();
    assert!(s.shows(strings::LOG_EMPTY));
    // The engine's records are kept: only the page was emptied.
    assert!(!s.store().log.is_empty());
}

/// What the tests that send OSC stand on: a port another program holds is passed over for one the
/// workspace does listen on, and nothing warns of it any more.
#[test]
fn a_port_for_osc_that_is_taken_is_passed_over_for_one_the_workspace_listens_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, common::Look::default(), dir);
    s.click("New Workspace");
    s.until("a workspace", |s| !s.h.state().windows().is_empty());
    let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let held = taken.local_addr().unwrap().port();
    let port = s.osc_port_from(held);
    assert_ne!(port, held);
    assert_eq!(s.store().workspace().settings.osc_port, port);
    let warned = format!("{:?}", s.store().runtime_warnings);
    assert!(!warned.contains("could not listen"), "{warned}");
}

/// The Logs page is on its newest record in every picture drawn while OSC floods in, more of it
/// than a page holds; a list scrolled up stays there, and opening the page again goes to the end.
#[test]
fn the_logs_page_shows_the_newest_record_while_messages_flood_in() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, common::Look::default(), dir);
    s.click("New Workspace");
    s.until("a workspace", |s| !s.h.state().windows().is_empty());
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = s.osc_port();
    s.edit(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::LogOscIn { value: true },
    });
    s.key(CTRL_SHIFT, Key::W);
    s.click(strings::STATUS_LOGS);
    s.settle();
    let flood = |from: u32, to: u32| {
        for n in from..to {
            let mut packet = format!("/flood/{n}/end").into_bytes();
            packet.resize((packet.len() / 4 + 1) * 4, 0);
            packet.extend_from_slice(b",\0\0\0");
            socket.send_to(&packet, ("127.0.0.1", port)).unwrap();
        }
    };
    let last = |s: &Screen| s.store().log.back().map(|(_, e)| e.message.clone());
    let drawn = |s: &Screen, words: &str| s.drawn_words().iter().any(|(w, ..)| w == words);
    let has = |s: &Screen, n: u32| last(s).is_some_and(|m| m.contains(&format!("/flood/{n}/end")));
    // Fifty of one sender are logged in ten seconds, and 32 can wait to be.
    for batch in 0..5 {
        flood(batch * 8, batch * 8 + 8);
        s.until("the batch", |s| {
            let newest = last(s).unwrap();
            // Before the flood it can be a warning of a port that was taken, cut to its column.
            let flooded = newest.contains("/flood/");
            assert!(!flooded || drawn(s, &newest), "not in view: {newest}");
            has(s, batch * 8 + 7)
        });
    }

    let row =
        s.h.get_by_role_and_label(Role::Row, &last(&s).unwrap())
            .rect();
    s.h.hover_at(row.center());
    s.h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 600.0),
        modifiers: NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    s.settle();
    assert!(!drawn(&s, &last(&s).unwrap()), "scrolled up");
    flood(40, 45);
    s.until("more", |s| has(s, 44));
    assert!(!drawn(&s, &last(&s).unwrap()), "it stays where it was put");
    s.click(strings::STATUS_INFO);
    s.click(strings::STATUS_LOGS);
    s.settle();
    assert!(drawn(&s, &last(&s).unwrap()), "opened on the newest");
}

/// The Info page names the workspace, its id with Copy, and says it has no file yet.
#[test]
fn the_info_page_shows_and_copies_the_workspace_id() {
    let mut s = Screen::workspace();
    s.key(CTRL_SHIFT, Key::W);
    s.click(strings::STATUS_INFO);
    s.settle();
    let id = s.store().workspace().id.to_string().to_uppercase();
    assert!(s.shows(&format!("{} {id}", strings::STATUS_ID)));
    assert!(s.shows(&format!(
        "{} {}",
        strings::STATUS_FILE,
        strings::STATUS_NOT_SAVED
    )));
    // One event a frame: the harness keeps only the last event's output, where the copy is.
    let at = s.at(strings::STATUS_COPY).center();
    s.h.event(eframe::egui::Event::PointerMoved(at));
    s.frame();
    for pressed in [true, false] {
        s.h.event(eframe::egui::Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        });
        s.frame();
    }
    assert_eq!(s.clipboard, id);
}

/// About openLab opens a window with the app's name, version and licence; Esc closes it.
#[test]
fn about_opens_from_the_tools_menu_and_esc_closes_it() {
    let mut s = Screen::workspace();
    s.menu(strings::menu::HELP, strings::menu::ABOUT);
    s.until("the About window", |s| s.window().about_open);
    assert!(s.shows(strings::ABOUT_DESCRIPTION));
    assert!(s.shows(&strings::about_version(env!("CARGO_PKG_VERSION"))));
    assert!(s.shows(strings::ABOUT_LICENCE));
    s.key(NONE, Key::Escape);
    s.settle();
    assert!(!s.window().about_open);
}

/// Types in a field and leaves the typing unfinished.
fn left_typing(s: &mut Screen, field: &str, text: &str) {
    let at = s.h.get_by_role_and_label(Role::TextInput, field).rect();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text(text);
}

/// The workspace window's close button, which takes the keys from no field of another window.
fn close_workspace(s: &mut Screen) {
    let root = egui::ViewportId::ROOT;
    let input = s.h.input_mut();
    let info = input.viewports.get_mut(&root).unwrap();
    info.events.push(egui::ViewportEvent::Close);
    s.frame();
}

#[test]
fn closing_keeps_what_is_still_typed_in_the_settings_and_stops_once_at_what_is_refused() {
    let mut s = settings(words::PAGE_OSC_CONTROLS);
    left_typing(&mut s, "GO", "not an address");
    close_workspace(&mut s);
    s.settle();
    s.settle();
    assert_eq!(s.h.state().windows().len(), 1, "refused: it stays");
    assert!(s.window().settings.problem.is_some());
    assert!(!s.shows(strings::UNSAVED_TEXT));

    // Asked again with nothing typed, nothing holds it.
    go_to(&mut s, strings::PAGE_GENERAL);
    go_to(&mut s, words::PAGE_OSC_CONTROLS);
    left_typing(&mut s, "GO", "/show/go");
    close_workspace(&mut s);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
}

/// An address typed in the settings that only the engine refuses stops a Quit and a Close once too, and
/// the settings window says why; Save, which takes nothing typed there, goes on.
#[test]
fn a_setting_the_engine_refuses_holds_back_close_and_quit() {
    let mut s = settings(words::PAGE_NETWORK);
    s.click(words::NEW_DESTINATION);
    s.settle();
    let at = s.store().workspace().network_patches.len() - 1;
    let field = words::row_field(words::COL_HOST, at);
    for quit in [true, false] {
        left_typing(&mut s, &field, &"h".repeat(300));
        if quit {
            s.key_unanswered(CTRL, Key::Q);
        } else {
            close_workspace(&mut s);
        }
        s.settle();
        s.settle();
        assert!(!s.h.state().has_ended() && !s.shows(strings::UNSAVED_TEXT));
        assert_eq!(s.h.state().windows().len(), 1, "quit {quit}");
        assert!(s.window().settings.problem.is_some(), "it is said");
    }
    s.key_unanswered(CTRL, Key::Q);
    s.until("nothing typed holds it", |s| s.shows(strings::UNSAVED_TEXT));
}

#[test]
fn closing_keeps_what_is_still_typed_in_a_stage_editor() {
    let mut s = stage_editor();
    left_typing(&mut s, words::COL_LAYER, "3");
    assert_ne!(s.store().workspace().stages[0].layer, 3);
    close_workspace(&mut s);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    assert_eq!(s.store().workspace().stages[0].layer, 3);
}

#[test]
fn show_mode_comes_on_at_the_first_ask_and_leaves_an_editors_typing() {
    let mut s = stage_editor();
    s.key(CTRL, Key::Comma);
    while s.window().settings_open {
        s.click(words::DONE);
        s.settle();
    }
    left_typing(&mut s, words::COL_LAYER, "3");
    let layer = s.store().workspace().stages[0].layer;
    s.key_unanswered(
        Modifiers {
            shift: true,
            ..CTRL
        },
        Key::CloseBracket,
    );
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    assert_eq!(s.store().workspace().stages[0].layer, layer);
}

#[test]
fn show_mode_leaves_a_patch_editors_typing_too() {
    let mut s = settings(words::PAGE_AUDIO);
    let name = s.store().workspace().patches[0].name.clone();
    s.until("the devices", |s| s.window().settings.devices.is_some());
    s.click(&words::patch_edit_for(&name));
    s.settle();
    s.click(words::TAB_CUE_OUTPUTS);
    s.settle();
    s.key(CTRL, Key::Comma);
    // Both windows have a Done: the settings window's is the one that closes it.
    let done = s.h.query_all_by_label(words::DONE);
    for at in done.map(|n| n.rect().center()).collect::<Vec<_>>() {
        if s.window().settings_open {
            s.click_at(at, NONE);
            s.settle();
        }
    }
    assert!(!s.window().settings_open);
    left_typing(&mut s, &words::output_name(0), "Sub");
    s.key_unanswered(
        Modifiers {
            shift: true,
            ..CTRL
        },
        Key::CloseBracket,
    );
    s.until("Show Mode", |s| s.store().document.show_mode);
    s.settle();
    assert_ne!(s.store().workspace().patches[0].outputs[0].name, "Sub");
}

#[test]
fn closing_keeps_what_is_still_typed_in_a_list_windows_cell() {
    let mut s = Screen::workspace();
    s.add_waits(&[5.0, 6.0, 7.0]);
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::OPEN_IN_WINDOW);
    s.settle();
    let names = |s: &Screen| [1, 2, 3].map(|i| s.store().cue(cue_id(i)).unwrap().name.clone());
    let before = names(&s);
    let title = openlab_app::cues::title(s.store(), s.store().cue(cue_id(2)).unwrap());
    // The list window's row is the lower of the two drawn.
    let at = common::all_at(&s, &title);
    s.click_at(at.last().unwrap().center(), NONE);
    s.settle();
    s.key(NONE, Key::Q);
    s.key_down(CTRL, Key::A, false);
    s.type_text("typed here");
    close_workspace(&mut s);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    let mut expected = before;
    expected[1] = "typed here".to_owned();
    assert_eq!(names(&s), expected);
}

#[test]
fn closing_keeps_what_is_still_typed_in_a_cue_lists_field() {
    let mut s = Screen::workspace();
    s.click(strings::action(Action::ToggleSidebar));
    let list = s.store().workspace().cue_lists[0].name.clone();
    s.settle();
    // The sidebar's row for the list, which shows it in the inspector.
    let row = (s.drawn().into_iter())
        .filter(|(words, _)| *words == list)
        .map(|(_, rect)| rect)
        .next_back();
    s.click_at(row.unwrap().center(), NONE);
    s.settle();
    left_typing(&mut s, "Name", "Act two");
    close_workspace(&mut s);
    s.until("the save question", |s| s.shows(strings::UNSAVED_TEXT));
    assert_eq!(s.store().workspace().cue_lists[0].name, "Act two");
}

/// A row's remove button is that row's from the press on, though a row above it goes before the
/// button comes up.
#[test]
fn a_press_on_a_destinations_remove_button_is_that_ones_though_the_rows_move() {
    let mut s = settings(words::PAGE_NETWORK);
    while s.store().workspace().network_patches.len() < 3 {
        s.click(words::NEW_DESTINATION);
        s.settle();
    }
    let ids = |s: &Screen| -> Vec<_> {
        let patches = &s.store().workspace().network_patches;
        patches.iter().map(|p| p.id).collect()
    };
    let before = ids(&s);
    let at = (s.h.query_all_by_label(words::REMOVE))
        .nth(1)
        .unwrap()
        .rect()
        .center();
    s.button(at, true);
    s.edit(Command::RemoveNetworkPatch {
        id: before[0],
        even_if_used: true,
    });
    s.button(at, false);
    s.settle();
    assert_eq!(ids(&s), before[2..]);
}

fn at_field(s: &Screen, name: &str) -> egui::Pos2 {
    let field = s.h.get_by_role_and_label(Role::TextInput, name);
    field.rect().center()
}

/// A click from one field to another ends the typing in the first, as the Mac's fields do: what was
/// typed there is kept.
#[test]
fn a_typed_setting_is_kept_when_the_next_field_is_clicked() {
    let mut s = settings(strings::PAGE_GENERAL);
    left_typing(&mut s, words::GO_INTERVAL, "1.5");
    let at = at_field(&s, words::PANIC_TIME);
    s.click_at(at, NONE);
    s.settle();
    let now = s.store().workspace().settings.min_go_interval;
    assert_eq!(
        now, 1.5,
        "the field above, left by a click on the one below"
    );
}

/// The same, for the field above the one typed in.
#[test]
fn a_typed_setting_is_kept_when_the_field_above_is_clicked() {
    let mut s = settings(strings::PAGE_GENERAL);
    left_typing(&mut s, words::PANIC_TIME, "4");
    let at = at_field(&s, words::GO_INTERVAL);
    s.click_at(at, NONE);
    s.settle();
    let now = s.store().workspace().settings.panic_duration;
    assert_eq!(
        now, 4.0,
        "the field below, left by a click on the one above"
    );
}

/// The same with no press at all, as a screen reader puts the caret in another field.
#[test]
fn a_typed_setting_is_kept_when_a_screen_reader_goes_to_the_field_above() {
    let mut s = settings(strings::PAGE_GENERAL);
    left_typing(&mut s, words::PANIC_TIME, "4");
    s.h.get_by_role_and_label(Role::TextInput, words::GO_INTERVAL)
        .focus();
    s.frame();
    s.settle();
    assert_eq!(s.store().workspace().settings.panic_duration, 4.0);
}

#[test]
fn a_destinations_port_typed_is_kept_when_its_address_is_clicked() {
    let mut s = settings(words::PAGE_NETWORK);
    s.click(words::NEW_DESTINATION);
    s.settle();
    let at = s.store().workspace().network_patches.len() - 1;
    let port = words::row_field(words::COL_PORT, at);
    left_typing(&mut s, &port, "8000");
    let host = at_field(&s, &words::row_field(words::COL_HOST, at));
    s.click_at(host, NONE);
    s.settle();
    assert_eq!(s.store().workspace().network_patches[at].port, 8000);
}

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
    left_typing(&mut s, &words::output_level(0), "-12");
    let next = at_field(&s, &words::output_level(1));
    s.click_at(next, NONE);
    s.settle();
    assert_eq!(s.store().workspace().patches[0].outputs[0].level_db, -12.0);
}

#[test]
fn a_region_height_typed_is_kept_when_the_width_is_clicked() {
    let mut s = settings(words::PAGE_VIDEO);
    let stage = s.store().workspace().stages[0].name.clone();
    s.click(&words::edit_named(&stage));
    s.settle();
    left_typing(&mut s, words::REGION_HEIGHT, "540");
    let at = at_field(&s, words::REGION_WIDTH);
    s.click_at(at, NONE);
    s.settle();
    assert_eq!(s.store().workspace().stages[0].regions[0].height, 540);
}

/// With the shape kept, a typed width moves the height too: Tab then goes to a height that shows
/// that, and leaves both as they are.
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
    left_typing(&mut s, words::REGION_WIDTH, "960");
    s.key(NONE, Key::Tab);
    s.settle();
    assert_eq!(size(&s), (960, 540), "the width typed, the height with it");
    s.key(NONE, Key::Tab);
    s.settle();
    assert_eq!(size(&s), (960, 540), "nothing was typed in the height");
}

/// The level goes to the engine as the fader moves, one undo step a drag.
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
    s.h.event(egui::Event::PointerMoved(from));
    s.frame();
    s.h.event(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: NONE,
    });
    s.frame();
    // A new reading of the devices takes the old one's place, at another address.
    let read = |s: &Screen| s.window().settings.devices.as_ref().map(|d| d.as_ptr());
    for y in [10.0, 20.0, 30.0] {
        let was = read(&s);
        s.h.event(egui::Event::PointerMoved(egui::Pos2::new(
            from.x,
            from.y + y,
        )));
        s.frame();
        s.settle();
        assert_eq!(read(&s), was, "a level is no reason to read the devices");
    }
    let during = level(&s);
    let end = egui::Pos2::new(from.x, from.y + 30.0);
    s.h.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: NONE,
    });
    s.frame();
    s.settle();
    assert_ne!(level(&s), before, "the drag moved the fader");
    assert_ne!(during, before, "the level while the fader is held");
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(level(&s), before, "one undo step");
}

/// The open page says what it would say if it were shown anew.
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
    go_to(&mut s, words::PAGE_AUDIO_INPUTS);
    go_to(&mut s, words::PAGE_AUDIO);
    s.settle();
    let again = playable(&s).unwrap();
    assert_ne!(again, before, "the loss is known to the engine");
    assert_eq!(open, again, "the page as it stood open");
}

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
        .rfind(|n| n.accesskit_node().role() != Role::ComboBox)
        .unwrap()
        .rect()
        .center();
    s.click_at(pick, NONE);
    s.settle();
    assert_eq!(
        popup_text(&s, &row),
        words::SYSTEM_OUTPUT,
        "{}",
        popup_text(&s, &first)
    );
    let at = s.h.query_all_by_label(words::REMOVE).nth(1).unwrap().rect();
    s.click_at(at.center(), NONE);
    s.settle();
    assert_eq!(s.store().workspace().patches.len(), 1);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(s.store().workspace().patches.len(), 2, "undone");
    let open = popup_text(&s, &row);
    // The page left and shown again reads them anew.
    go_to(&mut s, words::PAGE_AUDIO_INPUTS);
    go_to(&mut s, words::PAGE_AUDIO);
    assert_eq!(
        popup_text(&s, &row),
        words::SYSTEM_OUTPUT,
        "the engine has it so"
    );
    assert_eq!(open, words::SYSTEM_OUTPUT, "the page as it stood open");
}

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
    s.until("the next reading", |s| s.shows(SECOND));
}

/// The settings window dragged to its least width, which is the Mac's.
fn narrowed(s: &mut Screen) {
    narrowed_to(s, Which::of(Tool::Settings), 808.0);
}

/// Window `which` dragged as narrow as it goes, which is `least`.
fn narrowed_to(s: &mut Screen, which: Which, least: f32) {
    let id = eframe::egui::Id::unique(("tool window", s.window().key.0, which));
    let frame = s.h.ctx.memory(|m| m.area_rect(id)).unwrap();
    let corner = frame.max - egui::vec2(2.0, 2.0);
    s.drag(corner, corner - egui::vec2(frame.width() - least, 0.0));
    s.settle();
    let width = s.h.ctx.memory(|m| m.area_rect(id)).unwrap().width();
    assert!((width - least).abs() < 2.0, "{width}");
}

/// In the least stage editor a region's route menu shows no route, and a short route with its display,
/// whole, as on the Mac.
#[test]
fn a_regions_route_reads_whole_in_the_least_stage_editor() {
    let mut s = stage_editor();
    let stage = s.store().workspace().stages[0].id.0.as_u128();
    let which = Which::part(Tool::StageEditor, stage);
    narrowed_to(&mut s, which, which.tool.spec().least.x);
    let route = s.store().workspace().routes[0].clone();
    let title = s.store().route_title(&route);
    // As long as "Output 1 (Virtual V1)", there being no display here.
    assert_eq!(title, "Output 1 (no display)");
    let on =
        |s: &Screen, x: f32, y: f32| canvas_point(s, words::CANVAS, (1920.0, 1080.0), 12.0, (x, y));
    s.click(words::MODE_DRAW);
    s.settle();
    let (from, to) = (on(&s, 0.0, 0.0), on(&s, 0.25, 0.5));
    s.drag(from, to);
    s.settle();
    let drawn: Vec<String> = s.drawn().into_iter().map(|(text, _)| text).collect();
    for whole in [title.as_str(), words::NO_ROUTE] {
        assert!(drawn.iter().any(|t| t == whole), "{whole}: {drawn:?}");
    }
}

/// A patch's name has room for a few words, and one emptied says the patch is untitled: in both
/// pages' fields, in the patch editor's field and title, among the patches to copy from and in
/// warnings.
#[test]
fn a_patch_with_no_name_says_it_is_untitled_wherever_it_is_named() {
    use openlab_app::strings::problems::Item;
    let untitled = words::UNTITLED_PATCH;
    let said = |s: &Screen| s.drawn().iter().filter(|(t, _)| t == untitled).count();
    let mut s = settings(words::PAGE_AUDIO);
    narrowed(&mut s);
    let field = words::row_field(words::COL_NAME, 0);
    let width = s.h.get_by_role_and_label(Role::TextInput, &field).rect();
    // The words' box inside a field 130 wide.
    assert!(width.width() >= 117.0, "{width:?}");
    s.click(words::NEW_PATCH);
    s.settle();
    for patch in s.store().workspace().patches.clone() {
        let property = openlab_core::PatchProperty::Name {
            value: String::new(),
        };
        s.edit(Command::SetPatchProperty {
            id: patch.id,
            property,
        });
    }
    s.settle();
    assert_eq!(said(&s), 2, "both rows of Audio Outputs");
    let id = s.store().workspace().patches[0].id;
    for item in [Item::Patch(id), Item::Any(id.0)] {
        let label = openlab_app::ui::warnings::labeler(s.store());
        assert_eq!(label(item), untitled);
    }
    click_nth(&mut s, &words::patch_edit_for(untitled), 0);
    assert!(s.shows(&words::patch_editor_title(untitled)));
    assert!(said(&s) > 2, "the editor's name field");
    s.click(words::COPY_ROUTING);
    assert!(s.shows(&words::copy_from(untitled)));

    let mut s = settings(words::PAGE_AUDIO_INPUTS);
    s.click(words::NEW_INPUT_PATCH);
    s.settle();
    let id = s.store().workspace().input_patches[0].id;
    let property = openlab_core::InputPatchProperty::Name {
        value: String::new(),
    };
    s.edit(Command::SetInputPatchProperty { id, property });
    s.settle();
    assert_eq!(said(&s), 1, "the row of Audio Inputs");
    let label = openlab_app::ui::warnings::labeler(s.store());
    assert_eq!(label(Item::InputPatch(id)), untitled);
}

/// In the least window every action of the key map is named on one line, as on the Mac, its key
/// taken off by a small cross.
#[test]
fn the_key_map_names_each_action_on_one_line() {
    let mut s = settings(words::PAGE_KEYS);
    narrowed(&mut s);
    let line = s.h.get_by_role_and_label(Role::Label, "GO").rect().height();
    let slots = s.store().workspace().settings.hotkeys.slots();
    for (slot, _) in slots {
        let name = words::transport_key(slot);
        let label = (s.h.query_all_by_label(name))
            .find(|n| n.accesskit_node().role() == Role::Label)
            .unwrap_or_else(|| panic!("{name} is not named"));
        assert!(label.rect().height() <= line, "{name} wraps");
    }
    assert_eq!(
        words::transport_key("pause_resume_selected"),
        "Toggle Selected Pause"
    );
    assert_eq!(words::transport_key("cycle_target_type"), "Target type");
    let captures: Vec<_> = (s.h.query_all_by_label(words::CAPTURE))
        .map(|n| n.rect())
        .collect();
    for cross in s.h.query_all_by_label(words::CLEAR) {
        let cross = cross.rect();
        assert!(cross.width() <= 16.0, "{cross:?}");
        let level = |c: &egui::Rect| (c.center().y - cross.center().y).abs() < 0.6;
        assert!(
            captures.iter().any(level),
            "{cross:?} is level with no Capture"
        );
    }
}

/// At the least window a route's name keeps room for a short name, as on the Mac.
#[test]
fn a_route_name_keeps_its_room_at_the_least_window() {
    let mut s = settings(words::PAGE_VIDEO_OUTPUTS);
    narrowed(&mut s);
    let routes = s.store().workspace().routes.len();
    s.click(words::NEW_ROUTE);
    s.settle();
    s.click(words::ADD_ROUTE_NONE);
    s.until("the route", |s| {
        s.store().workspace().routes.len() == routes + 1
    });
    s.settle();
    let field = words::row_field(words::COL_NAME, routes);
    let field = s.h.get_by_role_and_label(Role::TextInput, &field).rect();
    // "Screen left" and the like: the words' box inside a field of the column less the icon's 20.
    assert!(field.width() >= 52.0, "{field:?}");
}

/// Two things asked at once, a dialog over the settings window and a question over the workspace:
/// the stages cover again only once both are answered. Runs with the stage host where it is built
/// (the video job), which says in the show log what its window does.
#[test]
fn the_stages_stand_back_until_the_last_of_two_questions_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    let host = common::stage_host().is_some();
    if host {
        // The star: V1 is the main display.
        let displays = ["--virtual-displays", "V1:1920x1080*"];
        launch.arguments.extend(displays.map(String::from));
    }
    let mut s = Screen::starting(launch, common::Look::default(), dir);
    let said = |s: &mut Screen, text: &str| {
        !host || {
            let body = s.request(Request::LogTail { max: Some(100) }).unwrap();
            matches!(body.data, Some(ResultData::LogTail { entries, .. })
                if entries.iter().any(|e| e.message.contains(text)))
        }
    };
    if host {
        s.until("the stage host lists V1", |s| {
            let body = s.request(Request::ListDisplays).unwrap();
            matches!(body.data, Some(ResultData::Displays { displays, .. })
                if displays.iter().any(|d| d.id == "V1"))
        });
    }
    s.click(strings::LAUNCH_NEW);
    s.until("the new workspace", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.until_stages(false);
    s.key(CTRL, Key::Comma);
    go_to(&mut s, words::PAGE_VIDEO_OUTPUTS);
    s.click(words::NEW_ROUTE);
    s.settle();
    s.click(words::ADD_ROUTE_NONE);
    s.until("the route", |s| !s.store().workspace().routes.is_empty());
    let route = s.store().workspace().routes.last().unwrap().name.clone();
    s.click(&words::edit_named(&route));
    s.until_stages(true);
    s.until("the stage's window goes under", |s| {
        said(s, "stands back for the app's question")
    });
    let dialogs = common::all_at(&s, words::CANCEL);
    s.key(CTRL, Key::Q);
    s.until("the question", |s| s.shows(strings::QUIT_PLAYING));
    let own = common::all_at(&s, strings::CANCEL);
    let own = own.iter().find(|at| !dialogs.contains(at)).unwrap();
    s.click_at(own.center(), NONE);
    s.until("one is answered", |s| !s.shows(strings::QUIT_PLAYING));
    assert!(s.shows(words::ROUTE_TITLE));
    s.settle();
    assert_eq!(
        s.h.state().stages_stand_back(),
        Some(true),
        "one is still up"
    );
    assert!(!host || !said(&mut s, "covers its display again"));
    s.click(strings::CANCEL);
    s.until_stages(false);
    s.until("the stage's window covers", |s| {
        said(s, "covers its display again")
    });
}

/// A pre-show Timeline group with a cue set to continue in it is marked broken and plays: as the open
/// cue it still starts by itself, and as the close cue it is still offered.
#[test]
fn an_open_cue_marked_only_for_a_continue_in_it_still_starts() {
    let mut s = Screen::workspace();
    let file = s.dir.path().join("marked.openlab");
    let mut follows = common::cue(2, CueKind::Wait { duration: 30.0 });
    follows.continue_mode = openlab_core::ContinueMode::AutoFollow;
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: openlab_core::GroupMode::Timeline,
        children: vec![follows],
    };
    let at = openlab_core::Position {
        list: s.window().list,
        parent: None,
        index: 0,
    };
    s.edit(Command::AddCue {
        at,
        cue: common::cue(1, kind),
        auto_number: true,
    });
    saved_with_open_cue_1(&mut s, &file);

    s.open_recent("marked");
    s.until("the open cue plays", |s| {
        !s.h.state().windows().is_empty() && open_cue_state(s) == WireCueState::Running
    });
    assert_eq!(s.store().problems(cue_id(2)).len(), 1);
    assert!(!notices(&s).contains(&strings::open_cue_broken("1")));
    let store = s.store();
    assert!(!store.cannot_play(store.cue(cue_id(1)).unwrap()));
}

/// The app started on this computer with the tick for newer versions as it is kept in `dir`, with a workspace
/// open where `workspace`, and the list of releases ready to answer with `tags`.
fn started_with(tick: bool, workspace: bool, tags: &[&str], dir: tempfile::TempDir) -> Screen {
    let mut prefs = openlab_app::prefs::Prefs::load(dir.path());
    prefs.set_tell_updates(tick);
    let mut s = Screen::with(common::Look::default(), dir);
    if !tags.is_empty() {
        s.releases.borrow_mut().next(tags);
    }
    if workspace {
        s.click("New Workspace");
        s.until("the workspace", |s| !s.h.state().windows().is_empty());
        s.settle();
    }
    s
}

/// Some seconds go by.
fn seconds(s: &mut Screen, seconds: u64) {
    s.pass(seconds);
    for _ in 0..3 {
        s.frame();
    }
}

/// The app ends: a folder with what it keeps on this computer, for its next start.
fn next_start(s: Screen) -> tempfile::TempDir {
    let old = s.killed();
    let dir = tempfile::tempdir().unwrap();
    let kept = "openLab/windows-app.json";
    std::fs::create_dir_all(dir.path().join("openLab")).unwrap();
    std::fs::copy(old.path().join(kept), dir.path().join(kept)).unwrap();
    dir
}

fn look_by_hand(s: &mut Screen) {
    s.menu(strings::menu::HELP, up::LOOK);
    s.frame();
}

fn asks(s: &Screen) -> usize {
    s.releases.borrow().asked
}

use openlab_app::strings::updates as up;

/// U1: a fresh install, a new release out -> start and wait: nothing is asked, nothing shown, and the box in
/// Preferences is off.
#[test]
fn off_until_chosen() {
    // No answer is ready: a request would fail the test.
    let mut s = Screen::workspace();
    seconds(&mut s, 15);
    seconds(&mut s, 86_400);
    assert_eq!(asks(&s), 0);
    assert!(!s.shows(up::OPEN_PAGE));
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the window", |s| s.shows(up::TELL));
    let ticked = |s: &Screen| {
        let tick = s.h.get_by_role_and_label(Role::CheckBox, up::TELL);
        tick.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(!ticked(&s));
    s.click(up::TELL);
    assert!(ticked(&s));
    assert!(openlab_app::prefs::Prefs::load(s.dir.path()).tell_updates());
    // Ticked now, it looks after the next start.
    seconds(&mut s, 60);
    assert_eq!(asks(&s), 0);
}

/// U2: ticked, a newer release -> some seconds after the start the notice names it, the keys stay where they are
/// and Space is GO. Its page is opened by its button. Left out it is not told of again, but the next one is.
#[test]
fn on_it_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = started_with(true, true, &["v0.2.0", "v0.1.0"], dir);
    s.add_waits(&[1.0, 30.0]);
    s.key(NONE, Key::ArrowUp);
    seconds(&mut s, 9);
    assert_eq!(asks(&s), 0, "not at once");
    // A name is being typed as it comes.
    s.key(NONE, Key::N);
    s.key(CTRL, Key::A);
    s.type_text("Stand");
    let (selected, typing) = (s.selected(), s.h.ctx.memory(|m| m.focused()));
    assert!(typing.is_some());
    seconds(&mut s, 2);
    assert_eq!(asks(&s), 1);
    assert!(s.shows(&up::is_out("0.2.0")));
    assert!(s.h.state().question().is_none(), "no dialog");
    assert_eq!(s.h.ctx.memory(|m| m.focused()), typing, "the caret stays");
    assert_eq!(s.selected(), selected);
    s.type_text(" by");
    s.key(NONE, Key::Enter);
    s.until("the name", |s| {
        s.row_names().iter().any(|n| n.contains("Stand by"))
    });
    // A press as it comes chooses nothing; a moment later it does.
    let open = s.at(up::OPEN_PAGE).center();
    s.click_at(open, NONE);
    assert!(s.releases.borrow().opened.is_empty());
    for _ in 0..60 {
        s.frame();
    }
    s.click(up::OPEN_PAGE);
    assert_eq!(
        s.releases.borrow().opened,
        ["https://github.com/jamiejcole/openLab/releases/tag/v0.2.0"]
    );
    assert!(!s.shows(&up::is_out("0.2.0")));
    s.settle();

    // The same day it is not asked again; the next day it is, and told, until it is left out.
    let mut s = started_with(true, true, &[], next_start(s));
    seconds(&mut s, 12);
    assert_eq!(asks(&s), 0);
    let mut s = started_with(true, true, &["v0.2.0"], next_start(s));
    s.releases.borrow_mut().day = 1;
    s.add_waits(&[1.0, 30.0]);
    seconds(&mut s, 12);
    assert!(s.shows(&up::is_out("0.2.0")));
    for _ in 0..60 {
        s.frame();
    }
    s.click(up::LEAVE_OUT);
    assert!(!s.shows(&up::is_out("0.2.0")));
    let mut s = started_with(true, true, &["v0.2.0"], next_start(s));
    s.releases.borrow_mut().day = 2;
    seconds(&mut s, 12);
    assert_eq!(asks(&s), 1);
    assert!(!s.shows(up::OPEN_PAGE));
    let mut s = started_with(true, true, &["v0.2.1", "v0.2.0"], next_start(s));
    s.releases.borrow_mut().day = 3;
    s.add_waits(&[1.0, 30.0]);
    seconds(&mut s, 12);
    assert!(s.shows(&up::is_out("0.2.1")));
    // Space is GO with the notice up, and the show it starts takes the notice away.
    s.key(NONE, Key::ArrowUp);
    s.key(NONE, Key::Space);
    s.until("a cue plays", |s| s.store().active().next().is_some());
    assert!(!s.shows(&up::is_out("0.2.1")));
}

/// With no workspace open the notice is at the launcher's foot, over none of its rows.
#[test]
fn the_launcher_says_so_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = started_with(true, false, &["v0.2.0"], dir);
    let before = s.at("New Workspace");
    seconds(&mut s, 12);
    assert!(s.shows(&up::is_out("0.2.0")));
    assert_eq!(s.at("New Workspace"), before);
    for _ in 0..60 {
        s.frame();
    }
    s.click(up::NOT_NOW);
    assert!(!s.shows(&up::is_out("0.2.0")));
    s.click("New Workspace");
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    assert!(!s.shows(&up::is_out("0.2.0")), "put away in every window");
}

/// U3: the box off -> the menu item says that a newer one is out, that this is the newest, or that it could not
/// look. The app is usable meanwhile, and chosen twice it asks once.
#[test]
fn asked_by_hand() {
    let mut s = started_with(false, true, &[], tempfile::tempdir().unwrap());
    s.releases.borrow_mut().answers.push_back(None);
    look_by_hand(&mut s);
    assert!(s.shows(up::LOOKING));
    look_by_hand(&mut s);
    assert_eq!(asks(&s), 1, "asked once");
    // The keys are the list's: a cue is added while it looks.
    s.key(CTRL, Key::Num3);
    s.settle();
    assert_eq!(s.row_names().len(), 1);
    assert!(s.releases.borrow_mut().answer_late(&["v0.2.0"]));
    s.frame();
    assert!(!s.shows(up::LOOKING));
    assert!(s.shows(&up::is_out("0.2.0")));
    s.click(up::OPEN_PAGE);
    assert_eq!(s.releases.borrow().opened.len(), 1);
    assert!(!s.shows(&up::is_out("0.2.0")));

    s.releases.borrow_mut().next(&["v0.1.0"]);
    look_by_hand(&mut s);
    s.frame();
    assert!(s.shows(up::NEWEST));
    s.click(strings::DISMISS);
    assert!(!s.shows(up::NEWEST));

    let offline = Some(Err("offline".into()));
    s.releases.borrow_mut().answers.push_back(offline);
    look_by_hand(&mut s);
    s.frame();
    assert!(s.shows(up::UNKNOWN));
    s.click(strings::DISMISS);

    // No answer for ten seconds is none; closed before, it is given up.
    s.releases.borrow_mut().answers.extend([None, None]);
    look_by_hand(&mut s);
    seconds(&mut s, 9);
    assert!(s.shows(up::LOOKING));
    seconds(&mut s, 2);
    assert!(s.shows(up::UNKNOWN));
    s.click(strings::DISMISS);
    look_by_hand(&mut s);
    s.click(strings::DISMISS);
    s.frame();
    assert!(!s.releases.borrow_mut().answer_late(&["v0.2.0"]));
    s.frame();
    assert!(!s.shows(&up::is_out("0.2.0")));
    assert_eq!(asks(&s), 5);
}

/// U4: ticked -> Show Mode, or a cue that plays, before it is due: nothing is asked or shown, also once the show
/// is over. An answer that comes after the show began shows nothing. The menu item is off in Show Mode.
#[test]
fn never_in_a_show() {
    let ticked = |tags: &[&str]| started_with(true, true, tags, tempfile::tempdir().unwrap());
    let mut s = ticked(&[]);
    show_mode(&mut s, true);
    seconds(&mut s, 12);
    show_mode(&mut s, false);
    seconds(&mut s, 60);
    assert_eq!(asks(&s), 0);
    assert_eq!(
        openlab_app::prefs::Prefs::load(s.dir.path()).update_day(),
        None,
        "left for the next start"
    );

    let mut s = ticked(&[]);
    s.add_waits(&[30.0]);
    s.key(NONE, Key::Space);
    s.until("a cue plays", |s| s.store().active().next().is_some());
    seconds(&mut s, 12);
    assert_eq!(asks(&s), 0);

    let mut s = ticked(&[]);
    s.releases.borrow_mut().answers.push_back(None);
    seconds(&mut s, 11);
    assert_eq!(asks(&s), 1);
    show_mode(&mut s, true);
    assert!(
        !s.releases.borrow_mut().answer_late(&["v0.2.0"]),
        "given up"
    );
    s.frame();
    assert!(!s.shows(&up::is_out("0.2.0")));
    // The menu item is off; asked for some other way it asks nothing either.
    look_by_hand(&mut s);
    assert_eq!(asks(&s), 1);
    assert!(!s.shows(up::LOOKING));
    show_mode(&mut s, false);
    assert!(!s.shows(&up::is_out("0.2.0")));

    // A window that is up goes as the show comes on.
    s.releases.borrow_mut().next(&["v0.2.0"]);
    look_by_hand(&mut s);
    s.frame();
    assert!(s.shows(&up::is_out("0.2.0")));
    show_mode(&mut s, true);
    assert!(!s.shows(&up::is_out("0.2.0")));
}

/// U5: whatever comes back, there is no notice and the app goes on; asked for by hand it says that it could not
/// look, or that no newer version is out.
#[test]
fn odd_answers() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/updates/cases.json")).unwrap();
    let mut s = started_with(true, true, &[], tempfile::tempdir().unwrap());
    let endless = vec![b' '; openlab_app::updates::MOST_BYTES + 1];
    s.releases.borrow_mut().answers.push_back(Some(Ok(endless)));
    seconds(&mut s, 12);
    assert_eq!(asks(&s), 1);
    assert!(!s.shows(up::OPEN_PAGE));
    let mut odd = 0;
    for case in cases["answers"].as_array().unwrap() {
        if case["says"] == "newer" {
            continue;
        }
        odd += 1;
        let answer = match case.get("text") {
            Some(text) => text.as_str().unwrap().to_owned(),
            None => case["list"].to_string(),
        };
        s.h.state_mut()
            .updates
            .run_as(case["own"].as_str().unwrap());
        let answer = Some(Ok(answer.into_bytes()));
        s.releases.borrow_mut().answers.push_back(answer);
        look_by_hand(&mut s);
        s.frame();
        let says = if case["says"] == "newest" {
            up::NEWEST
        } else {
            up::UNKNOWN
        };
        assert!(s.shows(says), "{}", case["name"]);
        assert!(!s.shows(up::OPEN_PAGE), "{}", case["name"]);
        s.click(strings::DISMISS);
    }
    assert!(odd > 10);
}

/// The stand-in is what keeps the tests off the internet: without an answer ready it fails the test.
#[test]
#[should_panic(expected = "this test has none")]
fn asking_with_no_answer_ready_fails_the_test() {
    let mut s = Screen::workspace();
    look_by_hand(&mut s);
}

/// A letter typed at each end of a template's notes in one visit, with a bold word between them,
/// which stays bold; undone and made again as it is typed; and a word made bold from Edit > Format.
#[test]
fn a_templates_notes_typed_in_at_two_places_keep_the_style_between() {
    use strings::{format as f, menu as m};
    let mut s = settings(words::PAGE_TEMPLATES);
    choose(&mut s, strings::kind("fade"));
    let notes = words::template_field(strings::NOTES);
    let pre_wait = words::template_field(strings::PRE_WAIT);
    let bold = |start| openlab_core::TextRun {
        start,
        length: 3,
        bold: true,
        ..Default::default()
    };
    typed_unanswered(&mut s, &pre_wait, "1.5");
    s.settle();
    s.edit(Command::SetCueTemplateProperty {
        kind: "fade".into(),
        property: CueProperty::Notes {
            value: "one TWO three".into(),
            runs: vec![bold(4)],
        },
    });
    s.settle();
    let stored = |s: &Screen| {
        let template = &s.store().workspace().settings.cue_templates["fade"];
        (template.notes.clone(), template.notes_runs.clone())
    };
    let go_to_field = |s: &mut Screen, name: &str| {
        let at = s.h.get_by_role_and_label(Role::TextInput, name).rect();
        s.click_at(at.center(), NONE);
    };
    go_to_field(&mut s, &notes);
    s.key(NONE, Key::Home);
    s.type_text("A");
    s.key(NONE, Key::End);
    s.type_text("Z");
    // Both letters undone in the field, and made again.
    s.key(CTRL, Key::Z);
    s.key(CTRL, Key::Z);
    s.key(CTRL | Modifiers::SHIFT, Key::Z);
    s.key(CTRL | Modifiers::SHIFT, Key::Z);
    go_to_field(&mut s, &pre_wait);
    s.settle();
    assert_eq!(stored(&s), ("Aone TWO threeZ".into(), vec![bold(5)]));

    // The visit is one undo step of the settings window's.
    s.key(NONE, Key::Enter);
    s.key(CTRL, Key::Z);
    s.settle();
    assert_eq!(stored(&s), ("one TWO three".into(), vec![bold(4)]));

    // The menu acts on the word selected.
    go_to_field(&mut s, &notes);
    s.key(NONE, Key::Home);
    for _ in 0..3 {
        s.key(Modifiers::SHIFT, Key::ArrowRight);
    }
    s.click(m::EDIT);
    s.choose_in_menu(&[f::FORMAT, f::FONT]);
    s.click_at(s.menu_row(f::BOLD).row.center(), NONE);
    s.settle();
    go_to_field(&mut s, &pre_wait);
    s.settle();
    assert_eq!(stored(&s), ("one TWO three".into(), vec![bold(0), bold(4)]));
}
