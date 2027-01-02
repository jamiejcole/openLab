// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Working on one show from two computers (NET-06), by what the operators do: the app on each,
//! drawn without a screen over a real engine of its own, the second joined to the first one's
//! show over the loopback.

mod common;
#[cfg(unix)]
#[path = "collab/stills.rs"]
mod stills;

use std::cell::RefCell;
use std::rc::Rc;

use common::{Look, Screen, cue_id, launch_as, launch_finding, launch_on, wav, wave_columns};
use eframe::egui::{
    self, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Role, ViewportId, ViewportInfo,
};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::client::{Doc, DocKey, Failure};
use openlab_app::cues::Field;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::store::Store;
use openlab_app::strings::{self, collab as words, menu};
use openlab_app::ui::settings::Page;
use openlab_core::protocol::{
    AskingGuest, ErrorBody, ErrorCode, RemoteEnd, RemoteLink, RemoteShowState, Request,
    ServerMessage, SharedShow, WireCueState,
};
use openlab_core::{
    CollabKey, CollabRights, Command, CueId, CueKind, CueListId, CueProperty, FindState, FoundShow,
    MediaRef, Position, RightsChange, ShowTag, WorkspaceSetting,
};

const NONE: Modifiers = Modifiers::NONE;
/// Ctrl, as the system reports it; Command where the tests run on a Mac.
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};
const ONE: &str = "1 \u{b7} cue 1";
const TWO: &str = "2 \u{b7} cue 2";

struct Pair {
    booth: Screen,
    laptop: Screen,
}

fn computer(name: &str) -> Screen {
    let dir = tempfile::tempdir().unwrap();
    Screen::starting(launch_as(name, dir.path()), Look::default(), dir)
}

/// A saved show of two Wait cues, 30 seconds each.
fn open_show(s: &mut Screen, name: &str) {
    let file = s.dir.path().join(format!("{name}.openlab"));
    s.click_button(strings::LAUNCH_NEW);
    s.until("the window", |s| !s.h.state().windows().is_empty());
    s.add_waits(&[30.0, 30.0]);
    s.picks.borrow_mut().push_back(file);
    s.key(CTRL, Key::S);
    s.until("it is saved", |s| !s.store().document.dirty);
}

trait Hands {
    fn by_role(&self, role: Role, name: &str) -> Option<Pos2>;
    fn click_button(&mut self, name: &str);
    fn type_in(&mut self, field: &str, text: &str);
    fn strip(&self) -> String;
    fn doc(&self) -> &Doc;
    fn name_of(&self, cue: u128) -> String;
    fn state_of(&self, cue: u128) -> WireCueState;
    fn store_of(&self, key: DocKey) -> Option<&Store>;
    fn enabled(&self, role: Role, name: &str) -> bool;
    fn rename(&mut self, row: &str, name: &str);
    fn double(&mut self, at: Pos2);
}

impl Hands for Screen {
    fn by_role(&self, role: Role, name: &str) -> Option<Pos2> {
        let mut all = self.h.query_all_by_label(name);
        all.find(|n| n.accesskit_node().role() == role)
            .map(|n| n.rect().center())
    }

    fn click_button(&mut self, name: &str) {
        let at = self.by_role(Role::Button, name);
        self.click_at(at.unwrap_or_else(|| panic!("no button {name}")), NONE);
    }

    fn type_in(&mut self, field: &str, text: &str) {
        let at = self.by_role(Role::TextInput, field);
        self.click_at(at.unwrap_or_else(|| panic!("no field {field}")), NONE);
        self.key_unanswered(CTRL, Key::A);
        self.type_text(text);
    }

    /// Why the last thing asked of the other computer was not done, as drawn on the strip.
    fn strip(&self) -> String {
        self.doc()
            .refused
            .clone()
            .filter(|text| self.shows(text))
            .unwrap_or_default()
    }

    fn doc(&self) -> &Doc {
        let app = self.h.state();
        app.client.doc(app.windows()[0].key).unwrap()
    }

    fn name_of(&self, cue: u128) -> String {
        let cue = self.store().cue(cue_id(cue));
        cue.map(|c| c.name.clone()).unwrap_or_default()
    }

    fn state_of(&self, cue: u128) -> WireCueState {
        self.store().state(cue_id(cue)).state
    }

    fn store_of(&self, key: DocKey) -> Option<&Store> {
        self.h.state().client.doc(key).map(|d| &d.store)
    }

    fn enabled(&self, role: Role, name: &str) -> bool {
        let mut all = self.h.query_all_by_label(name);
        let node = all.find(|n| n.accesskit_node().role() == role);
        !node
            .unwrap_or_else(|| panic!("nothing named {name}"))
            .accesskit_node()
            .is_disabled()
    }

    /// A double click, some time after the click before it: egui counts one soon after as the
    /// third of a triple.
    fn double(&mut self, at: Pos2) {
        for _ in 0..40 {
            self.frame();
        }
        self.double_click_at(at);
    }

    /// A double click on the name cell, the new name, and Return.
    fn rename(&mut self, row: &str, name: &str) {
        let cell = self.cell(row, Field::Name);
        self.double(cell);
        self.type_text(name);
        self.key(NONE, Key::Enter);
    }
}

impl Pair {
    /// Two computers, a show open on Booth.
    fn new() -> Self {
        Self::with(computer("Booth"))
    }

    fn with(booth: Screen) -> Self {
        let mut pair = Self {
            booth,
            laptop: computer("Laptop"),
        };
        open_show(&mut pair.booth, "Demo");
        pair
    }

    /// Both computers go on until `done`.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Screen, &Screen) -> bool) {
        let (mut waited, mut turns) = (0, 0);
        loop {
            self.booth.frame();
            self.laptop.frame();
            if done(&self.booth, &self.laptop) {
                for s in [&mut self.booth, &mut self.laptop] {
                    s.frame();
                    s.frame();
                }
                return;
            }
            // The two engines' own news (status, meters) can keep coming while what is waited for
            // does not.
            turns += 1;
            assert!(
                waited < 750 && turns < 1_200,
                "never came: {what}; Laptop says {:?}, its search {:?}",
                self.laptop.h.state().connect.message,
                self.laptop.h.state().connect.find
            );
            // The window asks once a second by its own clock, which goes by the frames drawn, and an
            // engine that is not asked for 5 s by the real one ends its search. Where a frame takes
            // long that is always: so it asks every few frames here.
            let connect = &mut self.laptop.h.state_mut().connect;
            if turns % 10 == 0 && connect.open {
                connect.look_at = 0.0;
            }
            let came = [self.booth.wait(), self.laptop.wait()];
            if came == [false, false] {
                waited += 1;
            }
        }
    }

    /// Opens the Collaboration page on Booth and ticks its box: the address and the code to type.
    fn share(&mut self) -> (String, String) {
        self.booth.key(CTRL, Key::Comma);
        self.booth.click(words::PAGE);
        self.booth.settle();
        self.booth.click(words::SHARE);
        self.booth.settle();
        self.booth.until("the code", |s| code(s.store()).is_some());
        self.booth.until("the port", |s| port(s.store()).is_some());
        // Being asked first has tests of its own.
        self.booth.click(words::ASK_FIRST);
        self.booth.until("nobody is asked", |s| {
            !s.store().collaboration.as_ref().unwrap().ask_first
        });
        let code = code(self.booth.store()).unwrap();
        assert!(self.booth.shows(&code), "the code is drawn: {code}");
        // What the page says to type is what works.
        let port = port(self.booth.store()).unwrap();
        let address = format!("127.0.0.1:{port}");
        self.booth.until("the address", |s| s.shows(&address));
        (address, code)
    }

    /// Types into Connect to Show on Laptop and presses Connect, until it is answered.
    fn connect(&mut self, address: &str, code: &str) {
        if !self.laptop.h.state().connect.open {
            self.laptop.click_button(words::CONNECT_TITLE);
        }
        self.laptop.type_in(words::ADDRESS, address);
        self.laptop.type_in(words::CODE, code);
        self.laptop.click_button(words::CONNECT);
        self.until("the join is answered", |_, l| !l.h.state().connect.busy);
    }

    /// The show open on Booth and joined from Laptop with these rights, given by the ticks of
    /// Booth's page. The settings window there is closed again.
    fn joined(edit: bool, control: bool) -> Self {
        Self::new().join(edit, control)
    }

    fn join(self, edit: bool, control: bool) -> Self {
        let mut pair = self;
        let (address, code) = pair.share();
        pair.join_at(&address, &code, edit, control);
        pair
    }

    /// Laptop joins there with these rights.
    fn join_at(&mut self, address: &str, code: &str, edit: bool, control: bool) {
        let pair = self;
        pair.connect(address, code);
        pair.until("the remote window", |_, l| {
            !l.h.state().windows().is_empty() && l.doc().store.remote.is_some()
        });
        pair.until("Laptop is listed", |b, _| b.shows("Laptop"));
        for (right, on) in [(words::EDIT, edit), (words::CONTROL, control)] {
            if on {
                let name = words::of_computer(right, "Laptop");
                let at = pair.booth.by_role(Role::CheckBox, &name).unwrap();
                pair.booth.click_at(at, NONE);
                pair.booth.settle();
            }
        }
        pair.until("the rights arrive", |_, l| {
            let rights = l.doc().store.remote.as_ref().unwrap().rights;
            (rights.edit, rights.control) == (edit, control)
        });
        pair.booth.click(strings::settings::DONE);
        pair.booth.settle();
    }
}

fn code(store: &Store) -> Option<String> {
    let code = store.collaboration.as_ref()?.code.as_ref()?;
    Some(words::code(&code.code))
}

fn port(store: &Store) -> Option<u16> {
    let mut lines = store.log.iter().rev();
    lines.find_map(|(_, e)| {
        let (_, port) = e.message.split_once("can join on port ")?;
        port.trim().parse().ok()
    })
}

fn refused(code: ErrorCode) -> String {
    strings::failure(&Failure::Engine(ErrorBody::new(code, String::new())))
}

/// The link to Booth as Laptop's engine would tell it, with every right while it is up.
fn link(s: &mut Screen, link: RemoteLink) {
    let up = link == RemoteLink::Connected;
    let state = RemoteShowState {
        host: "Booth".into(),
        key: CollabKey::from_hash([1; 32]),
        address: "127.0.0.1:53100".into(),
        rights: CollabRights {
            view: true,
            edit: up,
            control: up,
        },
        given: None,
        allowed: None,
        link,
    };
    let key = s.window().key;
    let doc = s.h.state_mut().client.doc_mut(key).unwrap();
    doc.receive(ServerMessage::RemoteShow {
        state: Box::new(state),
    });
    s.frame();
    s.frame();
}

/// Draws for `seconds` of the frames' time.
fn pass(s: &mut Screen, seconds: f64) {
    let time = |s: &Screen| s.h.ctx.input(|i| i.time);
    let end = time(s) + seconds;
    while time(s) <= end {
        s.frame();
    }
}

/// GO pressed as the link is down, and it is back before anything is drawn → the operator is told
/// that nothing was done, long enough to read it, and not for longer than it is so.
#[test]
fn a_refusal_is_read_before_it_goes_however_soon_its_reason_is_over() {
    let mut pair = Pair::joined(false, true);
    let laptop = &mut pair.laptop;
    link(laptop, RemoteLink::Retrying);
    let key = laptop.window().key;
    let tell = |s: &mut Screen, link| {
        let doc = s.h.state_mut().client.doc_mut(key).unwrap();
        let state = Box::new(RemoteShowState {
            link,
            rights: CollabRights {
                view: true,
                edit: false,
                control: link == RemoteLink::Connected,
            },
            ..doc.store.remote.clone().unwrap()
        });
        doc.receive(ServerMessage::RemoteShow { state });
    };
    let action = openlab_core::protocol::TransportAction::Go {
        list: laptop.window().list,
        audition: false,
    };
    laptop.h.state_mut().client.transport(key, action);
    tell(laptop, RemoteLink::Connected);
    laptop.frame();
    let said = refused(ErrorCode::HostUnreachable);
    assert_eq!(laptop.strip(), said);
    pass(laptop, 2.5);
    assert_eq!(laptop.strip(), said);
    pass(laptop, 1.0);
    assert_eq!(laptop.strip(), "");
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
}

/// Where words are drawn, whatever cuts them, and how strongly.
fn drawn(s: &Screen, words: &str) -> Option<(egui::Rect, u8)> {
    fn find(shape: &egui::Shape, words: &str) -> Option<(egui::Rect, u8)> {
        match shape {
            egui::Shape::Vec(all) => all.iter().find_map(|s| find(s, words)),
            egui::Shape::Text(t) if t.galley.text() == words => {
                let rows = t.galley.rows.iter();
                let inked = rows.flat_map(|r| &r.row.visuals.mesh.vertices);
                let strength = inked.map(|v| v.color.a()).max().unwrap_or(0);
                Some((t.visual_bounding_rect(), strength))
            }
            _ => None,
        }
    }
    let shapes = &s.h.output().shapes;
    shapes.iter().find_map(|c| find(&c.shape, words))
}

fn kill(s: &Screen) {
    let launch = common::launch(s.dir.path());
    let pid = read_info(&launch.info_path()).unwrap().pid;
    SystemProcesses::new(launch).end(pid);
}

// Joining

#[test]
fn sharing_is_off_until_its_box_is_ticked_and_nobody_is_listed() {
    let mut booth = computer("Booth");
    open_show(&mut booth, "Demo");
    booth.key(CTRL, Key::Comma);
    booth.click(words::PAGE);
    booth.settle();
    assert_eq!(booth.window().settings_page, Page::Collaboration);
    assert!(booth.shows(words::NOBODY));
    assert!(!booth.shows(words::PAGE_CODE));
    assert!(!booth.store().collaboration.as_ref().unwrap().sharing);
    assert_eq!(port(booth.store()), None, "nothing listens");
    // Ticked, it says what to type; unticked, it stops.
    booth.click(words::SHARE);
    booth.until("the code", |s| s.shows(words::PAGE_CODE));
    booth.click(words::SHARE);
    booth.until("it has stopped", |s| !s.shows(words::PAGE_CODE));
}

#[test]
fn typing_the_address_and_code_opens_the_show_marked_remote_with_view_only_on_its_strip() {
    let pair = Pair::joined(false, false);
    let laptop = &pair.laptop;
    assert!(laptop.shows("This show runs on Booth"));
    assert!(laptop.shows("View only"));
    assert!(laptop.commands.iter().any(|c| matches!(
        c,
        eframe::egui::ViewportCommand::Title(t) if t.contains("Demo (on Booth)")
    )));
    assert!(
        !laptop.h.state().connect.open,
        "it closes once the show is open"
    );
    assert!(!pair.booth.shows("This show runs on"));
    let guests = &pair.booth.store().collaboration.as_ref().unwrap().guests;
    let rights = guests[0].rights;
    assert_eq!(
        (rights.view, rights.edit, rights.control),
        (true, false, false)
    );
}

/// All network input off on Booth: GO and Esc of both computers act, and Laptop's window says that input
/// is off there and has no way to switch it.
#[test]
fn guests_and_the_app_work_with_input_off() {
    let mut pair = Pair::joined(false, true);
    let off = openlab_core::protocol::Request::SetNetworkInputOverrides {
        external_disabled: true,
        local_disabled: true,
    };
    pair.booth.request(off).unwrap();
    pair.booth.advance(1.2);
    pair.until("both windows say so", |b, l| {
        [b, l]
            .iter()
            .all(|s| s.shows(strings::ALL_INPUT_OFF_LONG) && s.shows(&input_off_words()))
    });
    for laptop in [true, false] {
        let press = |pair: &mut Pair, key| {
            let s = if laptop {
                &mut pair.laptop
            } else {
                &mut pair.booth
            };
            s.key_unanswered(NONE, key);
        };
        press(&mut pair, Key::Space);
        pair.until("GO plays", |b, l| {
            b.store().is_playing() && l.store().is_playing()
        });
        press(&mut pair, Key::Escape);
        pair.booth.advance(3.0);
        pair.until("the panic stops it", |b, l| {
            !b.store().is_playing() && !l.store().is_playing()
        });
    }
    let laptop = &mut pair.laptop;
    laptop.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    laptop.settle();
    assert!(!laptop.window().settings.overrides_open, "it is greyed");
}

fn input_off_words() -> String {
    format!(
        "{} \u{b7} {}",
        strings::EXTERNAL_INPUT_OFF,
        strings::LOCAL_INPUT_OFF
    )
}

#[test]
fn a_wrong_code_is_refused_in_the_window_five_make_it_wait_and_the_host_in_show_mode_sees_nothing()
{
    let mut pair = Pair::new();
    let (address, _) = pair.share();
    pair.booth.click(strings::settings::DONE);
    pair.booth.click("Show Mode");
    pair.booth
        .until("Show Mode", |s| s.store().document.show_mode);
    pair.booth.commands.clear();
    for _ in 0..5 {
        pair.connect(&address, "0000-0000");
        assert!(pair.laptop.shows(&refused(ErrorCode::WrongCode)));
    }
    pair.connect(&address, "0000-0000");
    assert!(pair.laptop.shows(&refused(ErrorCode::JoinLocked)));
    assert!(pair.laptop.h.state().windows().is_empty());
    // What cannot be an address or a code is said without asking anyone.
    pair.connect("booth street", "");
    assert!(pair.laptop.shows("An address reads like"));
    pair.booth.settle();
    assert!(pair.booth.h.state().question().is_none());
    use eframe::egui::ViewportCommand as V;
    let fronts = |c: &V| matches!(c, V::Focus | V::RequestUserAttention(_) | V::Minimized(_));
    assert!(!pair.booth.commands.iter().any(fronts), "nothing came up");
}

#[test]
fn picking_a_computer_joined_before_opens_its_show_with_no_code() {
    let mut pair = Pair::joined(false, false);
    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.until("it is left", |_, l| l.h.state().windows().is_empty());
    pair.laptop.click_button(words::CONNECT_TITLE);
    pair.until("Booth is listed", |_, l| l.shows("Booth"));
    let row = pair.laptop.by_role(Role::ListItem, "Booth").unwrap();
    pair.laptop.double(row);
    pair.until("the show again", |_, l| !l.h.state().windows().is_empty());
    assert_eq!(pair.laptop.name_of(1), "cue 1");
}

// Finding shows on the network

/// Two computers that hear each other on the network, a show open on Booth.
fn pair_on_a_network() -> Pair {
    // A UDP port nobody has now: both engines share it.
    let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let computer = |name| {
        let dir = tempfile::tempdir().unwrap();
        Screen::starting(launch_finding(name, dir.path(), port), Look::default(), dir)
    };
    let mut pair = Pair {
        booth: computer("Booth"),
        laptop: computer("Laptop"),
    };
    open_show(&mut pair.booth, "Demo");
    pair
}

/// Shows as the engine says it found them.
fn found(s: &mut Screen, shows: &[(u8, &str, &str, &str, bool, bool)], state: FindState) {
    let shows = shows
        .iter()
        .map(|(tag, name, computer, address, known, other)| FoundShow {
            tag: ShowTag::from_bytes([*tag; ShowTag::BYTES]),
            name: (*name).into(),
            computer: (*computer).into(),
            address: (*address).into(),
            known: *known,
            other_version: *other,
        });
    let connect = &mut s.h.state_mut().connect;
    // This engine finds none itself: what is given here stays.
    connect.look_at = f64::INFINITY;
    connect.take_found(shows.collect(), state);
    s.frame();
    s.frame();
}

#[test]
fn a_shared_show_is_listed_with_nothing_typed_and_opens_with_its_code_and_later_with_none() {
    let mut pair = pair_on_a_network();
    pair.laptop.click_button(words::CONNECT_TITLE);
    pair.laptop.settle();
    assert!(pair.laptop.shows(words::finding(FindState::Looking)));
    let (address, code) = pair.share();
    let entry = format!("Demo, Booth, {address}");
    let row = |l: &Screen, entry: &str| l.by_role(Role::ListItem, entry);
    pair.until("the show is listed", |_, l| row(l, &entry).is_some());
    let at = row(&pair.laptop, &entry).unwrap();
    pair.laptop.click_at(at, NONE);
    assert_eq!(pair.laptop.h.state().connect.address, address);
    // The caret waits in the code's field.
    pair.laptop.type_text(&code);
    pair.laptop.click_button(words::CONNECT);
    pair.until("the show", |_, l| !l.h.state().windows().is_empty());
    assert_eq!(pair.laptop.name_of(1), "cue 1");
    assert!(!pair.laptop.h.state().connect.open);

    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.until("it is left", |_, l| l.h.state().windows().is_empty());
    pair.laptop.click_button(words::CONNECT_TITLE);
    let known = format!("{entry}, Previously joined");
    pair.until("it is known again", |_, l| row(l, &known).is_some());
    let at = row(&pair.laptop, &known).unwrap();
    pair.laptop.double(at);
    pair.until("the show again", |_, l| !l.h.state().windows().is_empty());
}

#[test]
fn a_show_goes_from_the_list_when_sharing_is_switched_off() {
    let mut pair = pair_on_a_network();
    pair.share();
    pair.laptop.click_button(words::CONNECT_TITLE);
    let listed = |l: &Screen| !l.h.state().connect.found.is_empty();
    pair.until("the show is listed", |_, l| listed(l) && l.shows("Demo"));
    pair.booth.click(words::SHARE);
    pair.until("it has gone", |_, l| !listed(l) && !l.shows("Demo"));
}

/// The window is open, nothing is found, and nobody touches either computer: each frame asks for
/// the next within a second, whatever became of the look before, so the list follows by itself.
#[test]
fn the_open_connect_window_always_draws_itself_again_to_look() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    laptop.settle();
    for turn in 0..60 {
        laptop.h.state_mut().connect.look_at = 0.0;
        laptop.frame();
        // Other parts of the app ask for frames too, for as long as they have a reason to.
        let causes = laptop.h.ctx.repaint_causes();
        let its_own = causes.iter().any(|c| c.file.ends_with("connect.rs"));
        assert!(its_own, "turn {turn}: {causes:?}");
    }
}

/// A show is shared while the window is open: Refresh finds it, though the window's own asking is
/// held off here.
#[test]
fn refresh_looks_for_shows_at_once() {
    let mut pair = pair_on_a_network();
    pair.laptop.click_button(words::CONNECT_TITLE);
    pair.laptop.settle();
    let (address, _) = pair.share();
    let entry = format!("Demo, Booth, {address}");
    let listed = |l: &Screen| l.by_role(Role::ListItem, &entry).is_some();
    pair.laptop.h.state_mut().connect.look_at = f64::INFINITY;
    pair.laptop.settle();
    assert!(!listed(&pair.laptop), "nothing asks by itself");
    for _ in 0..200 {
        pair.laptop.click_button(words::LOOK_AGAIN);
        pair.laptop.wait();
        pair.booth.frame();
        pair.laptop.frame();
        if listed(&pair.laptop) {
            return;
        }
    }
    panic!("never listed");
}

#[test]
fn the_chosen_show_stays_chosen_as_the_list_follows_the_network() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    laptop.settle();
    let one = (1, "Hamlet", "Booth", "192.168.1.20", false, false);
    let two = (2, "Lear", "Booth", "192.168.1.20", false, false);
    let new = (3, "Faust", "Stage", "192.168.1.31", false, false);
    // The same announcement from somewhere else.
    let copy = (2, "Lear", "Booth", "192.168.1.66", false, false);
    found(&mut laptop, &[one, two], FindState::Looking);
    let row = "Lear, Booth, 192.168.1.20";
    let at = laptop.by_role(Role::ListItem, row);
    laptop.click_at(at.unwrap(), NONE);
    let chosen = |s: &Screen| -> Vec<String> {
        let rows = s.h.query_all_by_role(Role::ListItem);
        let on = rows.filter(|n| {
            n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
                || n.accesskit_node().is_selected() == Some(true)
        });
        on.filter_map(|n| n.accesskit_node().label()).collect()
    };
    let address = |s: &Screen| s.h.state().connect.address.clone();
    assert_eq!(chosen(&laptop), [row]);
    assert_eq!(address(&laptop), "192.168.1.20");
    // Others come before it and go: the row under it is another, the show is not.
    for shows in [&[new, one, two][..], &[copy, two], &[two]] {
        found(&mut laptop, shows, FindState::Looking);
        assert_eq!(chosen(&laptop), [row]);
        assert_eq!(address(&laptop), "192.168.1.20");
    }
    // Gone there, a copy elsewhere does not take its place; the address stays as if typed.
    found(&mut laptop, &[copy], FindState::Looking);
    assert_eq!(chosen(&laptop), [""; 0]);
    assert_eq!(address(&laptop), "192.168.1.20");
    // Typing an address of ones own still works: no show is chosen any more.
    found(&mut laptop, &[two], FindState::Looking);
    let at = laptop.by_role(Role::ListItem, row);
    laptop.click_at(at.unwrap(), NONE);
    assert_eq!(chosen(&laptop), [row]);
    laptop.type_in(words::ADDRESS, "192.168.1.77");
    assert_eq!(address(&laptop), "192.168.1.77");
    assert_eq!(chosen(&laptop), [""; 0]);
    let bottom = laptop.at(words::CONNECT);
    found(&mut laptop, &[], FindState::NothingFound);
    assert_eq!(laptop.at(words::CONNECT), bottom, "nothing moves");
}

#[test]
fn a_show_of_another_version_is_listed_as_one() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    laptop.settle();
    let old = (1, "Hamlet", "Booth", "192.168.1.20", true, true);
    found(&mut laptop, &[old], FindState::Looking);
    assert!(laptop.shows("Another openLab version"));
}

#[test]
fn with_no_network_and_with_nothing_found_a_line_says_so_and_where_to_look() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    // This engine cannot search: joining by address goes on.
    laptop.settle();
    assert!(laptop.shows(words::finding(FindState::Unavailable)));
    for state in [FindState::NoNetwork, FindState::NothingFound] {
        found(&mut laptop, &[], state);
        assert!(laptop.shows(words::finding(state)));
    }
    let line = drawn(&laptop, words::finding(FindState::NothingFound))
        .unwrap()
        .0;
    let above = laptop.at(words::FOUND).bottom();
    let below = laptop.by_role(Role::TextInput, words::ADDRESS).unwrap().y;
    assert!(
        above <= line.top() && line.bottom() < below - 8.0,
        "it fits"
    );
    assert!(laptop.enabled(Role::TextInput, words::ADDRESS));
}

#[test]
fn a_show_joined_while_one_here_is_in_show_mode_opens_behind_it_and_connect_is_off() {
    let mut pair = Pair::new();
    let (address, code) = pair.share();
    open_show(&mut pair.laptop, "Second");
    // Asked for just before Show Mode: the answer comes in it.
    pair.laptop.menu(strings::menu::FILE, words::CONNECT_MENU);
    pair.laptop.type_in(words::ADDRESS, &address);
    pair.laptop.type_in(words::CODE, &code);
    let key = pair.laptop.window().key;
    let on = openlab_core::protocol::Request::SetShowMode { on: true };
    pair.laptop.h.state_mut().client.tell(key, on);
    pair.laptop.click_button(words::CONNECT);
    pair.until("both are here", |_, l| {
        l.h.state().windows().len() == 2 && l.store().document.show_mode
    });
    let app = pair.laptop.h.state();
    assert_eq!(app.windows()[0].key, key, "the show keeps the first window");
    assert!(app.windows()[1].behind);
    assert!(app.question().is_none());
    pair.laptop.key_unanswered(
        Modifiers {
            shift: true,
            ..CTRL
        },
        Key::K,
    );
    assert!(!pair.laptop.h.state().connect.open, "not over the show");
    assert!(pair.laptop.shows(words::CONNECT_BLOCKED));
}

#[test]
fn the_menu_of_several_shows_appears_without_moving_or_narrowing_the_fields() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    laptop.type_in(words::ADDRESS, "192.168.1.20");
    let fields = |s: &Screen| {
        [words::ADDRESS, words::CODE].map(|name| {
            let mut all = s.h.query_all_by_label(name);
            let field = all.find(|n| n.accesskit_node().role() == Role::TextInput);
            field.unwrap().rect()
        })
    };
    let before = (fields(&laptop), laptop.at(words::RECENT));
    laptop.h.state_mut().connect.shows = vec![SharedShow {
        workspace_id: openlab_core::WorkspaceId(uuid::Uuid::from_u128(1)),
        name: "Hamlet".into(),
    }];
    laptop.frame();
    laptop.frame();
    assert!(laptop.shows("Hamlet"));
    assert_eq!((fields(&laptop), laptop.at(words::RECENT)), before);
}

#[test]
fn a_computer_that_does_not_answer_is_named_with_what_to_check() {
    let mut laptop = computer("Laptop");
    laptop.click_button(words::CONNECT_TITLE);
    // Nothing listens there: the port is held, so that no other test's engine can.
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let address = held.local_addr().unwrap().to_string();
    laptop.type_in(words::ADDRESS, &address);
    laptop.type_in(words::CODE, "0000-0000");
    laptop.click_button(words::CONNECT);
    laptop.until("the answer", |s| !s.h.state().connect.busy);
    assert!(laptop.shows(&format!("No answer from {address}.")));
    assert!(laptop.shows("the show is open there"));
}

#[test]
fn a_port_in_use_is_named_and_the_address_keeps_its_place_with_no_code_left_below_it() {
    let mut booth = computer("Booth");
    open_show(&mut booth, "Demo");
    booth.key(CTRL, Key::Comma);
    booth.click(words::PAGE);
    booth.settle();
    let long = "The rehearsal room's old computer beside the piano";
    let say = |s: &mut Screen, more: serde_json::Value| {
        let mut state = serde_json::json!({
            "sharing": true, "addresses": ["192.168.1.20:53100"],
            "guests": [{ "key": "a".repeat(64), "name": long,
                "rights": { "view": true, "edit": false, "control": false } }]
        });
        state
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let message = serde_json::json!({ "type": "collaboration", "state": state });
        let key = s.window().key;
        let doc = s.h.state_mut().client.doc_mut(key).unwrap();
        doc.receive(serde_json::from_value(message).unwrap());
        s.frame();
        s.frame();
    };
    let code = serde_json::json!({ "code": { "code": "40718926", "expires_in": 500 } });
    say(&mut booth, code);
    assert!(booth.shows(words::PAGE_CODE));
    let address = "192.168.1.20:53100";
    let before = booth.at(address);
    // At the page's left edge, as the tick above it.
    let margin = booth.at(words::SHARE).left();
    assert!((booth.at(words::PAGE_ADDRESS).left() - margin).abs() < 2.0);
    let computers = booth.at(words::COMPUTERS);
    say(
        &mut booth,
        serde_json::json!({
            "error": "other computers cannot join: port 53100 cannot be used: it is already in use"
        }),
    );
    assert_eq!(booth.at(address), before);
    assert!(booth.shows("another program on this computer uses port 53100"));
    assert!(!booth.shows(words::PAGE_CODE));
    assert!((booth.at(words::COMPUTERS).top() - computers.top()).abs() < 12.0);
    // The name has the free room beside it.
    let name = drawn(&booth, long).expect("the whole name").0;
    assert!(name.width() > 200.0 && name.right() < booth.at(words::COL_PLACE).left());
}

#[test]
fn the_versions_of_both_computers_are_named_when_they_differ() {
    let body = ErrorBody {
        version: Some("9.8.7".into()),
        ..ErrorBody::new(ErrorCode::OtherVersion, String::new())
    };
    let said = words::join_refused(&body, "").unwrap();
    assert!(said.contains("9.8.7") && said.contains(env!("CARGO_PKG_VERSION")));
}

// Rights

/// The boxes of Laptop's rights on Booth's page: View, Edit and Control.
fn ticked(s: &Screen) -> [bool; 3] {
    [words::VIEW, words::EDIT, words::CONTROL].map(|right| {
        let name = words::of_computer(right, "Laptop");
        let tick = s.h.get_by_role_and_label(Role::CheckBox, &name);
        tick.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    })
}

/// Laptop's rights as the engine last told of them.
fn told(s: &Screen) -> [bool; 3] {
    let rights = s.store().collaboration.as_ref().unwrap().guests[0].rights;
    [rights.view, rights.edit, rights.control]
}

fn tick(s: &mut Screen, right: &str) {
    let at = s.by_role(Role::CheckBox, &words::of_computer(right, "Laptop"));
    s.click_at(at.unwrap(), NONE);
}

/// Changes Laptop's rights from elsewhere than Booth's page.
fn change_elsewhere(s: &mut Screen, change: RightsChange) {
    let key = s.store().collaboration.as_ref().unwrap().guests[0]
        .key
        .clone();
    let rights = change;
    let client = &mut s.h.state_mut().client;
    client.app_request(openlab_core::protocol::Request::SetGuestRights { key, rights });
}

/// What the engine itself holds, asked for now: its answer, which older news can follow.
fn held(s: &mut Screen) -> [bool; 3] {
    use openlab_core::protocol::ResultData;
    let key = s.window().key;
    let client = &mut s.h.state_mut().client;
    let call = client.request(key, Request::Collaboration);
    s.until("what the engine holds", |_| call.is_answered());
    let Some(ResultData::Collaboration(state)) = call.take().unwrap().unwrap().data else {
        panic!("no answer to that");
    };
    let rights = state.guests[0].rights;
    [rights.view, rights.edit, rights.control]
}

/// Laptop has joined, and Booth's window hears none of its engine's news from here on, only answers:
/// late news of what was before would undo what a test tells the window.
fn joined_with_news_held_back(edit: bool, control: bool) -> Pair {
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    let mut launch = launch_as("Booth", dir.path());
    launch.arguments.push("--virtual-news".into());
    launch.arguments.push(news.to_str().unwrap().into());
    let booth = Screen::starting(launch, Look::default(), dir);
    let mut pair = Pair::with(booth).join(edit, control);
    page(&mut pair);
    let s = &mut pair.booth;
    s.wait_unframed("what was said before", |_| true);
    s.frame();
    // A playhead move is held back, and all news behind it.
    std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
    let (key, list) = (s.window().key, s.window().list);
    let cue = Some(cue_id(2));
    let action = openlab_core::protocol::TransportAction::SetPlayhead { list, cue };
    s.h.state_mut().client.transport(key, action);
    s.until("the move is answered", |s| {
        s.h.state().client.waiting() == 0
    });
    pair
}

fn page(pair: &mut Pair) {
    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
}

/// Edit is taken away and Control given at once, the engine's answers before its news of either:
/// each click says its own right alone, so both hold whatever the page shows meanwhile. An older
/// word is told of last, and a click after it brings nothing back.
#[test]
fn each_click_on_a_right_changes_that_right_alone_however_late_the_news() {
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    let mut launch = launch_as("Booth", dir.path());
    launch.arguments.push("--virtual-news".into());
    launch.arguments.push(news.to_str().unwrap().into());
    let booth = Screen::starting(launch, Look::default(), dir);
    let mut pair = Pair::with(booth).join(true, false);
    page(&mut pair);
    let s = &mut pair.booth;
    let older = s.store().collaboration.clone().unwrap();
    assert_eq!(ticked(s), [true, true, false]);

    // A playhead move is held back, and all news behind it.
    std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
    let (key, list) = (s.window().key, s.window().list);
    let cue = Some(cue_id(2));
    let action = openlab_core::protocol::TransportAction::SetPlayhead { list, cue };
    s.h.state_mut().client.transport(key, action);
    tick(s, words::EDIT);
    s.settle();
    assert_eq!(told(s), [true, false, false], "read, not heard yet");
    assert_eq!(ticked(s), [true, false, false], "as clicked");
    // A word from before the click: the page is wrong for a moment, the next click is not.
    let client = &mut s.h.state_mut().client;
    let store = &mut client.doc_mut(key).unwrap().store;
    store.set_collaboration(older);
    s.frame();
    tick(s, words::CONTROL);
    s.settle();
    std::fs::remove_file(&news).unwrap();
    s.until("the engine's word", |s| told(s) == [true, false, true]);
    assert_eq!(held(s), [true, false, true]);
    s.until("the boxes", |s| ticked(s) == [true, false, true]);
    pair.until("Laptop's rights", |_, l| {
        let rights = l.doc().store.remote.as_ref().unwrap().rights;
        rights.control && !rights.edit
    });
}

/// Old news comes between a click's answer and the engine's own word of it: the box stays as it was
/// clicked until what the engine holds has been read.
#[test]
fn a_right_clicked_stays_shown_through_old_news_until_the_engine_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let news = dir.path().join("news");
    let mut launch = launch_as("Booth", dir.path());
    launch.arguments.push("--virtual-news".into());
    launch.arguments.push(news.to_str().unwrap().into());
    let booth = Screen::starting(launch, Look::default(), dir);
    let mut pair = Pair::with(booth).join(true, false);
    page(&mut pair);
    let s = &mut pair.booth;
    let older = s.store().collaboration.clone().unwrap();
    // A playhead move is held back, and the news of the rights behind it.
    std::fs::write(&news, s.store().runtime_seq().to_string()).unwrap();
    let (key, list) = (s.window().key, s.window().list);
    let cue = Some(cue_id(2));
    let action = openlab_core::protocol::TransportAction::SetPlayhead { list, cue };
    s.h.state_mut().client.transport(key, action);
    s.until("the move is answered", |s| {
        s.h.state().client.waiting() == 0
    });
    let paused = s.pause_engine();
    tick(s, words::CONTROL);
    let mut paused = Some(paused);
    s.until("all is answered", |s| {
        assert_eq!(ticked(s), [true, true, true]);
        let client = &mut s.h.state_mut().client;
        let over = client.waiting() == 0;
        if !over {
            let store = &mut client.doc_mut(key).unwrap().store;
            store.set_collaboration(older.clone());
        }
        paused = None;
        over
    });
    s.frame();
    assert_eq!(ticked(s), [true, true, true]);
    assert_eq!(told(s), [true, true, true], "read, with its news held back");
    std::fs::remove_file(&news).unwrap();
}

/// On a busy engine: Edit is ticked, Edit is taken away elsewhere and Control ticked. The last word
/// on each right wins. Both are then taken away elsewhere, and a tick of Control gives it alone.
#[test]
fn a_right_taken_away_elsewhere_between_two_ticks_stays_away() {
    let mut pair = Pair::joined(false, false);
    page(&mut pair);
    let s = &mut pair.booth;
    let no_edit = RightsChange {
        edit: Some(false),
        ..RightsChange::default()
    };
    // Ticked and told of first: the change made elsewhere has a connection of its own.
    tick(s, words::EDIT);
    s.until("Edit", |s| told(s) == [true, true, false]);
    let paused = s.pause_engine();
    change_elsewhere(s, no_edit);
    tick(s, words::CONTROL);
    drop(paused);
    s.settle();
    assert_eq!(held(s), [true, false, true]);
    s.until("the boxes", |s| ticked(s) == [true, false, true]);

    let paused = s.pause_engine();
    tick(s, words::EDIT);
    tick(s, words::CONTROL);
    tick(s, words::CONTROL);
    assert_eq!(ticked(s), [true, true, true]);
    drop(paused);
    s.settle();
    assert_eq!(held(s), [true, true, true]);
    let none = RightsChange {
        control: Some(false),
        ..no_edit
    };
    change_elsewhere(s, none);
    s.until("both are taken away", |s| ticked(s) == [true, false, false]);
    tick(s, words::CONTROL);
    s.settle();
    assert_eq!(held(s), [true, false, true]);
}

/// A computer given every right on a busy engine is forgotten and joins again: it has View alone, on
/// the page too.
#[test]
fn a_computer_forgotten_after_two_ticks_joins_again_with_view_alone() {
    let mut pair = Pair::joined(false, false);
    page(&mut pair);
    let s = &mut pair.booth;
    let paused = s.pause_engine();
    tick(s, words::EDIT);
    tick(s, words::CONTROL);
    s.click_button(&words::of_computer(words::FORGET, "Laptop"));
    drop(paused);
    pair.until("it is forgotten", |b, l| {
        let state = b.store().collaboration.as_ref().unwrap();
        state.guests.is_empty() && state.code.is_some() && l.h.state().windows().is_empty()
    });
    let address = format!("127.0.0.1:{}", port(pair.booth.store()).unwrap());
    let code = code(pair.booth.store()).unwrap();
    pair.connect(&address, &code);
    pair.until("it is listed again", |b, _| b.shows("Laptop"));
    assert_eq!(held(&mut pair.booth), [true, false, false]);
    assert_eq!(ticked(&pair.booth), [true, false, false]);
}

/// Without View nothing is left, and Edit ticked then ticks View too. A right the engine refuses, of
/// a computer just forgotten or whose View was just taken away, goes from its box at once, and the
/// page says why.
#[test]
fn view_goes_with_the_rest_and_a_refused_right_goes_from_its_box() {
    let mut pair = joined_with_news_held_back(true, true);
    let s = &mut pair.booth;
    // The page as with a word still on its way.
    let shown = |s: &mut Screen, state| {
        let key = s.window().key;
        let client = &mut s.h.state_mut().client;
        client.doc_mut(key).unwrap().store.set_collaboration(state);
        s.frame();
    };
    let mut older = s.store().collaboration.clone().unwrap();
    older.guests[0].rights.edit = false;
    tick(s, words::VIEW);
    s.settle();
    assert_eq!(held(s), [false, false, false]);
    shown(s, older);
    tick(s, words::EDIT);
    s.settle();
    let said = s.window().settings.problem.clone();
    assert_eq!(said.as_deref(), Some(words::NEEDS_VIEW));
    assert_eq!(held(s), [false, false, false]);
    tick(s, words::EDIT);
    s.settle();
    assert_eq!(held(s), [true, true, false]);

    // The page still has it: the word of that is on its way.
    let key = s.store().collaboration.as_ref().unwrap().guests[0]
        .key
        .clone();
    s.request(Request::ForgetGuest { key }).unwrap();
    let paused = s.pause_engine();
    tick(s, words::CONTROL);
    assert_eq!(ticked(s), [true, true, true]);
    drop(paused);
    s.settle();
    let said = s.window().settings.problem.clone();
    assert_eq!(said.as_deref(), Some(words::FORGOTTEN));
    assert_eq!(ticked(s), [true, true, false]);
}

/// What is said of who may join, as Booth's window has it.
fn joiners(s: &Screen) -> openlab_core::protocol::CollaborationState {
    s.store().collaboration.clone().unwrap()
}

fn is_ticked(s: &Screen, name: &str) -> bool {
    let node = s.h.get_by_role_and_label(Role::CheckBox, name);
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Two clicks one after the other, with old news between them: the second leaves the first as it
/// was asked, on the page meanwhile too, and what is said elsewhere counts after them.
#[test]
fn a_tick_is_kept_by_the_next_one_with_old_news_between_them() {
    let mut pair = joined_with_news_held_back(false, false);
    let s = &mut pair.booth;
    let key = s.window().key;
    let names = [words::EDIT, words::CONTROL].map(|r| words::of_computer(r, "Laptop"));
    let rights = |edit, control| CollabRights {
        view: true,
        edit,
        control,
    };
    let tell = |s: &mut Screen, state| {
        let client = &mut s.h.state_mut().client;
        client.doc_mut(key).unwrap().store.set_collaboration(state);
    };
    // Both ticked; then Edit taken away and Control too; then Edit, and Control again.
    for (clicks, want) in [
        ([0, 1], rights(true, true)),
        ([0, 1], rights(false, false)),
        ([1, 0], rights(true, true)),
    ] {
        let old = joiners(s);
        let mut shown = names.each_ref().map(|n| is_ticked(s, n));
        // Nothing is answered before both are clicked.
        let paused = s.pause_engine();
        for i in clicks {
            let at = s.by_role(Role::CheckBox, &names[i]).unwrap();
            s.click_at(at, NONE);
            shown[i] = !shown[i];
            tell(s, old.clone());
            s.frame();
            assert_eq!(names.each_ref().map(|n| is_ticked(s, n)), shown);
        }
        drop(paused);
        s.until("the engine has both", |s| {
            joiners(s).guests[0].rights == want && s.h.state().client.waiting() == 0
        });
        s.settle();
        assert_eq!(
            names.each_ref().map(|n| is_ticked(s, n)),
            [want.edit, want.control]
        );
    }
    // Taken away elsewhere: nothing asked here holds against it.
    let mut other = joiners(s);
    other.guests[0].rights = rights(false, true);
    tell(s, other.clone());
    s.frame();
    assert_eq!(names.each_ref().map(|n| is_ticked(s, n)), [false, true]);
    // The two boxes above: as they were clicked, whatever comes between.
    for name in [words::SHARE, words::ASK_FIRST] {
        let was = is_ticked(s, name);
        let old = joiners(s);
        let at = s.by_role(Role::CheckBox, name).unwrap();
        let paused = s.pause_engine();
        s.click_at(at, NONE);
        tell(s, old);
        s.frame();
        assert_eq!(is_ticked(s, name), !was, "{name}");
        drop(paused);
        s.settle();
        s.until("it is done", |s| s.h.state().client.waiting() == 0);
        assert_eq!(is_ticked(s, name), !was, "{name}");
    }
    // One the engine does not know is refused: its box goes back and the reason is said.
    let mut other = joiners(s);
    other.guests[0].key = serde_json::from_value(serde_json::json!("a".repeat(64))).unwrap();
    other.guests[0].rights = rights(false, false);
    tell(s, other);
    s.frame();
    let at = s.by_role(Role::CheckBox, &names[0]).unwrap();
    s.click_at(at, NONE);
    s.until("the refusal", |s| s.window().settings.problem.is_some());
    s.frame();
    assert!(!is_ticked(s, &names[0]));
}

/// Three quick clicks on rights, the middle one refused → the reason stays to be read though the last
/// is accepted, and then goes.
#[test]
fn a_refused_right_is_read_though_the_next_click_is_accepted() {
    let mut pair = Pair::joined(false, false);
    let s = &mut pair.booth;
    s.key(CTRL, Key::Comma);
    s.settle();
    let key = s.window().key;
    // The last news of the join, which would take the computer below away again.
    s.until("the next code", |s| joiners(s).code.is_some());
    // One the engine does not know: its right is refused.
    let mut now = joiners(s);
    let mut other = now.guests[0].clone();
    other.key = serde_json::from_value(serde_json::json!("a".repeat(64))).unwrap();
    other.name = "Another".into();
    now.guests.push(other);
    let client = &mut s.h.state_mut().client;
    client.doc_mut(key).unwrap().store.set_collaboration(now);
    s.frame();
    let click = |s: &mut Screen, right, name| {
        let name = words::of_computer(right, name);
        let at = s.by_role(Role::CheckBox, &name).unwrap();
        s.click_at(at, NONE);
    };
    let paused = s.pause_engine();
    click(s, words::EDIT, "Laptop");
    click(s, words::EDIT, "Another");
    drop(paused);
    s.until("the refusal", |s| s.window().settings.problem.is_some());
    click(s, words::CONTROL, "Laptop");
    s.until("all are answered", |s| {
        let rights = joiners(s).guests[0].rights;
        rights.edit && rights.control && s.h.state().client.waiting() == 0
    });
    s.frame();
    let said = s.window().settings.problem.clone().expect("the reason");
    assert!(s.shows(&said));
    pass(s, 3.0);
    assert_eq!(s.window().settings.problem, None);
    assert!(!s.shows(&said));
}

/// The page changes by itself: a tick being clicked is still that computer's.
#[test]
fn a_right_clicked_while_the_code_is_replaced_is_given_and_never_to_a_computer_that_just_joined() {
    let mut pair = Pair::joined(false, false);
    let s = &mut pair.booth;
    s.key(CTRL, Key::Comma);
    s.until("the code", |s| code(s.store()).is_some());
    let name = words::of_computer(words::EDIT, "Laptop");
    let button = |at, pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: NONE,
    };
    let key = s.window().key;
    let rights = |s: &Screen| {
        let guests = &s.store().collaboration.as_ref().unwrap().guests;
        guests.iter().map(|g| g.rights.edit).collect::<Vec<_>>()
    };
    // Between the press and the release: another computer comes first in the list, then the code
    // goes as it is replaced.
    for joins in [true, false] {
        let mut now = s.store().collaboration.clone().unwrap();
        if joins {
            let mut other = now.guests[0].clone();
            other.key = serde_json::from_value(serde_json::json!("a".repeat(64))).unwrap();
            other.name = "Another".into();
            now.guests.insert(0, other);
        } else {
            now.code = None;
        }
        let at = s.by_role(Role::CheckBox, &name).unwrap();
        s.h.event(Event::PointerMoved(at));
        s.frame();
        s.h.event(button(at, true));
        s.frame();
        let client = &mut s.h.state_mut().client;
        client.doc_mut(key).unwrap().store.set_collaboration(now);
        s.frame();
        s.h.event(button(at, false));
        // The engine knows no "Another": a right given to it would be refused.
        s.until("the computer pressed on", |s| rights(s) == [joins]);
        assert_eq!(s.window().settings.problem, None);
    }
}

#[test]
fn a_cue_playing_on_the_host_plays_in_the_remote_window_and_each_selects_alone() {
    let mut pair = Pair::joined(false, false);
    pair.booth.key(NONE, Key::Space);
    pair.booth.advance(0.3);
    pair.until("it plays in both", |b, l| {
        b.state_of(1) == WireCueState::Running
            && l.state_of(1) == WireCueState::Running
            && l.store().progress.contains_key(&cue_id(1))
    });
    let (list, chosen) = (pair.booth.window().list, pair.booth.selected());
    let row = pair.laptop.row(ONE).center();
    pair.laptop.click_at(row, NONE);
    pair.laptop.settle();
    pair.booth.settle();
    assert_eq!(pair.laptop.selected(), [ONE]);
    assert_eq!(pair.booth.selected(), chosen);
    let head = Some(cue_id(2));
    assert_eq!(
        pair.booth.store().playhead(list),
        head,
        "it moved no playhead"
    );
    assert_eq!(pair.laptop.store().playhead(list), head);
    assert_eq!(pair.laptop.doc().refused, None);
}

/// How full an output's meter bar in the Levels tab is, from 0 (empty) to 1.
fn meter(s: &Screen) -> f64 {
    let bar = s.h.query_all_by_label_contains("Meter, output 1").next();
    let bar = bar.expect("a meter").accesskit_node();
    bar.numeric_value().unwrap_or(-1.0)
}

/// Turns the wheel by `points` with the pointer at `over`.
fn wheel(s: &mut Screen, over: Pos2, points: f32) {
    s.point(over);
    for (dy, phase) in [
        (points, egui::TouchPhase::Move),
        (0.0, egui::TouchPhase::End),
    ] {
        s.h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase,
            source: egui::MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        s.frame();
    }
    s.settle();
}

/// One cue plays, one loops and one is paused in a long list when Laptop joins → both
/// windows have the same rows, states, times, meters and waveforms, and go on alike; each scrolls
/// and selects alone.
#[test]
fn a_show_joined_while_it_plays_has_the_same_rows_states_times_meters_and_waveforms() {
    const SHOWN: [Field; 5] = [
        Field::Number,
        Field::Name,
        Field::PreWait,
        Field::Duration,
        Field::PostWait,
    ];
    let mut pair = Pair::new();
    let booth = &mut pair.booth;
    let folder = booth.dir.path().join("Sound");
    std::fs::create_dir_all(&folder).unwrap();
    let files = [("Bed.wav", 60.0), ("Loop.wav", 2.0), ("Held.wav", 60.0)].map(|(name, long)| {
        let file = folder.join(name);
        wav(&file, long);
        file
    });
    booth.drop_files(&files);
    booth.until("the lengths", |s| s.store().durations.len() == 3);
    let of = |s: &Screen, file: &str| {
        let cues = &s.store().workspace().cue_lists[0].cues;
        let named = |c: &&openlab_core::Cue| match &c.kind {
            CueKind::Audio { media: Some(m), .. } => m.as_str().ends_with(file),
            _ => false,
        };
        cues.iter().find(named).unwrap().clone()
    };
    let [bed, looped, held] = ["Bed.wav", "Loop.wav", "Held.wav"].map(|f| of(booth, f));
    let endless = openlab_app::cues::change(&looped, |kind| {
        if let CueKind::Audio {
            last_slice_play_count,
            ..
        } = kind
        {
            *last_slice_play_count = openlab_core::PlayCount::Endless;
        }
    });
    booth.edit(endless.unwrap());
    booth.add_waits(&[1.0; 30]);
    let click = |s: &mut Screen, cue: &openlab_core::Cue| {
        let title = openlab_app::cues::title(s.store(), cue);
        let at = s.row(&title).center();
        s.click_at(at, NONE);
        s.settle();
    };
    for cue in [&bed, &looped, &held] {
        click(booth, cue);
        booth.key(NONE, Key::Space);
        booth.advance(0.5);
    }
    click(booth, &held);
    booth.key(NONE, Key::P);
    booth.advance(3.0);
    let state = |s: &Screen, cue: &openlab_core::Cue| s.store().state(cue.id).state;
    let states = [
        WireCueState::Running,
        WireCueState::Running,
        WireCueState::Paused,
    ];
    let all = |s: &Screen| [&bed, &looped, &held].map(|c| state(s, c));
    assert_eq!(all(booth), states);
    booth.h.set_size(egui::vec2(1100.0, 760.0));
    booth.settle();
    let first = booth.row_names()[0].clone();
    let over = booth.row(&first).center();
    wheel(booth, over, -30.0);
    assert_ne!(booth.row_drawn(&first).map(|r| r.center()), Some(over));

    let mut pair = pair.join(false, false);
    pair.laptop.h.set_size(egui::vec2(1100.0, 760.0));
    pair.laptop.settle();
    pair.until("the same states", |b, l| {
        all(b) == states && all(l) == states
    });
    assert_eq!(pair.laptop.row_names(), pair.booth.row_names());
    let titles = [&bed, &looped, &held].map(|c| openlab_app::cues::title(pair.booth.store(), c));
    let row = |s: &Screen, title: &str| SHOWN.map(|field| s.cell_words(title, field));
    let mut before = Vec::new();
    for _ in 0..2 {
        pair.booth.advance(0.7);
        // Each has the same words in the rows, the times that count among them.
        pair.until("the same rows", |b, l| {
            titles.iter().all(|t| row(b, t) == row(l, t))
        });
        let now: Vec<_> = titles.iter().map(|t| row(&pair.laptop, t)).collect();
        if !before.is_empty() {
            assert_ne!(now[0], before[0], "it counts");
            assert_ne!(now[1], before[1], "the loop too");
            assert_eq!(now[2], before[2], "a paused time stands still");
        }
        before = now;
    }

    // The waveform and the meter of the cue that plays, in both.
    for s in [&mut pair.booth, &mut pair.laptop] {
        select(s, bed.id);
        s.click("Timing & Loops");
    }
    pair.until("its waves in both", |b, l| waves(b) && waves(l));
    let drawn = [&pair.booth, &pair.laptop].map(|s| {
        let wave = s.h.get_by_role_and_label(Role::Image, "Waveform").rect();
        wave_columns(s, wave)
    });
    assert_eq!(drawn[0], drawn[1], "the same waves");
    for s in [&mut pair.booth, &mut pair.laptop] {
        s.click("Levels");
        s.settle();
    }
    let peak = |s: &Screen| {
        let cues = &s.store().meters.cues;
        cues.iter()
            .find(|m| m.cue == bed.id)
            .and_then(|m| m.peaks.first().copied())
    };
    let mut seen = [false, false];
    for _ in 0..50 {
        pair.booth.advance(0.1);
        pair.until("the news", |_, l| peak(l).is_some());
        for (seen, s) in seen.iter_mut().zip([&pair.booth, &pair.laptop]) {
            *seen |= meter(s) > 0.3;
        }
        if seen == [true, true] {
            break;
        }
    }
    assert_eq!(seen, [true, true], "the meter moves in both");
    let (here, there) = (peak(&pair.booth), peak(&pair.laptop));
    assert!((here.unwrap() - there.unwrap()).abs() < 0.05);

    // Laptop's list is scrolled down and a cue chosen there: Booth's stays as it is.
    let place = pair.booth.row(&titles[0]);
    let chosen = pair.booth.selected();
    let over = pair.laptop.row(&titles[0]).center();
    for _ in 0..40 {
        wheel(&mut pair.laptop, over, -30.0);
    }
    assert_eq!(pair.laptop.row_drawn(&titles[0]), None, "scrolled away");
    let names = pair.laptop.row_names();
    let drawn = |name: &&String| pair.laptop.row_drawn(name).is_some();
    let last = names.iter().rev().filter(drawn).nth(3).unwrap().clone();
    let at = pair.laptop.row(&last).center();
    pair.laptop.click_at(at, NONE);
    pair.laptop.settle();
    pair.booth.settle();
    assert_eq!(pair.laptop.selected(), std::slice::from_ref(&last));
    assert_eq!(pair.booth.selected(), chosen);
    assert_eq!(pair.booth.row(&titles[0]), place);
    // Nor does Booth's move Laptop's.
    let place = pair.laptop.row(&last);
    wheel(&mut pair.booth, over, 60.0);
    assert!(pair.booth.row_drawn(&first).is_some(), "back at the top");
    pair.laptop.settle();
    assert_eq!(pair.laptop.row(&last), place);
    assert_eq!(all(&pair.laptop), states, "it plays on");
}

#[test]
fn renaming_space_and_esc_with_view_only_are_refused_with_the_reason_and_a_flag_and_notes_are_taken()
 {
    let mut pair = Pair::joined(false, false);
    let row = pair.laptop.row(ONE).center();
    pair.laptop.click_at(row, NONE);
    pair.laptop.key(NONE, Key::N);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::NeedsEdit));
    assert!(pair.laptop.window().editing.is_none());
    assert!(pair.laptop.go_button().accesskit_node().is_disabled());
    for key in [Key::Space, Key::Escape] {
        let count = pair.laptop.doc().refused_count;
        pair.laptop.key(NONE, key);
        assert_eq!(pair.laptop.doc().refused_count, count + 1, "{key:?}");
        assert_eq!(pair.laptop.strip(), refused(ErrorCode::NeedsControl));
    }
    assert!(!pair.laptop.enabled(Role::TextInput, strings::NAME));
    assert!(!pair.laptop.enabled(Role::CheckBox, strings::ARMED));
    pair.laptop.click(strings::FLAGGED);
    pair.until("the flag", |b, _| b.store().cue(cue_id(1)).unwrap().flagged);
    pair.laptop.type_in(strings::NOTES, "Slower");
    pair.laptop.key_unanswered(NONE, Key::Tab);
    pair.until("the notes", |b, _| {
        b.store().cue(cue_id(1)).unwrap().notes == "Slower"
    });
    assert_eq!(pair.booth.name_of(1), "cue 1");
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
}

#[test]
fn with_edit_a_change_shows_in_both_windows_and_space_is_still_refused() {
    let mut pair = Pair::joined(true, false);
    assert!(pair.laptop.shows("View and edit"));
    pair.laptop.rename(ONE, "Overture");
    pair.until("the new name", |b, l| {
        b.name_of(1) == "Overture" && l.name_of(1) == "Overture"
    });
    pair.laptop.key(NONE, Key::Space);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::NeedsControl));
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
}

#[test]
fn with_control_space_starts_the_cue_on_the_host_and_esc_stops_it() {
    let mut pair = Pair::joined(false, true);
    assert!(!pair.laptop.go_button().accesskit_node().is_disabled());
    pair.laptop.key(NONE, Key::Space);
    pair.until("GO on the host", |b, _| {
        b.state_of(1) == WireCueState::Running
    });
    let list = pair.booth.window().list;
    pair.until("the playhead in both", |b, l| {
        [b, l].map(|s| s.store().playhead(list)) == [Some(cue_id(2)); 2]
    });
    pair.laptop.key(NONE, Key::Escape);
    pair.booth.advance(5.0);
    pair.until("it has stopped", |b, l| {
        [b, l].map(|s| s.state_of(1)) == [WireCueState::Idle; 2]
    });
    assert_eq!(pair.laptop.doc().refused, None);
}

/// The GO pressed right after Esc in a remote window goes at once: this computer's own engine, too busy to
/// answer its panic, holds up nothing on another.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn go_right_after_esc_in_a_remote_window_waits_for_no_answer_of_ones_own_engine() {
    let mut pair = Pair::joined(false, true);
    let paused = pair.laptop.pause_engine();
    let before = pair.laptop.h.state().client.waiting();
    pair.laptop.key_unanswered(NONE, Key::Escape);
    pair.laptop.key_unanswered(NONE, Key::Space);
    let sent = pair.laptop.h.state().client.waiting() - before;
    assert_eq!(sent, 3, "a panic for each computer, and the GO");
    drop(paused);
    pair.until("GO on the host", |b, _| {
        b.state_of(1) == WireCueState::Running
    });
}

#[test]
fn esc_in_a_window_of_ones_own_stops_no_other_computer() {
    let mut pair = Pair::joined(false, true);
    pair.booth.key(NONE, Key::Space);
    pair.until("it plays", |b, _| b.state_of(1) == WireCueState::Running);
    // A show of Laptop's own, in front.
    pair.laptop.key(CTRL, Key::N);
    pair.until("Laptop's own", |_, l| l.h.state().windows().len() == 2);
    let own: DocKey = pair.laptop.h.state().windows()[1].key;
    assert!(!pair.laptop.h.state().client.doc(own).unwrap().is_remote());
    pair.laptop.h.state_mut().client.panic();
    pair.laptop.settle();
    pair.booth.advance(5.0);
    assert_eq!(pair.booth.state_of(1), WireCueState::Running);
}

#[test]
fn both_naming_one_cue_leaves_the_last_name_in_both_windows() {
    let mut pair = Pair::joined(true, false);
    pair.laptop.rename(ONE, "First");
    pair.until("the first", |b, _| b.name_of(1) == "First");
    pair.booth.rename("1 \u{b7} First", "Last");
    pair.until("the last", |b, l| {
        b.name_of(1) == "Last" && l.name_of(1) == "Last"
    });
}

#[test]
fn undo_on_the_host_takes_back_its_own_rename_and_the_menu_names_it() {
    let mut pair = Pair::joined(true, false);
    pair.booth.rename(ONE, "Mine");
    pair.laptop.until("Mine", |l| l.name_of(1) == "Mine");
    pair.laptop.rename(TWO, "Theirs");
    pair.until("Theirs", |b, _| b.name_of(2) == "Theirs");
    let step = pair.booth.store().document.undo_name;
    assert!(step.is_some());
    let item = strings::undo(openlab_app::ui::actions::Action::Undo, step);
    pair.booth.menu(strings::menu::EDIT, &item);
    pair.until("its own is back", |b, l| {
        b.name_of(1) == "cue 1" && l.name_of(1) == "cue 1"
    });
    assert_eq!(pair.booth.name_of(2), "Theirs");
}

#[test]
fn deleting_while_an_editor_is_joined_asks_first_and_cancel_keeps_the_cue() {
    let mut pair = Pair::joined(true, false);
    let row = pair.booth.row(ONE).center();
    pair.booth.click_at(row, NONE);
    pair.booth.key(NONE, Key::Delete);
    assert!(pair.booth.shows(words::DELETE_FINAL));
    pair.booth.key(NONE, Key::Enter);
    assert!(
        pair.booth.shows(words::DELETE_FINAL),
        "Return deletes nothing"
    );
    pair.booth.click(strings::CANCEL);
    pair.booth.settle();
    assert_eq!(pair.booth.name_of(1), "cue 1");
    // Asked again, Show Mode takes the question away.
    pair.booth.key(NONE, Key::Delete);
    let key = pair.booth.window().key;
    for on in [true, false] {
        let mode = openlab_core::protocol::Request::SetShowMode { on };
        pair.booth.h.state_mut().client.tell(key, mode);
        pair.booth
            .until("the mode", |s| s.store().document.show_mode == on);
        assert!(pair.booth.h.state().question().is_none());
    }
    pair.booth.key(NONE, Key::Delete);
    pair.booth.click_button("Delete");
    pair.until("it is gone", |b, l| {
        [b, l].iter().all(|s| s.store().cue(cue_id(1)).is_none())
    });
    // In the remote window it is always asked: the show computer's operator can edit.
    let row = pair.laptop.row(TWO).center();
    pair.laptop.click_at(row, NONE);
    pair.laptop.key(NONE, Key::Delete);
    assert!(pair.laptop.shows(words::DELETE_FINAL));
}

#[test]
fn deleting_with_no_other_editor_asks_nothing() {
    let mut pair = Pair::joined(false, false);
    let row = pair.booth.row(ONE).center();
    pair.booth.click_at(row, NONE);
    pair.booth.key(NONE, Key::Delete);
    assert!(pair.booth.h.state().question().is_none());
    assert!(pair.booth.store().cue(cue_id(1)).is_none());
    pair.booth.key(CTRL, Key::Z);
    assert_eq!(pair.booth.name_of(1), "cue 1");
}

#[test]
fn show_mode_on_the_host_makes_the_remote_view_only_at_once_with_a_name_and_notes_half_typed() {
    let mut pair = Pair::joined(true, true);
    assert!(pair.laptop.shows("View, edit and control"));
    let cell = pair.laptop.cell(ONE, Field::Name);
    pair.laptop.double(cell);
    pair.laptop.type_text("Half");
    assert!(pair.laptop.window().editing.is_some());
    pair.booth.click("Show Mode");
    pair.until("it is locked", |_, l| l.doc().edit_locked());
    assert!(pair.laptop.window().editing.is_none());
    pair.until("it says why", |_, l| l.shows("Show Mode: view only"));
    pair.laptop.key(NONE, Key::Space);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::ShowModeViewOnly));
    assert_eq!(pair.booth.name_of(1), "cue 1");
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
    pair.booth.click("Edit Mode");
    pair.until("the rights are back", |_, l| !l.doc().edit_locked());
    pair.until("it says so", |_, l| l.shows("View, edit and control"));

    // Notes half typed are not sent, and not lost.
    let row = pair.laptop.row(ONE).center();
    pair.laptop.click_at(row, NONE);
    pair.laptop.type_in(strings::NOTES, "Watch the lamp");
    pair.booth.click("Show Mode");
    pair.until("it is locked again", |_, l| l.doc().edit_locked());
    pair.laptop.settle();
    let kept = pair.laptop.dir.path().join("openLab/unsaved-notes.txt");
    pair.until("they are kept", |_, _| kept.exists());
    let text = std::fs::read_to_string(kept).unwrap();
    assert!(text.contains("Watch the lamp"), "{text}");
    assert_eq!(pair.booth.store().cue(cue_id(1)).unwrap().notes, "");
}

#[test]
fn edit_buttons_and_items_open_the_hosts_settings_and_editors() {
    let mut pair = Pair::joined(true, false);
    let list = pair.booth.window().list;
    let mut made = Vec::new();
    for (index, kind) in ["audio", "video", "midi", "mic"].into_iter().enumerate() {
        let cue = openlab_app::cues::new_cue(kind, pair.booth.store().workspace(), None).unwrap();
        made.push(cue.id);
        let at = openlab_core::Position {
            list,
            parent: None,
            index,
        };
        pair.booth.edit(Command::AddCue {
            at,
            cue,
            auto_number: true,
        });
    }
    let all = made.clone();
    pair.until("the cues", |_, l| {
        all.iter().all(|c| l.store().cue(*c).is_some())
    });
    // Another computer's show is not made a template of this one.
    let s = &mut pair.laptop;
    s.click(menu::FILE);
    let item = s.h.get_by_label_contains(menu::SAVE_AS_TEMPLATE);
    assert!(item.accesskit_node().is_disabled());
    s.key(NONE, Key::Escape);
    let key = pair.laptop.window().key;
    for (cue, tab, button) in [
        (made[0], "Levels", strings::LEVEL_EDIT_PATCH),
        (made[0], "I/O", strings::EDIT_PATCH),
        (made[1], "I/O", strings::EDIT_STAGE),
        (made[2], "Settings", strings::MIDI_EDIT_PATCHES),
        (made[3], "I/O", strings::EDIT_PATCH),
    ] {
        let s = &mut pair.laptop;
        s.h.state_mut().window_mut(key).unwrap().selection.set(cue);
        s.settle();
        let at = s.by_role(Role::Tab, tab).unwrap();
        s.click_at(at, NONE);
        s.settle();
        if button == strings::MIDI_EDIT_PATCHES {
            let popup = s.by_role(Role::ComboBox, strings::MIDI_PATCH).unwrap();
            s.click_at(popup, NONE);
        }
        let count = s.doc().refused_count;
        s.click_button(button);
        s.settle();
        assert_eq!(
            s.doc().refused_count,
            count,
            "{tab}, {button}: {}",
            s.strip()
        );
        let window = s.window();
        let editors =
            usize::from(window.settings.patch.is_some()) + window.settings.open_stages().len();
        assert!(window.settings_open || editors > 0, "{tab}, {button}");
        let window = s.h.state_mut().window_mut(key).unwrap();
        window.settings_open = false;
        window.settings = Default::default();
        s.settle();
    }
}

#[test]
fn a_hotkey_both_shows_use_starts_the_cue_here_with_the_remote_window_in_front() {
    let mut pair = Pair::joined(false, true);
    pair.laptop.key(CTRL, Key::N);
    pair.until("Laptop's own", |_, l| l.h.state().windows().len() == 2);
    let hotkey = openlab_core::Hotkey {
        key: "f5".into(),
        modifiers: Default::default(),
    };
    let with_hotkey = |list, index, n| {
        let mut cue = common::cue(n, openlab_core::CueKind::Wait { duration: 30.0 });
        cue.triggers.hotkey = Some(hotkey.clone());
        cue.triggers.hotkey_enabled = true;
        let at = openlab_core::Position {
            list,
            parent: None,
            index,
        };
        Command::AddCue {
            at,
            cue,
            auto_number: true,
        }
    };
    let list = pair.booth.window().list;
    pair.booth.edit(with_hotkey(list, 2, 7));
    let (own, list) = {
        let window = &pair.laptop.h.state().windows()[1];
        (window.key, window.list)
    };
    let command = with_hotkey(list, 0, 8);
    pair.laptop.h.state_mut().client.edit(own, command, None);
    pair.until("both cues", |_, l| {
        l.store().cue(cue_id(7)).is_some()
            && l.store_of(own).is_some_and(|s| s.cue(cue_id(8)).is_some())
    });
    // Its own window takes none of the keys pressed in the remote one, in front.
    let _windows = own_windows(&pair.laptop);
    pair.laptop.key(NONE, Key::F5);
    pair.until("the cue here", |_, l| {
        l.store_of(own)
            .is_some_and(|s| s.state(cue_id(8)).state == WireCueState::Running)
    });
    assert_eq!(pair.laptop.doc().refused, None);
    pair.booth.settle();
    assert_eq!(pair.booth.state_of(7), WireCueState::Idle);

    // The same of a cue list's own hotkey, a GO on it: the playhead goes on.
    let next = common::cue(9, openlab_core::CueKind::Wait { duration: 30.0 });
    let plain = next.triggers.clone();
    let triggers = |hotkey: Option<openlab_core::Hotkey>| CueProperty::Triggers {
        value: openlab_core::Triggers {
            hotkey_enabled: hotkey.is_some(),
            hotkey,
            ..plain.clone()
        },
    };
    let commands = vec![
        Command::SetCueProperty {
            id: cue_id(8),
            property: triggers(None),
        },
        Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: None,
                index: 1,
            },
            cue: next,
            auto_number: true,
        },
        Command::SetCueListProperty {
            id: list,
            property: triggers(Some(hotkey.clone())),
        },
    ];
    let command = Command::Transaction { commands };
    pair.laptop.h.state_mut().client.edit(own, command, None);
    pair.until("the list's hotkey", |_, l| {
        l.store_of(own)
            .is_some_and(|s| s.cue(cue_id(9)).is_some() && s.playhead(list) == Some(cue_id(8)))
    });
    pair.laptop.key(NONE, Key::F5);
    pair.until("GO on the list here", |_, l| {
        l.store_of(own)
            .is_some_and(|s| s.playhead(list) == Some(cue_id(9)))
    });
    assert_eq!(pair.laptop.doc().refused, None);
    pair.booth.settle();
    assert_eq!(pair.booth.state_of(7), WireCueState::Idle);
}

#[test]
fn a_remote_lists_own_triggers_are_read_with_view_only_edited_with_edit_and_its_key_is_refused() {
    let mut pair = Pair::joined(false, false);
    let shown = pair.booth.window().list;
    let settings = |s: &Screen| s.store().list(shown).map(|l| (*l.settings).clone());
    let name = pair.laptop.store().list(shown).unwrap().name.clone();
    pair.laptop.key(CTRL, Key::L);
    pair.laptop.settle();
    let row = pair.laptop.by_role(Role::ListItem, &name).unwrap();
    pair.laptop.click_at(row, NONE);
    pair.laptop.settle();
    // Its notes and flag take Edit too: View is for those of cues.
    for (role, field) in [
        (Role::CheckBox, strings::FLAGGED),
        (Role::CheckBox, strings::ARMED),
        (Role::TextInput, strings::NOTES),
    ] {
        assert!(!pair.laptop.enabled(role, field), "{field}");
    }
    pair.laptop.click("Triggers");
    pair.laptop.settle();
    assert!(!pair.laptop.enabled(Role::CheckBox, strings::HOTKEY_ON));
    assert!(!pair.laptop.enabled(Role::Button, strings::HOTKEY_SET));
    pair.laptop.click(strings::HOTKEY_SET);
    pair.laptop.settle();
    assert!(!pair.laptop.shows(strings::HOTKEY_PRESS));

    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    let edit = words::of_computer(words::EDIT, "Laptop");
    let at = pair.booth.by_role(Role::CheckBox, &edit).unwrap();
    pair.booth.click_at(at, NONE);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    pair.laptop.click(strings::HOTKEY_SET);
    pair.laptop.settle();
    pair.laptop.key(NONE, Key::F5);
    pair.until("the key in both", |b, l| {
        settings(b).is_some_and(|s| s.triggers.hotkey_enabled) && settings(l) == settings(b)
    });
    // Pressed here, it is a key of the show computer.
    pair.laptop.key(NONE, Key::F5);
    assert_eq!(pair.laptop.strip(), words::HOTKEY);
    pair.booth.settle();
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
}

/// A list dragged in the sidebar of another computer's show: with View only it is not picked up,
/// with Edit it is in its new place on both.
#[test]
fn a_remote_shows_lists_are_put_in_order_only_with_edit() {
    let mut pair = Pair::joined(false, false);
    let first = pair.booth.window().list;
    let second = CueListId(uuid::Uuid::from_u128(900));
    pair.booth.edit(Command::AddCueList {
        index: 1,
        id: second,
        name: "Effects".into(),
    });
    let order = |s: &Screen| -> Vec<_> {
        let lists = &s.store().workspace().cue_lists;
        lists.iter().map(|l| l.id).collect()
    };
    pair.until("the list in both", |_, l| order(l) == [first, second]);
    pair.laptop.key(CTRL, Key::L);
    pair.laptop.settle();
    let name = pair.laptop.store().list(first).unwrap().name.clone();
    let from = pair.laptop.by_role(Role::ListItem, "Effects").unwrap();
    let to = pair.laptop.by_role(Role::ListItem, &name).unwrap() - egui::vec2(0.0, 8.0);
    pair.laptop.drag(from, to);
    pair.booth.settle();
    assert_eq!(order(&pair.laptop), [first, second]);
    assert_eq!(order(&pair.booth), [first, second]);

    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    let edit = words::of_computer(words::EDIT, "Laptop");
    let at = pair.booth.by_role(Role::CheckBox, &edit).unwrap();
    pair.booth.click_at(at, NONE);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    pair.laptop.drag(from, to);
    pair.until("the new order in both", |b, l| {
        order(l) == [second, first] && order(b) == [second, first]
    });
}

/// C5: a cue of another computer's show dragged with Alt held: with View only it is not picked up,
/// with Edit its copy is in both.
#[test]
fn a_remote_shows_cue_is_copied_by_a_drag_only_with_edit() {
    let mut pair = Pair::joined(false, false);
    let count = |s: &Screen| s.store().list(s.window().list).unwrap().cues.len();
    let before = count(&pair.booth);
    let from = pair.laptop.row(ONE).center();
    let to = pair.laptop.row(TWO).center_bottom() - egui::vec2(0.0, 2.0);
    pair.laptop.carry(from, to, Modifiers::ALT);
    assert_eq!(pair.laptop.window().drag, None);
    pair.laptop.let_go(to, Modifiers::ALT);
    pair.booth.settle();
    assert_eq!((count(&pair.booth), count(&pair.laptop)), (before, before));

    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    let edit = words::of_computer(words::EDIT, "Laptop");
    let at = pair.booth.by_role(Role::CheckBox, &edit).unwrap();
    pair.booth.click_at(at, NONE);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    pair.laptop.carry(from, to, Modifiers::ALT);
    pair.laptop.let_go(to, Modifiers::ALT);
    pair.until("the copy in both", |b, l| {
        count(b) == before + 1 && count(l) == before + 1
    });
    let list = pair.booth.window().list;
    assert_eq!(pair.booth.store().list(list).unwrap().cues[2].name, "cue 1");
}

/// With the link down the sidebar's pointer on the list GO is on is an outline, as the cue list's.
#[test]
fn the_sidebars_pointer_on_gos_list_is_an_outline_while_the_link_is_down() {
    let mut pair = Pair::joined(false, false);
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    pair.booth.edit(Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    });
    pair.until("the list", |_, l| l.store().list(other).is_some());
    let laptop = &mut pair.laptop;
    laptop.key(CTRL, Key::L);
    laptop.settle();
    let key = laptop.window().key;
    let app = laptop.h.state_mut();
    app.client.doc_mut(key).unwrap().store.go_to(other);
    // Whether each pointer drawn, the cue list's and the sidebar's, is filled.
    let filled = |s: &Screen| -> Vec<bool> {
        let shapes = s.h.output().shapes.iter();
        let pointer = |c: &egui::epaint::ClippedShape| match &c.shape {
            egui::Shape::Path(p) if p.closed && p.points.len() == 3 => {
                let width = egui::Rect::from_points(&p.points).width();
                (width == 10.0).then_some(p.fill.a() > 0)
            }
            _ => None,
        };
        shapes.filter_map(pointer).collect()
    };
    link(laptop, RemoteLink::Connected);
    assert_eq!(filled(laptop), [true, true]);
    link(laptop, RemoteLink::Retrying);
    assert_eq!(filled(laptop), [false, false]);
}

/// Where GO is and why a key did nothing stand side by side in a list window's foot.
#[test]
fn a_remote_list_windows_foot_has_room_for_where_go_is_and_for_a_refusal() {
    let mut pair = Pair::joined(false, false);
    let other = openlab_core::CueListId(uuid::Uuid::from_u128(77));
    pair.booth.edit(Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    });
    pair.until("the list", |_, l| l.store().list(other).is_some());
    pair.laptop.key(CTRL, Key::L);
    pair.laptop.click(strings::OPEN_IN_WINDOW);
    pair.laptop.settle();
    let key = pair.laptop.window().key;
    pair.laptop.key(NONE, Key::Space);
    let app = pair.laptop.h.state_mut();
    app.client.doc_mut(key).unwrap().store.go_to(other);
    pair.laptop.frame();
    pair.laptop.frame();
    let reason = refused(ErrorCode::NeedsControl);
    let go = strings::go_elsewhere("Other");
    let mut feet: Vec<_> = (pair.laptop.h.query_all_by_label(&reason))
        .chain(pair.laptop.h.query_all_by_label(&go))
        .map(|n| n.rect())
        .collect();
    feet.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    let [.., a, b] = feet.as_slice() else {
        panic!("{feet:?}");
    };
    assert!((a.center().y - b.center().y).abs() < 4.0, "{feet:?}");
    assert!(!a.intersects(*b), "{a:?} over {b:?}");
}

#[test]
fn lost_notes_of_ones_own_show_get_their_card_while_the_remote_one_is_in_show_mode() {
    let mut pair = Pair::new();
    let (address, code) = pair.share();
    open_show(&mut pair.laptop, "Second");
    pair.laptop.menu(strings::menu::FILE, words::CONNECT_MENU);
    pair.laptop.type_in(words::ADDRESS, &address);
    pair.laptop.type_in(words::CODE, &code);
    pair.laptop.click_button(words::CONNECT);
    let _windows = own_windows(&pair.laptop);
    pair.until("both are here", |_, l| l.h.state().windows().len() == 2);
    pair.booth.click(strings::settings::DONE);
    pair.booth.click("Show Mode");
    let remote = pair.laptop.h.state().windows()[1].key;
    pair.until("the host is in Show Mode", |_, l| {
        l.store_of(remote).is_some_and(|s| s.document.show_mode)
    });
    let s = &mut pair.laptop;
    s.frame();
    let row = s.row(ONE).center();
    s.click_at(row, NONE);
    s.key(NONE, Key::O);
    s.type_text("Watch the lamp");
    s.edit(Command::RemoveCue { id: cue_id(1) });
    s.settle();
    assert!(s.shows(strings::NOTES_NOT_SAVED), "the card, not a line");
}

// Losing and ending

#[test]
fn a_lost_connection_greys_the_remote_window_says_so_and_nothing_pressed_meanwhile_is_sent() {
    let mut pair = Pair::joined(true, true);
    kill(&pair.booth);
    pair.laptop.until("the link is down", |l| {
        l.doc().store.remote.as_ref().unwrap().link == RemoteLink::Retrying
    });
    assert!(pair.laptop.shows("No connection to Booth"));
    assert!(rights_at(&pair.laptop).is_none());
    assert!(pair.laptop.go_button().accesskit_node().is_disabled());
    assert!(pair.laptop.doc().edit_locked() && pair.laptop.doc().notes_locked());
    let waiting = pair.laptop.h.state().client.waiting();
    pair.laptop.key_unanswered(NONE, Key::Space);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::HostUnreachable));
    let key = pair.laptop.window().key;
    let flag = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Flagged { value: true },
    };
    let call = pair.laptop.h.state_mut().client.edit(key, flag, None);
    assert!(call.is_answered(), "refused here, never sent");
    assert_eq!(pair.laptop.h.state().client.waiting(), waiting);
    assert!(
        !pair.laptop.shows(strings::DISMISS),
        "no alarm: it is tried again"
    );
}

#[test]
fn giving_the_missing_right_takes_the_refusal_away_at_once_and_an_event_stays() {
    let mut pair = Pair::joined(false, false);
    pair.laptop.key(NONE, Key::Space);
    let said = pair.laptop.strip();
    assert_eq!(said, refused(ErrorCode::NeedsControl));
    assert!(
        said.contains("Have it ticked on the show computer"),
        "{said}"
    );
    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    let tick = |pair: &mut Pair, right| {
        let name = words::of_computer(right, "Laptop");
        let at = pair.booth.by_role(Role::CheckBox, &name).unwrap();
        pair.booth.click_at(at, NONE);
    };
    tick(&mut pair, words::CONTROL);
    pair.until("Control", |_, l| l.doc().control_refusal().is_none());
    pass(&mut pair.laptop, 3.0);
    assert_eq!(pair.laptop.strip(), "");
    assert!(!pair.laptop.shows(&said));
    // What happened to one press is as true as before.
    let late = refused(ErrorCode::TooLate);
    let key = pair.laptop.window().key;
    let doc = pair.laptop.h.state_mut().client.doc_mut(key).unwrap();
    doc.refuse(late.clone(), Some(ErrorCode::TooLate));
    tick(&mut pair, words::EDIT);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    assert_eq!(pair.laptop.strip(), late);
}

#[test]
fn a_lost_links_message_stands_whole_beside_a_refusal_and_a_long_name_is_cut_in_its_middle() {
    let mut pair = Pair::joined(false, true);
    let laptop = &mut pair.laptop;
    laptop.h.set_size(egui::vec2(800.0, 560.0));
    link(laptop, RemoteLink::Retrying);
    laptop.key_unanswered(NONE, Key::Space);
    let lost = "No connection to Booth. The show goes on there. Trying again\u{2026}";
    let message = drawn(laptop, lost).expect("the whole message").0;
    let refusal = drawn(laptop, &refused(ErrorCode::HostUnreachable));
    let refusal = refusal.expect("there is room for the refusal").0;
    assert!(refusal.left() > message.right() && refusal.right() <= 800.0);

    let long = format!("The rehearsal room's computer {}old", "very ".repeat(30));
    let key = laptop.window().key;
    laptop.h.state_mut().client.doc_mut(key).unwrap().store.host = Some(long);
    laptop.frame();
    laptop.frame();
    let all = laptop.drawn();
    let (said, at) = (all.iter())
        .find(|(text, _)| text.starts_with("No connection to The"))
        .expect("the message");
    assert!(
        said.ends_with("old. The show goes on there. Trying again\u{2026}"),
        "{said}"
    );
    assert!(at.right() <= 800.0, "{at}");
    assert!(drawn(laptop, &refused(ErrorCode::HostUnreachable)).is_none());
}

#[test]
fn the_link_back_takes_its_refusal_away_and_the_cues_are_dimmed_only_while_it_is_down() {
    let mut pair = Pair::joined(false, true);
    pair.laptop.key(NONE, Key::Space);
    pair.until("it plays", |_, l| l.state_of(1) == WireCueState::Running);
    pair.booth.advance(0.5);
    pair.until("its progress", |_, l| {
        l.store().progress.contains_key(&cue_id(1))
    });
    let laptop = &mut pair.laptop;
    // A selected row's marks are white: the other one is selected.
    let row = laptop.row(TWO).center();
    laptop.click_at(row, NONE);
    let green = openlab_app::ui::theme::Look::of(true).green;
    let greens = |s: &Screen| {
        fn count(shape: &egui::Shape, green: egui::Color32) -> usize {
            match shape {
                egui::Shape::Vec(all) => all.iter().map(|s| count(s, green)).sum(),
                egui::Shape::Rect(r) => {
                    usize::from(r.stroke.color == green && r.rect.height() < 40.0)
                }
                _ => 0,
            }
        }
        let shapes = &s.h.output().shapes;
        shapes.iter().map(|c| count(&c.shape, green)).sum::<usize>()
    };
    let strength = |s: &Screen| drawn(s, "cue 1").expect("the row").1;
    let live = strength(laptop);
    assert_eq!(greens(laptop), 1, "its progress is green");

    link(laptop, RemoteLink::Retrying);
    let dimmed = strength(laptop);
    assert!(dimmed < live / 3 * 2, "{dimmed} of {live}");
    assert_eq!(greens(laptop), 0);
    laptop.key_unanswered(NONE, Key::Space);
    assert_eq!(laptop.strip(), refused(ErrorCode::HostUnreachable));

    link(laptop, RemoteLink::Connected);
    pass(laptop, 3.0);
    assert_eq!(laptop.strip(), "");
    assert_eq!((strength(laptop), greens(laptop)), (live, 1));
}

#[test]
fn a_late_go_says_why_nothing_started() {
    // The show computer judges how late a GO is (its engine's tests); the window says what it
    // answered.
    let mut pair = Pair::joined(false, true);
    let key = pair.laptop.window().key;
    let client = &mut pair.laptop.h.state_mut().client;
    client
        .doc_mut(key)
        .unwrap()
        .refuse(refused(ErrorCode::TooLate), Some(ErrorCode::TooLate));
    pair.laptop.frame();
    pair.laptop.frame();
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::TooLate));
    assert!(pair.laptop.strip().contains("too late"));
}

/// Laptop has Booth's show open and forgets Booth in Connect to Show: it is asked first. Cancel
/// changes nothing. Confirmed, the window closes, the link ends and the key is forgotten, while
/// the show plays on where it runs; joining again needs a code.
#[test]
fn forgetting_the_computer_of_an_open_show_asks_and_then_closes_it() {
    let mut pair = Pair::joined(true, true);
    pair.booth
        .click_at(pair.booth.go_button().rect().center(), NONE);
    pair.until("the cue plays", |b, l| {
        [b, l]
            .iter()
            .all(|s| s.state_of(1) == WireCueState::Running)
    });
    let there = pair.laptop.doc().store.remote.clone().unwrap();
    let here = |b: &Screen| {
        let guests = &b.store().collaboration.as_ref().unwrap().guests;
        guests.iter().any(|g| g.address.is_some())
    };
    pair.laptop.menu(strings::menu::FILE, words::CONNECT_MENU);
    pair.until("Booth is listed", |_, l| {
        l.by_role(Role::ListItem, "Booth").is_some()
    });
    let ask = |pair: &mut Pair| {
        let row = pair.laptop.by_role(Role::ListItem, "Booth").unwrap();
        pair.laptop.click_at(row, NONE);
        pair.laptop.click_button(words::FORGET_HOST);
        assert!(pair.laptop.shows(&words::forget_open_title("Booth")));
        assert!(pair.laptop.shows(words::forget_open_text(1)));
        // Nothing has happened yet, and Return answers nothing.
        pair.laptop.key_unanswered(NONE, Key::Enter);
        pair.laptop.settle();
        assert!(pair.laptop.shows(&words::forget_open_title("Booth")));
        assert_eq!(pair.laptop.h.state().windows().len(), 1);
    };
    ask(&mut pair);
    let cancel = pair.laptop.by_role(Role::Button, strings::CANCEL).unwrap();
    pair.laptop.click_at(cancel, NONE);
    pair.laptop.settle();
    pair.booth.settle();
    assert!(!pair.laptop.shows(&words::forget_open_title("Booth")));
    assert_eq!(pair.laptop.h.state().connect.hosts.len(), 1);
    assert_eq!(pair.laptop.doc().store.remote.as_ref(), Some(&there));
    assert!(here(&pair.booth));

    ask(&mut pair);
    pair.laptop.click_button(words::FORGET_OPEN_CONFIRM);
    pair.until("it is closed and forgotten", |b, l| {
        let app = l.h.state();
        app.windows().is_empty() && app.connect.hosts.is_empty() && !here(b)
    });
    assert!(pair.laptop.h.state().connect.open, "the window stays");
    assert!(pair.laptop.shows(words::RECENT_NONE));
    assert_eq!(pair.booth.h.state().windows().len(), 1);
    assert_eq!(pair.booth.state_of(1), WireCueState::Running);
    pair.connect(&there.address, "");
    assert!(pair.laptop.shows(&refused(ErrorCode::CodeNeeded)));
}

/// With no show of its open a computer is forgotten at once, as ever.
#[test]
fn a_computer_with_no_show_open_here_is_forgotten_without_a_question() {
    let mut pair = Pair::joined(false, false);
    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.until("it is left", |_, l| l.h.state().windows().is_empty());
    pair.laptop.click_button(words::CONNECT_TITLE);
    pair.until("Booth is listed", |_, l| l.shows("Booth"));
    let row = pair.laptop.by_role(Role::ListItem, "Booth").unwrap();
    pair.laptop.click_at(row, NONE);
    pair.laptop.click_button(words::FORGET_HOST);
    pair.until("it is forgotten", |_, l| {
        l.h.state().connect.hosts.is_empty()
    });
}

/// Only another computer's show is open here: the app's preferences are this computer's own
/// engine's, read and changed all the same.
#[test]
fn preferences_beside_a_joined_show_are_this_computers_own() {
    use openlab_app::strings::settings as page;
    let mut pair = Pair::joined(false, false);
    let values = |s: &Screen| {
        let machine = s.h.state().preferences.state.machine.as_ref();
        machine.and_then(|m| m.values).map(|v| v.0)
    };
    pair.laptop
        .menu(strings::menu::FILE, strings::menu::PREFERENCES);
    pair.until("the values", |_, l| {
        values(l).is_some() && l.shows(page::AUTOSAVE_AFTER)
    });
    assert!(!pair.laptop.shows(page::ASKING));
    let state = &pair.laptop.h.state().preferences.state;
    assert!(state.problem.is_none() && state.devices.is_some());
    pair.laptop.type_in(page::AUTOSAVE_AFTER, "45");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("the new value", |_, l| values(l) == Some(45));
    pair.booth
        .menu(strings::menu::FILE, strings::menu::PREFERENCES);
    pair.until("the other's own", |b, _| values(b).is_some());
    assert_ne!(values(&pair.booth), Some(45), "it keeps its own");
}

#[test]
fn forgetting_a_computer_closes_its_window_with_the_reason_and_it_needs_a_code_again() {
    let mut pair = Pair::joined(true, false);
    let address = pair
        .laptop
        .doc()
        .store
        .remote
        .as_ref()
        .unwrap()
        .address
        .clone();
    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    pair.booth
        .click_button(&words::of_computer(words::FORGET, "Laptop"));
    pair.until("its window is gone", |b, l| {
        l.h.state().windows().is_empty() && b.shows(words::NOBODY)
    });
    let (title, why) = words::ended("Demo", "Booth", RemoteEnd::Forgotten);
    assert!(pair.laptop.shows(&title) && pair.laptop.shows(&why));
    pair.laptop.click(strings::DISMISS);
    assert!(!pair.laptop.shows(&title));
    pair.connect(&address, "");
    assert!(pair.laptop.shows(&refused(ErrorCode::CodeNeeded)));
}

#[test]
fn closing_the_show_on_the_host_closes_the_remote_window_and_says_so() {
    let mut pair = Pair::joined(false, false);
    pair.booth.key_unanswered(CTRL, Key::W);
    pair.until("both are closed", |b, l| {
        b.h.state().windows().is_empty() && l.h.state().windows().is_empty()
    });
    let (_, why) = words::ended("Demo", "Booth", RemoteEnd::ShowClosed);
    assert!(pair.laptop.shows(&why));
    assert!(pair.laptop.h.state().question().is_none());
}

/// The system's windows of Laptop's other shows, drawn as eframe draws them: each in a pass of its
/// own inside the first window's, with keys of its own.
#[derive(Default)]
struct OwnWindows {
    /// Drawn since it was last looked at.
    drawn: Vec<ViewportId>,
    keys: Vec<Event>,
}

fn own_windows(s: &Screen) -> Rc<RefCell<OwnWindows>> {
    let all = Rc::new(RefCell::new(OwnWindows::default()));
    let seen = Rc::clone(&all);
    egui::Context::set_immediate_viewport_renderer(move |ctx, mut window| {
        let id = window.ids.this;
        let mut input = RawInput {
            viewport_id: id,
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events: std::mem::take(&mut seen.borrow_mut().keys),
            ..RawInput::default()
        };
        let front = ViewportInfo {
            focused: Some(true),
            minimized: Some(false),
            ..ViewportInfo::default()
        };
        input.viewports = std::iter::once((id, front)).collect();
        let mut out = ctx.run_ui(input, |ui| (window.viewport_ui_cb)(ui));
        out.textures_delta.clear();
        seen.borrow_mut().drawn.push(id);
    });
    s.h.ctx.set_embed_viewports(false);
    all
}

#[test]
fn a_show_of_ones_own_keeps_its_window_and_keys_when_the_remote_one_before_it_closes_minimised() {
    use eframe::egui::ViewportCommand as V;
    let mut pair = Pair::joined(false, false);
    // Laptop's own show opens after the remote one, whose window is the app's first.
    pair.laptop.key(CTRL, Key::N);
    pair.until("Laptop's own", |_, l| l.h.state().windows().len() == 2);
    let (key, list) = {
        let window = &pair.laptop.h.state().windows()[1];
        (window.key, window.list)
    };
    let add = Command::AddCue {
        at: openlab_core::Position {
            list,
            parent: None,
            index: 0,
        },
        cue: common::cue(9, openlab_core::CueKind::Wait { duration: 30.0 }),
        auto_number: true,
    };
    let client = &mut pair.laptop.h.state_mut().client;
    client.edit(key, add, None);
    client.tell(
        key,
        openlab_core::protocol::Request::SetShowMode { on: true },
    );
    pair.laptop.settle();

    let windows = own_windows(&pair.laptop);
    let root = pair.laptop.h.input_mut().viewports.entry(ViewportId::ROOT);
    let root = root.or_default();
    (root.minimized, root.focused) = (Some(true), Some(false));
    pair.laptop.frame();
    let own = windows.borrow().drawn[0];
    pair.laptop.commands.clear();

    pair.booth.key_unanswered(CTRL, Key::W);
    pair.until("the remote one is gone", |_, l| {
        l.h.state().windows().len() == 1
    });
    assert_eq!(pair.laptop.window().key, key);
    windows.borrow_mut().drawn.clear();
    pair.laptop.frame();
    assert_eq!(windows.borrow().drawn, [own], "the window it had");
    let asked = &pair.laptop.commands;
    assert!(asked.contains(&V::Visible(false)), "no show, no window");
    assert!(!asked.iter().any(|c| matches!(c, V::InnerSize(_))));

    // GO works there.
    for pressed in [true, false] {
        windows.borrow_mut().keys.push(Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: NONE,
        });
    }
    pair.until("GO", |_, l| l.state_of(9) == WireCueState::Running);

    // With no show left the first window is there again, the launcher.
    let closed = pair.laptop.h.state_mut().client.close(key, true);
    pair.until("the launcher", |_, l| l.h.state().windows().is_empty());
    assert!(closed.take().is_some_and(|a| a.is_ok()));
    assert!(pair.laptop.commands.contains(&V::Visible(true)));
    assert!(pair.laptop.commands.contains(&V::Minimized(false)));
}

#[test]
fn closing_the_remote_window_asks_nothing_and_the_hosts_show_plays_on() {
    let mut pair = Pair::joined(true, false);
    pair.booth.key(NONE, Key::Space);
    pair.until("it plays", |_, l| l.state_of(1) == WireCueState::Running);
    // An edit just made still gets there.
    let cell = pair.laptop.cell(TWO, Field::Name);
    pair.laptop.double(cell);
    pair.laptop.type_text("Finale");
    pair.laptop.key_unanswered(CTRL, Key::W);
    assert!(pair.laptop.h.state().question().is_none());
    pair.until("it is left", |_, l| l.h.state().windows().is_empty());
    assert!(
        !pair.laptop.shows("has closed here"),
        "the operator closed it"
    );
    pair.until("the edit", |b, _| b.name_of(2) == "Finale");
    assert_eq!(pair.booth.state_of(1), WireCueState::Running);
    assert_eq!(pair.booth.h.state().windows().len(), 1);
}

/// What is typed in a remote window is sent as it closes, and nothing waits for more than that: a
/// value its host refuses, or this app does, holds back no Close and no Quit.
#[test]
fn a_value_refused_in_a_remote_window_holds_back_no_close_and_no_quit() {
    let long = "n".repeat(openlab_core::MAX_CUE_NAME_BYTES + 1);
    for (field, text, quit) in [
        (strings::NAME, long.as_str(), false),
        (strings::NAME, long.as_str(), true),
        (strings::PRE_WAIT, "soon", false),
    ] {
        let mut pair = Pair::joined(true, false);
        let row = pair.laptop.row(ONE).center();
        pair.laptop.click_at(row, NONE);
        pair.laptop.type_in(field, text);
        let key = if quit { Key::Q } else { Key::W };
        pair.laptop.key_unanswered(CTRL, key);
        pair.until("it closes at the first press", |_, l| {
            l.h.state().windows().is_empty() || l.h.state().has_ended()
        });
        assert_eq!(pair.booth.name_of(1), "cue 1");
    }
}

/// A host that says nothing is given three seconds in all, not three for the typing and three more
/// for the window: counted in the harness's waits of 20 ms each in which nothing came, of which
/// three seconds hold 150 at the most.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn a_silent_host_holds_a_close_and_a_quit_up_for_three_seconds_at_most() {
    for key in [Key::W, Key::Q] {
        let mut pair = Pair::joined(true, false);
        let row = pair.laptop.row(ONE).center();
        pair.laptop.click_at(row, NONE);
        let paused = pair.booth.pause_engine();
        pair.laptop.type_in(strings::NAME, "Overture");
        let mut quiet = 0;
        pair.laptop.key_unanswered(CTRL, key);
        while !pair.laptop.h.state().windows().is_empty() && !pair.laptop.h.state().has_ended() {
            pair.laptop.frame();
            quiet += u32::from(!pair.laptop.wait());
            assert!(quiet <= 160, "{key:?} still waits");
        }
        drop(paused);
    }
}

#[test]
fn an_engine_that_crashes_here_joins_the_other_computers_show_again() {
    let mut pair = Pair::joined(true, false);
    let key = pair.laptop.window().key;
    let old = pair.laptop.engine_pid();
    kill(&pair.laptop);
    pair.until("the alarm", |_, l| l.shows("The engine crashed"));
    pair.until("it is joined again", |_, l| {
        l.has_engine_after(old) && !l.doc().link_down() && l.h.state().client.is_bound(key)
    });
    assert_eq!(pair.laptop.h.state().windows().len(), 1);
    assert_eq!(pair.laptop.window().key, key, "the same window");
    pair.laptop.rename(ONE, "Overture");
    pair.until("an edit gets there", |b, _| b.name_of(1) == "Overture");
}

#[test]
#[cfg_attr(not(unix), ignore = "needs Unix signals")]
fn a_remote_window_closed_while_it_is_joined_again_stays_closed() {
    let mut pair = Pair::joined(true, false);
    let old = pair.laptop.engine_pid();
    // Booth answers nothing, so the joining goes on until it does.
    let paused = pair.booth.pause_engine();
    kill(&pair.laptop);
    pair.laptop
        .until("a new engine", |l| l.has_engine_after(old));
    assert_eq!(pair.laptop.h.state().windows().len(), 1);
    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.laptop
        .until("it is closed", |l| l.h.state().windows().is_empty());
    let waiting = pair.laptop.h.state().client.waiting();
    assert!(waiting > 0, "the joining is not answered yet");
    drop(paused);
    pair.until("the joining is over", |_, l| {
        assert!(l.h.state().windows().is_empty(), "it came back");
        l.h.state().client.waiting() == 0
    });
    pair.booth.settle();
    pair.laptop.settle();
    assert!(pair.laptop.h.state().windows().is_empty());
}

#[test]
fn a_list_window_of_a_remote_show_says_why_space_did_nothing_in_its_own_foot() {
    let mut pair = Pair::joined(false, false);
    pair.laptop.key(CTRL, Key::L);
    pair.laptop.click(strings::OPEN_IN_WINDOW);
    pair.laptop.settle();
    assert_eq!(pair.laptop.window().list_windows.len(), 1);
    let picker = pair.laptop.h.query_all_by_label_contains("Demo (on Booth)");
    assert!(picker.count() > 0, "its title names the computer");
    let reason = refused(ErrorCode::NeedsControl);
    assert!(!pair.laptop.shows(&reason));
    pair.laptop.key(NONE, Key::Space);
    let said = pair.laptop.h.query_all_by_label(&reason).count();
    assert_eq!(said, 2, "on the strip and in the list window");
}

// Files

#[test]
fn a_video_cue_of_a_remote_show_previews_its_named_outline() {
    let mut pair = Pair::joined(true, false);
    pair.booth.click_button("Video");
    pair.booth.settle();
    let selected = pair.booth.window().selection.one().unwrap();
    pair.booth.edit(Command::SetCueProperty {
        id: selected,
        property: CueProperty::Media {
            value: Some(MediaRef::new("media/clip.mov")),
        },
    });
    pair.until("the video cue", |_, l| {
        let cue = l.store().cue(selected);
        cue.is_some_and(|c| c.kind.media().is_some())
    });
    let key = pair.laptop.window().key;
    let app = pair.laptop.h.state_mut();
    app.window_mut(key).unwrap().selection.set(selected);
    pair.laptop.settle();
    pair.laptop.click(strings::GEOMETRY);
    pair.laptop.settle();
    let words = pair.laptop.drawn_words();
    assert!(words.iter().any(|(w, ..)| w == "clip.mov"), "{words:?}");
}

#[test]
fn the_video_effects_of_a_remote_show_are_read_with_view_only_and_edited_once_edit_is_given() {
    let mut pair = Pair::joined(false, false);
    pair.booth.click_button("Text");
    pair.booth.settle();
    let cue = pair.booth.window().selection.one().unwrap();
    let effect = |n: u128, kind: &str, params| serde_json::json!({"id": uuid::Uuid::from_u128(n), "on": true, "kind": kind, "params": params});
    let colour =
        serde_json::json!({"brightness": 0.0, "contrast": 1.0, "hue": 0.0, "saturation": 1.0});
    let list = [
        effect(1, "colour", colour),
        effect(2, "gamma", serde_json::json!({"power": 2.0})),
    ];
    let property = serde_json::json!({"type": "effects", "list": "picture", "value": list});
    pair.booth.edit(Command::SetCueProperty {
        id: cue,
        property: serde_json::from_value(property).unwrap(),
    });
    let held = |s: &Screen| {
        s.store()
            .cue(cue)
            .map(|c| c.kind.picture_effects().cloned())
    };
    pair.until("the effects", |b, l| {
        held(l).is_some() && held(l) == held(b)
    });
    let key = pair.laptop.window().key;
    let app = pair.laptop.h.state_mut();
    app.window_mut(key).unwrap().selection.set(cue);
    pair.laptop.settle();
    pair.laptop.click("Video FX");
    pair.laptop.settle();

    // View only: another effect can be chosen and read, nothing is changed.
    let controls = [
        (Role::TextInput, "Saturation"),
        (Role::ComboBox, "Blend:"),
        (Role::CheckBox, "Colour on"),
        (Role::Button, "Reset Colour"),
        (Role::Button, "Take Colour off"),
    ];
    let open = |s: &Screen| controls.map(|(role, name)| s.enabled(role, name));
    assert_eq!(open(&pair.laptop), [false; 5]);
    let was = held(&pair.booth);
    let gamma = pair.laptop.by_role(Role::ListItem, "Gamma").unwrap();
    pair.laptop.click_at(gamma, NONE);
    pair.laptop.settle();
    assert!(pair.laptop.shows("Reset Gamma"), "read");
    let colour = pair.laptop.by_role(Role::ListItem, "Colour").unwrap();
    pair.laptop.click_at(colour, NONE);
    pair.laptop.settle();

    pair.booth.key(CTRL, Key::Comma);
    pair.booth.settle();
    let tick = |pair: &mut Pair| {
        let name = words::of_computer(words::EDIT, "Laptop");
        let at = pair.booth.by_role(Role::CheckBox, &name).unwrap();
        pair.booth.click_at(at, NONE);
    };
    tick(&mut pair);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    assert_eq!(held(&pair.booth), was);
    assert_eq!(open(&pair.laptop), [true; 5]);
    pair.laptop.type_in("Saturation", "0.5");
    pair.laptop.key_unanswered(NONE, Key::Enter);
    pair.until("the number in both", |b, l| {
        held(b) != was && held(l) == held(b)
    });
    tick(&mut pair);
    pair.until("Edit is gone", |_, l| l.doc().edit_refusal().is_some());
    assert_eq!(open(&pair.laptop), [false; 5]);
}

/// The file of the cue [`bare_cue`] made.
fn its_file(s: &Screen) -> Option<String> {
    let cue = s.store().cue(cue_id(77))?;
    cue.kind.media().map(|m| m.as_str().to_owned())
}

/// A new cue of `kind`, as the app makes one, at the end of the list, chosen in Laptop's window.
fn bare_cue(pair: &mut Pair, kind: &str) {
    let ws = pair.booth.store().workspace();
    let list = ws.cue_lists[0].id;
    let mut cue = openlab_app::cues::new_cue(kind, ws, None).unwrap();
    (cue.id, cue.name) = (cue_id(77), "Bare".into());
    pair.booth.edit(Command::AddCue {
        at: Position {
            list,
            parent: None,
            index: ws.cue_lists[0].cues.len(),
        },
        cue,
        auto_number: false,
    });
    pair.until("the cue", |_, l| l.store().cue(cue_id(77)).is_some());
    select(&mut pair.laptop, cue_id(77));
}

fn select(s: &mut Screen, cue: CueId) {
    let key = s.window().key;
    let app = s.h.state_mut();
    app.window_mut(key).unwrap().selection.set(cue);
    s.settle();
}

/// Files in the show's folder on Booth, under Sound.
fn in_folder(pair: &Pair, names: &[&str]) {
    let folder = pair.booth.dir.path().join("Sound");
    std::fs::create_dir_all(&folder).unwrap();
    for name in names {
        wav(&folder.join(name), 1.0);
    }
}

/// The waveform of the cue shown has its waves.
fn waves(s: &Screen) -> bool {
    let wave = s.h.query_by_role_and_label(Role::Image, "Waveform");
    wave.is_some_and(|w| wave_columns(s, w.rect()) > 100)
}

/// Rests the pointer on the inspector's Choose, for the words that come up.
fn rest_on_choose(s: &mut Screen, words: &str) {
    let at = s.by_role(Role::Button, strings::CHOOSE).unwrap();
    s.h.hover_at(at);
    s.until("the tooltip", |s| s.shows(words));
}

fn choosing(s: &Screen) -> bool {
    s.by_role(Role::Button, words::FILES_CHOOSE).is_some()
}

/// Opens the list with the inspector's button, and waits for it.
fn open_list(pair: &mut Pair) {
    pair.laptop.click_button(strings::CHOOSE);
    pair.until("the list", |_, l| {
        choosing(l) && !l.shows(words::FILES_READING)
    });
}

/// Flow A: the button of the Target row lists the sound files of the show computer's folder; one
/// searched for and chosen is the cue's in both windows, and Undo takes it back.
#[test]
fn flow_a_a_file_of_the_shows_folder_is_searched_for_and_chosen_from_the_other_computer() {
    let mut pair = Pair::joined(true, false);
    in_folder(&pair, &["Rain.wav", "Thunder.wav"]);
    std::fs::write(pair.booth.dir.path().join("Sound/clip.mov"), b"x").unwrap();
    // One a cue plays already: the show computer knows how long it is.
    let ws = pair.laptop.store().workspace();
    let mut plays = openlab_app::cues::new_cue("audio", ws, None).unwrap();
    if let CueKind::Audio { media, .. } = &mut plays.kind {
        *media = Some(MediaRef::new("Sound/Rain.wav"));
    }
    let at = Position {
        list: ws.cue_lists[0].id,
        parent: None,
        index: 0,
    };
    let add = Command::AddCue {
        at,
        cue: plays,
        auto_number: false,
    };
    let key = pair.laptop.window().key;
    pair.laptop.h.state_mut().client.edit(key, add, None);
    pair.until("its length", |_, l| {
        l.store().durations.values().any(|d| d.file.is_some())
    });
    bare_cue(&mut pair, "audio");
    assert!(pair.laptop.enabled(Role::Button, strings::CHOOSE));
    open_list(&mut pair);
    assert!(pair.laptop.picks.borrow().is_empty(), "no system dialog");
    let row = |s: &Screen, name: &str| s.by_role(Role::Row, &format!("Sound/{name}"));
    assert!(row(&pair.laptop, "Rain.wav").is_some());
    assert!(row(&pair.laptop, "Thunder.wav").is_some());
    assert!(row(&pair.laptop, "clip.mov").is_none());
    assert!(pair.laptop.shows("Sound") && pair.laptop.shows("Rain.wav"));
    let known = row(&pair.laptop, "Rain.wav").unwrap();
    let length = |(w, at, _): &(String, Pos2, f32)| w == "00:01.00" && (at.y - known.y).abs() < 8.0;
    assert!(
        pair.laptop.drawn_words().iter().any(length),
        "a length known"
    );

    pair.laptop.type_text("thun");
    pair.laptop.frame();
    // The file the cue has is not among those found.
    assert!(!pair.laptop.enabled(Role::Button, words::FILES_CHOOSE));
    assert!(row(&pair.laptop, "Rain.wav").is_none());
    let thunder = row(&pair.laptop, "Thunder.wav").unwrap();
    pair.laptop.click_at(thunder, NONE);
    pair.laptop.click_button(words::FILES_CHOOSE);
    let file = Some("Sound/Thunder.wav".to_owned());
    pair.until("the file in both", |b, l| {
        its_file(b) == file && its_file(l) == file && !choosing(l)
    });
    for s in [&mut pair.booth, &mut pair.laptop] {
        select(s, cue_id(77));
        s.click("Timing & Loops");
    }
    pair.until("its waves in both", |b, l| waves(b) && waves(l));
    pair.laptop.key_unanswered(CTRL, Key::Z);
    pair.until("taken back", |b, l| {
        its_file(b).is_none() && its_file(l).is_none()
    });
}

/// The list is scrolled by part of a row: each row keeps its band, which goes with it.
#[test]
fn the_bands_of_the_file_list_scroll_with_its_rows() {
    let mut pair = Pair::joined(true, false);
    let names: Vec<String> = (10..50).map(|n| format!("Take {n}.wav")).collect();
    in_folder(&pair, &names.iter().map(String::as_str).collect::<Vec<_>>());
    bare_cue(&mut pair, "audio");
    open_list(&mut pair);
    let s = &mut pair.laptop;
    let (one, two) = ("Take 13.wav", "Take 14.wav");
    let before = [s.band_behind(one), s.band_behind(two)];
    assert_ne!(before[0].1, before[1].1, "every other row");
    let at = s.by_role(Role::Row, "Sound/Take 14.wav").unwrap();
    wheel(s, at, -31.0);
    let moved = s.by_role(Role::Row, "Sound/Take 14.wav").unwrap();
    let by = at.y - moved.y;
    assert!(by > 4.0 && by % (2.0 * 24.0) > 4.0, "part of a row: {by}");
    let after = [s.band_behind(one), s.band_behind(two)];
    for (b, a) in before.iter().zip(after) {
        assert!((b.0 - a.0).abs() < 0.6 && b.1 == a.1, "{b:?} then {a:?}");
    }
}

/// Flow B: a Video cue is offered movies and stills alone, from the Target cell of the list too,
/// by a double click.
#[test]
fn flow_b_a_video_cue_is_offered_movies_and_stills_only() {
    let mut pair = Pair::joined(true, false);
    in_folder(&pair, &["Rain.wav"]);
    for name in ["storm.mov", "poster.png"] {
        std::fs::write(pair.booth.dir.path().join("Sound").join(name), b"x").unwrap();
    }
    bare_cue(&mut pair, "video");
    let cell = pair.laptop.cell("Bare", Field::Target);
    pair.laptop.click_at(cell, NONE);
    pair.until("the list", |_, l| l.shows("storm.mov"));
    assert!(pair.laptop.shows("poster.png"));
    assert!(!pair.laptop.shows("Rain.wav"));
    let row = pair.laptop.by_role(Role::Row, "Sound/poster.png").unwrap();
    pair.laptop.double(row);
    let file = Some("Sound/poster.png".to_owned());
    pair.until("the picture in both", |b, l| {
        its_file(b) == file && its_file(l) == file && !choosing(l)
    });
}

/// Flow C: a show with no file has no folder: the button is off and says why. A folder with
/// nothing for the cue says so in a line.
#[test]
fn flow_c_with_no_folder_the_button_is_off_and_with_nothing_in_it_the_list_says_so() {
    let mut pair = Pair::joined(true, false);
    bare_cue(&mut pair, "audio");
    open_list(&mut pair);
    assert!(pair.laptop.shows(words::FILES_NONE_AUDIO));
    assert!(!pair.laptop.enabled(Role::Button, words::FILES_CHOOSE));
    pair.laptop.click_button(strings::CANCEL);
    pair.laptop.settle();
    assert!(!choosing(&pair.laptop));

    let key = pair.laptop.window().key;
    let doc = pair.laptop.h.state_mut().client.doc_mut(key).unwrap();
    let mut document = doc.store.document.clone();
    document.path = None;
    doc.receive(ServerMessage::Document { document });
    pair.laptop.frame();
    pair.laptop.frame();
    assert!(!pair.laptop.enabled(Role::Button, strings::CHOOSE));
    rest_on_choose(&mut pair.laptop, words::FILES_NO_FOLDER);
}

/// Flow D: the list greys with the reason while the host is in Show Mode or the link is down,
/// comes back read anew, and goes with the show. Nothing is changed.
#[test]
fn flow_d_the_open_list_greys_with_the_reason_and_goes_with_the_show() {
    let mut pair = Pair::joined(true, false);
    in_folder(&pair, &["Rain.wav"]);
    bare_cue(&mut pair, "audio");
    open_list(&mut pair);
    let row = pair.laptop.by_role(Role::Row, "Sound/Rain.wav").unwrap();
    pair.laptop.click_at(row, NONE);
    assert!(pair.laptop.enabled(Role::Button, words::FILES_CHOOSE));
    let greyed = |s: &Screen, code| {
        s.shows(&refused(code))
            && !s.enabled(Role::Button, words::FILES_CHOOSE)
            && !s.enabled(Role::Row, "Sound/Rain.wav")
    };

    let booth = pair.booth.window().key;
    let show_mode = |pair: &mut Pair, on| {
        let client = &mut pair.booth.h.state_mut().client;
        client.tell(booth, Request::SetShowMode { on });
    };
    show_mode(&mut pair, true);
    pair.until("greyed by Show Mode", |_, l| {
        greyed(l, ErrorCode::ShowModeViewOnly)
    });
    pair.laptop.key_unanswered(NONE, Key::Enter);
    // Another file meanwhile: the list is read again once it can be chosen from.
    in_folder(&pair, &["Wind.wav"]);
    show_mode(&mut pair, false);
    pair.until("read again", |_, l| {
        l.by_role(Role::Row, "Sound/Wind.wav").is_some()
            && l.enabled(Role::Button, words::FILES_CHOOSE)
    });

    give(
        &mut pair,
        CollabRights {
            view: true,
            edit: false,
            control: false,
        },
    );
    pair.until("greyed without Edit", |_, l| {
        greyed(l, ErrorCode::NeedsEdit)
    });
    give(
        &mut pair,
        CollabRights {
            view: true,
            edit: true,
            control: false,
        },
    );
    pair.until("Edit is back", |_, l| {
        l.enabled(Role::Button, words::FILES_CHOOSE)
    });

    link(&mut pair.laptop, RemoteLink::Retrying);
    assert!(greyed(&pair.laptop, ErrorCode::HostUnreachable));
    link(&mut pair.laptop, RemoteLink::Connected);
    pair.until("the link is back", |_, l| {
        l.enabled(Role::Button, words::FILES_CHOOSE)
    });
    assert_eq!(its_file(&pair.booth), None);

    pair.booth.key_unanswered(CTRL, Key::S);
    pair.until("saved", |b, _| !b.store().document.dirty);
    pair.booth.key_unanswered(CTRL, Key::W);
    pair.until("the show has gone here", |_, l| {
        l.h.state().windows().is_empty()
    });
}

/// Flow E: a file taken out of the folder while it stands in the list is refused with the reason
/// in the window, which reads the folder again, and the cue keeps the file it had.
#[test]
fn flow_e_a_file_gone_since_it_was_listed_is_refused_and_the_cue_keeps_its_own() {
    let mut pair = Pair::joined(true, false);
    in_folder(&pair, &["Rain.wav", "Gone.wav"]);
    bare_cue(&mut pair, "audio");
    let kept = "Sound/Rain.wav";
    let key = pair.laptop.window().key;
    let command = Command::SetCueProperty {
        id: cue_id(77),
        property: CueProperty::Media {
            value: Some(MediaRef::new(kept)),
        },
    };
    pair.laptop.h.state_mut().client.edit(key, command, None);
    pair.until("its file", |_, l| its_file(l).is_some());
    open_list(&mut pair);
    assert!(pair.laptop.enabled(Role::Button, words::FILES_CHOOSE));
    let gone = pair.laptop.by_role(Role::Row, "Sound/Gone.wav").unwrap();
    pair.laptop.click_at(gone, NONE);
    std::fs::remove_file(pair.booth.dir.path().join("Sound/Gone.wav")).unwrap();
    pair.laptop.click_button(words::FILES_CHOOSE);
    let why = words::file_not_chosen(&Failure::Engine(ErrorBody::new(
        ErrorCode::FileOutsideShow,
        String::new(),
    )));
    pair.until("the reason, and the list without it", |_, l| {
        l.shows(&why) && l.by_role(Role::Row, "Sound/Gone.wav").is_none()
    });
    assert!(choosing(&pair.laptop));
    for s in [&pair.booth, &pair.laptop] {
        assert_eq!(its_file(s).as_deref(), Some(kept));
    }
}

/// Flow F: without Edit the button is off and says why, and the Target cell opens nothing. A file
/// dropped from the other computer is refused with every right; one from outside the show's
/// folder is named and cannot be cleared.
#[test]
fn flow_f_without_edit_no_file_is_chosen_and_a_dropped_one_never_is() {
    let mut pair = Pair::joined(false, true);
    in_folder(&pair, &["Rain.wav"]);
    bare_cue(&mut pair, "audio");
    assert!(!pair.laptop.enabled(Role::Button, strings::CHOOSE));
    rest_on_choose(&mut pair.laptop, &refused(ErrorCode::NeedsEdit));
    let cell = pair.laptop.cell("Bare", Field::Target);
    pair.laptop.click_at(cell, NONE);
    assert!(!choosing(&pair.laptop));

    give(&mut pair, CollabRights::ALL);
    pair.until("Edit", |_, l| l.doc().edit_refusal().is_none());
    let mine = pair.laptop.dir.path().join("mine.wav");
    wav(&mine, 1.0);
    pair.laptop.drop_files(&[mine]);
    assert_eq!(pair.laptop.strip(), words::DROPPED);
    assert_eq!(pair.laptop.store().index().len(), 3);

    let setting = WorkspaceSetting::CopyMediaOnAdd { value: false };
    pair.booth.edit(Command::SetWorkspaceSetting { setting });
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("Far.wav");
    wav(&outside, 1.0);
    pair.booth.edit(Command::SetCueProperty {
        id: cue_id(77),
        property: CueProperty::Media {
            value: Some(MediaRef::new(outside.to_str().unwrap())),
        },
    });
    pair.until("its name alone", |_, l| {
        its_file(l).as_deref() == Some(":/Far.wav")
    });
    assert!(!pair.laptop.enabled(Role::Button, strings::CLEAR_TARGET));
    assert!(!pair.laptop.enabled(Role::Button, strings::REVEAL_FILE));
    assert!(pair.laptop.enabled(Role::Button, strings::CHOOSE));
    // What only the show computer can judge is refused there, and said the same.
    let key = pair.laptop.window().key;
    let command = Command::SetCueProperty {
        id: cue_id(77),
        property: CueProperty::Media {
            value: Some(MediaRef::new("/elsewhere/other.wav")),
        },
    };
    pair.laptop.h.state_mut().client.edit(key, command, None);
    pair.until("the show computer's answer", |_, l| {
        l.strip() == refused(ErrorCode::FileOutsideShow)
    });
}

/// Gives Laptop these rights, as the ticks of Booth's page do.
fn give(pair: &mut Pair, rights: CollabRights) {
    let state = pair.booth.store().collaboration.as_ref().unwrap();
    let key = state.guests[0].key.clone();
    let window = pair.booth.window().key;
    let request = Request::SetGuestRights {
        key,
        rights: rights.into(),
    };
    pair.booth.h.state_mut().client.tell(window, request);
}

#[test]
fn a_file_missing_on_the_host_is_named_so_and_another_can_be_chosen_here() {
    let mut pair = Pair::joined(true, false);
    bare_cue(&mut pair, "audio");
    pair.booth.edit(Command::SetCueProperty {
        id: cue_id(77),
        property: CueProperty::Media {
            value: Some(MediaRef::new("gone.wav")),
        },
    });
    // The cue had a problem before, having no file: the words say that this one is missing.
    pair.until("it is missing", |_, l| {
        let drawn = l.drawn_words();
        drawn.iter().any(|(w, ..)| w == words::FILE_MISSING) && its_file(l).is_some()
    });
    let laptop = &pair.laptop;
    assert!(laptop.enabled(Role::Button, strings::CHOOSE));
    assert!(laptop.enabled(Role::Button, strings::CLEAR_TARGET));
}

#[test]
fn cues_with_files_copied_from_a_remote_show_are_not_pasted_into_one_of_ours() {
    let mut pair = Pair::joined(true, false);
    let file = pair.booth.dir.path().join("Rain.wav");
    wav(&file, 1.0);
    pair.booth.drop_files(&[file]);
    pair.until("the sound", |_, l| l.store().index().len() == 3);
    let row = pair.laptop.row("1.5 \u{b7} Rain.wav").center();
    pair.laptop.click_at(row, NONE);
    pair.laptop.copy();
    let copied = pair.laptop.clipboard.clone();
    assert!(!copied.is_empty());
    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.until("it is left", |_, l| l.h.state().windows().is_empty());
    open_show(&mut pair.laptop, "Second");
    pair.laptop.paste();
    assert!(pair.laptop.shows(words::PASTE_FILES));
    assert_eq!(pair.laptop.store().index().len(), 2);
}

#[test]
fn saving_in_the_remote_window_writes_the_hosts_file_and_clears_both_marks() {
    let mut pair = Pair::joined(true, false);
    pair.laptop.rename(ONE, "Overture");
    pair.until("both are unsaved", |b, l| {
        [b, l].iter().all(|s| s.store().document.dirty)
    });
    pair.laptop.key_unanswered(CTRL, Key::S);
    pair.until("both are saved", |b, l| {
        [b, l].iter().all(|s| !s.store().document.dirty)
    });
    let path = pair.booth.store().document.path.clone().unwrap();
    assert!(std::fs::read_to_string(path).unwrap().contains("Overture"));
    // Where to save another copy is chosen on the show computer.
    let shift = Modifiers {
        shift: true,
        ..CTRL
    };
    pair.laptop.key(shift, Key::S);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::HostOnly));
}

// Asking before a new computer joins (QLab 5 manual, "Collaboration" and "Workspace Settings").

/// A computer's button in the question about it.
fn about(title: &str) -> String {
    words::of_computer(title, "Laptop")
}

impl Pair {
    /// Booth shares and asks first, as from the start; its settings window is closed. Laptop has
    /// typed the right code and waits.
    fn asking() -> Self {
        let mut pair = Self::new();
        let (address, code) = pair.share();
        pair.booth.click(words::ASK_FIRST);
        pair.booth.until("asked first", |s| {
            s.store().collaboration.as_ref().unwrap().ask_first
        });
        pair.booth.click(strings::settings::DONE);
        pair.ask(&address, &code);
        pair
    }

    fn ask(&mut self, address: &str, code: &str) {
        if !self.laptop.h.state().connect.open {
            self.laptop.click_button(words::CONNECT_TITLE);
        }
        self.laptop.type_in(words::ADDRESS, address);
        self.laptop.type_in(words::CODE, code);
        self.laptop.click_button(words::CONNECT);
        self.until("the question, and that it waits", |b, l| {
            b.shows(&about(words::TURN_AWAY)) && l.shows(&words::waiting("Booth"))
        });
        self.until("its buttons work", |b, _| {
            b.enabled(Role::Button, &about(words::TURN_AWAY))
        });
    }
}

fn guests(s: &Screen) -> Vec<(String, CollabRights)> {
    let state = s.store().collaboration.as_ref().unwrap();
    let guests = state.guests.iter();
    guests.map(|g| (g.name.clone(), g.rights)).collect()
}

/// A new computer with the right code → the show computer's window says who asks, over its
/// footer → a button lets it in with the rights it names. The next time nobody is asked.
#[test]
fn ask_1_a_new_computer_is_let_in_with_the_rights_the_operator_chose() {
    let mut pair = Pair::asking();
    assert!(guests(&pair.booth).is_empty() && pair.laptop.h.state().windows().is_empty());
    assert!(pair.booth.h.state().question().is_none(), "no dialog");
    let asks = pair.booth.at(&words::asks("Laptop", "127.0.0.1", 0));
    assert!(asks.bottom() <= 800.0 - 36.0, "over the footer: {asks}");
    pair.booth.click_button(&about(words::LET_EDIT));
    pair.until("the show", |b, l| {
        !b.shows(&about(words::TURN_AWAY))
            && !l.h.state().windows().is_empty()
            && l.doc().store.remote.is_some()
            && l.doc().edit_refusal().is_none()
    });
    let edit = CollabRights {
        view: true,
        edit: true,
        control: false,
    };
    assert_eq!(guests(&pair.booth), [("Laptop".to_owned(), edit)]);
    assert_eq!(
        pair.laptop.doc().control_refusal(),
        Some(ErrorCode::NeedsControl)
    );
    // Back later, from the computers joined before.
    pair.laptop.key(CTRL, Key::W);
    pair.until("it left", |_, l| l.h.state().windows().is_empty());
    if !pair.laptop.h.state().connect.open {
        pair.laptop.click_button(words::CONNECT_TITLE);
    }
    let port = port(pair.booth.store()).unwrap();
    pair.laptop
        .type_in(words::ADDRESS, &format!("127.0.0.1:{port}"));
    pair.laptop.click_button(words::CONNECT);
    pair.until("the show again", |b, l| {
        assert!(!b.shows(&about(words::TURN_AWAY)));
        !l.h.state().windows().is_empty()
    });
}

/// A question stands, in Show Mode too → GO, Return, a hotkey and Esc do what they always do and
/// answer nothing.
#[test]
fn ask_2_the_show_runs_on_whatever_is_asked() {
    let mut pair = Pair::asking();
    let key = pair.booth.window().key;
    let mut value = pair.booth.store().cue(cue_id(2)).unwrap().triggers.clone();
    value.hotkey = Some(openlab_core::Hotkey {
        key: "f5".into(),
        modifiers: openlab_core::Modifiers::default(),
    });
    value.hotkey_enabled = true;
    pair.booth.edit(Command::SetCueProperty {
        id: cue_id(2),
        property: CueProperty::Triggers { value },
    });
    let on = Request::SetShowMode { on: true };
    pair.booth.h.state_mut().client.tell(key, on);
    pair.until("Show Mode", |b, _| b.store().document.show_mode);
    let stands = |s: &Screen| s.shows(&about(words::TURN_AWAY));
    assert!(stands(&pair.booth));
    pair.booth.key(NONE, Key::Enter);
    pair.booth.key(NONE, Key::Space);
    pair.until("GO", |b, _| b.state_of(1) == WireCueState::Running);
    pair.booth.key(NONE, Key::F5);
    pair.until("the hotkey", |b, _| b.state_of(2) == WireCueState::Running);
    pair.booth.key(NONE, Key::Escape);
    pair.booth.advance(5.0);
    pair.until("Esc", |b, _| {
        b.state_of(1) == WireCueState::Idle && b.state_of(2) == WireCueState::Idle
    });
    assert!(stands(&pair.booth) && guests(&pair.booth).is_empty());
    assert!(pair.laptop.h.state().connect.busy);
    // Answered in Show Mode it is let in, to watch only until Show Mode ends.
    pair.booth.click_button(&about(words::LET_CONTROL));
    pair.until("the show", |_, l| {
        !l.h.state().windows().is_empty() && l.doc().store.remote.is_some() && l.doc().show_mode()
    });
    assert_eq!(
        pair.laptop.doc().control_refusal(),
        Some(ErrorCode::ShowModeViewOnly)
    );
}

/// Turned away, given up on the other computer, or its network gone → the question goes, nothing
/// of the computer is kept, and it needs a new code to ask again.
#[test]
fn ask_3_whoever_is_not_let_in_leaves_nothing_behind() {
    let mut pair = Pair::asking();
    let port = port(pair.booth.store()).unwrap();
    let address = format!("127.0.0.1:{port}");
    pair.booth.click_button(&about(words::TURN_AWAY));
    pair.until("told", |b, l| {
        !b.shows(&about(words::TURN_AWAY)) && l.shows(&refused(ErrorCode::NotLetIn))
    });
    let asks_again = |pair: &mut Pair| {
        assert!(guests(&pair.booth).is_empty());
        pair.booth
            .until("the next code", |s| code(s.store()).is_some());
        let code = code(pair.booth.store()).unwrap();
        pair.ask(&address, &code);
    };
    asks_again(&mut pair);
    pair.laptop.click_button(words::GIVE_UP);
    pair.until("given up", |b, l| {
        !b.shows(&about(words::TURN_AWAY)) && !l.h.state().connect.busy
    });
    assert_eq!(pair.laptop.h.state().connect.message, None);
    assert!(pair.laptop.h.state().connect.hosts.is_empty());
    asks_again(&mut pair);
    kill(&pair.laptop);
    pair.booth
        .until("nobody asks", |s| !s.shows(&about(words::TURN_AWAY)));
    assert!(guests(&pair.booth).is_empty());
}

/// Several computers wait, one with a very long name, in the narrowest window → one question at a
/// time with how many more wait, its buttons whole; an answer to one is never one to the next.
#[test]
fn ask_4_many_ask_in_a_narrow_window_and_each_is_answered_for_itself() {
    let mut booth = computer("Booth");
    open_show(&mut booth, "Demo");
    booth.h.set_size(egui::vec2(800.0, 560.0));
    let key = booth.window().key;
    let asking = |names: &[&str]| -> Vec<AskingGuest> {
        let guest = |(i, name): (usize, &&str)| AskingGuest {
            key: openlab_core::CollabKey::from_hash([u8::try_from(i).unwrap() + 1; 32]),
            name: (*name).to_owned(),
            address: "192.0.2.20".into(),
        };
        names.iter().enumerate().map(guest).collect()
    };
    let long = format!("The rehearsal room's computer {}old", "very ".repeat(20));
    let mut told = asking(&[&long, "Laptop", "Desk"]);
    let tell = |s: &mut Screen, asking: &[AskingGuest]| {
        let state = openlab_core::protocol::CollaborationState {
            sharing: true,
            ask_first: true,
            asking: asking.to_vec(),
            ..Default::default()
        };
        let doc = s.h.state_mut().client.doc_mut(key).unwrap();
        doc.receive(ServerMessage::Collaboration {
            state: Box::new(state),
        });
        s.frame();
        s.frame();
    };
    booth.frame();
    booth.frame();
    let list = booth.row(ONE);
    let go = booth.window().go_button;
    tell(&mut booth, &told);
    assert_eq!(booth.row(ONE).top(), list.top(), "the list stays");
    assert_eq!(booth.window().go_button, go, "and GO");
    let drawn = booth.drawn();
    let (said, at) = (drawn.iter())
        .find(|(text, _)| text.starts_with("The rehearsal"))
        .expect("who asks");
    assert!(said.ends_with("old asks to join, 2 more waiting"), "{said}");
    let first = booth.at(&words::of_computer(words::TURN_AWAY, &long));
    let last = booth.at(&words::of_computer(words::LET_CONTROL, &long));
    assert!(at.right() < first.left() && last.right() <= 800.0);
    // The first is gone as the second takes its place: a click at once answers nothing.
    let wait = |s: &mut Screen| {
        for _ in 0..60 {
            s.frame();
        }
    };
    wait(&mut booth);
    assert!(booth.enabled(Role::Button, &words::of_computer(words::LET_CONTROL, &long)));
    told.remove(0);
    tell(&mut booth, &told);
    assert!(!booth.enabled(Role::Button, &about(words::LET_CONTROL)));
    wait(&mut booth);
    assert!(booth.enabled(Role::Button, &about(words::LET_CONTROL)));
    // None left: the strip is gone, and the window as it was.
    tell(&mut booth, &[]);
    assert!(!booth.shows(&about(words::LET_CONTROL)));
}

/// The page with the code is in front of the show's window → the question is on it too; with the
/// box unticked the next computer is let in at once, to watch.
#[test]
fn ask_5_the_question_is_on_the_page_with_the_code_too() {
    let mut pair = Pair::new();
    let (address, code) = pair.share();
    pair.booth.click(words::ASK_FIRST);
    pair.booth.settle();
    pair.ask(&address, &code);
    let mut rects: Vec<egui::Rect> = (pair.booth.h)
        .query_all_by_label(&about(words::LET_VIEW))
        .map(|n| n.rect())
        .collect();
    assert_eq!(rects.len(), 2, "on the page and in the window");
    rects.sort_by(|a, b| a.top().total_cmp(&b.top()));
    pair.booth.click_at(rects[0].center(), NONE);
    pair.until("let in", |b, l| {
        b.shows(&words::of_computer(words::FORGET, "Laptop")) && !l.h.state().windows().is_empty()
    });
    assert_eq!(
        guests(&pair.booth),
        [("Laptop".to_owned(), openlab_core::NEW_GUEST_RIGHTS)]
    );
}

// Who has which cue selected, and a playhead that follows another computer's selection (QLab 5
// manual, "Collaboration" and "Workspace Settings").

/// The dots drawn at the right end of a cue's row, by colour and place.
fn dots(s: &Screen, title: &str) -> Vec<(egui::Color32, egui::Rect)> {
    fn find(shape: &egui::Shape, out: &mut Vec<(egui::Color32, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(all) => all.iter().for_each(|s| find(s, out)),
            egui::Shape::Circle(c) if c.radius == 4.0 && c.fill.a() > 0 => {
                out.push((c.fill, c.visual_bounding_rect()));
            }
            _ => {}
        }
    }
    let row = s.row(title);
    let mut out = Vec::new();
    for clipped in &s.h.output().shapes {
        find(&clipped.shape, &mut out);
    }
    out.retain(|(_, at)| at.left() > row.right() - 70.0 && row.contains_rect(*at));
    out.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
    out
}

fn selected_by(s: &Screen, names: &[&str]) -> usize {
    s.h.query_all_by_label(&words::selected_by(names)).count()
}

fn head(s: &Screen) -> Option<CueId> {
    s.store().playhead(s.window().list)
}

fn set_show_mode(pair: &mut Pair, on: bool) {
    let key = pair.booth.window().key;
    let request = Request::SetShowMode { on };
    pair.booth.h.state_mut().client.tell(key, request);
    pair.until("Show Mode", |b, l| {
        b.store().document.show_mode == on && l.doc().show_mode() == on
    });
}

/// Whether the menu's command to have the playhead follow can be chosen.
fn follow_item(s: &mut Screen) -> bool {
    s.click(menu::VIEW);
    s.frame();
    let on = {
        let mut items = s.h.query_all_by_label_contains(words::FOLLOW);
        !items.next().unwrap().accesskit_node().is_disabled()
    };
    s.click(menu::VIEW);
    on
}

/// Two people on a show → a cue chosen by one has a dot in their colour in the other's list,
/// while it plays and in Show Mode too, never in their own. Nobody else there: no column.
#[test]
fn dots_1_each_sees_what_the_other_has_selected() {
    let mut pair = Pair::new();
    // Where the column after the name begins.
    let after_name = |s: &Screen| {
        let row = s.row(TWO);
        let mut times = s.drawn();
        times.retain(|(text, at)| text == "00:00.00" && row.contains(at.center()));
        times[0].1.left()
    };
    let alone = after_name(&pair.booth);
    let (address, code) = pair.share();
    pair.connect(&address, &code);
    pair.until("the remote window", |_, l| {
        !l.h.state().windows().is_empty() && l.doc().store.remote.is_some()
    });
    pair.booth.click(strings::settings::DONE);
    pair.booth.settle();
    assert!(after_name(&pair.booth) < alone, "the column makes room");
    let dirty = pair.booth.store().document.clone();
    let row = pair.booth.row(TWO).center();
    pair.booth.click_at(row, NONE);
    let row = pair.laptop.row(ONE).center();
    pair.laptop.click_at(row, NONE);
    pair.until("each other's dots", |b, l| {
        dots(b, ONE).len() == 1 && dots(l, TWO).len() == 1
    });
    assert_eq!(selected_by(&pair.booth, &["Laptop"]), 1);
    assert_eq!(selected_by(&pair.laptop, &["Booth"]), 1);
    assert!(dots(&pair.booth, TWO).is_empty() && dots(&pair.laptop, ONE).is_empty());
    let (colours, at) = (dots(&pair.booth, ONE), dots(&pair.laptop, TWO));
    assert_ne!(colours[0].0, at[0].0, "a colour for each person");
    // It plays, in Show Mode, and another cue is chosen.
    set_show_mode(&mut pair, true);
    pair.booth.key(NONE, Key::Space);
    let all = CTRL;
    pair.laptop.key(all, Key::A);
    pair.until("both cues have its dot", |b, _| {
        dots(b, ONE).len() == 1 && dots(b, TWO).len() == 1
    });
    set_show_mode(&mut pair, false);
    let now = &pair.booth.store().document;
    assert_eq!((now.dirty, &now.undo_name), (dirty.dirty, &dirty.undo_name));
    pair.laptop.key_unanswered(CTRL, Key::W);
    pair.until("the column goes with it", |b, _| {
        dots(b, ONE).is_empty() && after_name(b) == alone
    });
    assert_eq!(selected_by(&pair.booth, &["Laptop"]), 0);
}

/// The network between them goes → each forgets the other's dots, and has them again after.
#[test]
fn dots_2_a_lost_network_takes_the_dots_and_brings_them_back() {
    let mut pair = Pair::joined(false, false);
    select(&mut pair.laptop, cue_id(1));
    select(&mut pair.booth, cue_id(1));
    pair.until("dots", |b, l| {
        dots(b, ONE).len() == 1 && dots(l, ONE).len() == 1
    });
    kill(&pair.laptop);
    pair.booth
        .until("the dot goes", |b| dots(b, ONE).is_empty());
    pair.until("joined again", |_, l| {
        !l.h.state().windows().is_empty()
            && !l.doc().link_down()
            && l.h.query_all_by_label_contains(ONE).count() > 0
    });
    pair.until("Booth's is back", |_, l| dots(l, ONE).len() == 1);
    pair.until("Laptop's is back", |b, _| dots(b, ONE).len() == 1);
    link(&mut pair.laptop, RemoteLink::Retrying);
    assert!(dots(&pair.laptop, ONE).is_empty(), "nothing old is shown");
}

/// Seven people on one cue, one with a very long name, in the narrowest window and a scrolled
/// list → the dots stay inside their column, how many more there are is said, and all are named.
#[test]
fn dots_3_many_people_in_a_narrow_window_with_the_list_scrolled() {
    use openlab_core::protocol::{CollaborationState, GuestEntry, PersonSelection};
    let mut booth = computer("Booth");
    open_show(&mut booth, "Demo");
    booth.add_waits(&[1.0; 30]);
    booth.h.set_size(egui::vec2(800.0, 560.0));
    let key = booth.window().key;
    let long = format!("The rehearsal room's computer {}old", "very ".repeat(20));
    let names = [&long, "B", "C", "D", "E", "F", "G"];
    let guests = (0u8..).zip(names).map(|(i, name)| GuestEntry {
        key: openlab_core::CollabKey::from_hash([i + 1; 32]),
        name: name.to_owned(),
        rights: CollabRights {
            view: true,
            edit: false,
            control: false,
        },
        address: Some("192.0.2.20".into()),
    });
    let state = CollaborationState {
        sharing: true,
        guests: guests.collect(),
        ..Default::default()
    };
    let tell = |s: &mut Screen, cues: &[CueId], many: usize| {
        let people = (1u8..)
            .zip(names)
            .take(many)
            .map(|(i, name)| PersonSelection {
                person: u64::from(i),
                name: Some(name.to_owned()),
                colour: i,
                cues: cues.to_vec(),
            });
        let people = people.collect();
        let doc = s.h.state_mut().client.doc_mut(key).unwrap();
        doc.receive(ServerMessage::Collaboration {
            state: Box::new(state.clone()),
        });
        doc.receive(ServerMessage::Selections { people });
        s.frame();
        s.frame();
    };
    let last = booth.store().index().len();
    let id = *booth.window().rows.all().last().map(|r| &r.cue).unwrap();
    select(&mut booth, id);
    booth.h.state_mut().window_mut(key).unwrap().scroll_to = Some(id);
    booth.settle();
    let title = booth.selected()[0].clone();
    assert!(last > 30 && booth.row(&title).top() > 0.0);
    tell(&mut booth, &[id], 3);
    assert_eq!(dots(&booth, &title).len(), 3, "three have room");
    tell(&mut booth, &[id], 7);
    let shown = dots(&booth, &title);
    assert_eq!(shown.len(), 2);
    let more = booth.drawn();
    let row = booth.row(&title);
    let (_, more) = (more.iter())
        .find(|(text, at)| text == "+5" && row.contains_rect(*at))
        .expect("how many more");
    assert!(more.left() > shown[1].1.right() && more.right() <= 800.0);
    assert_eq!(selected_by(&booth, &names), 1, "all are named");
    // A cue that is no longer in the show, or not in this list, is nothing to draw.
    tell(&mut booth, &[cue_id(9999)], 7);
    assert!(dots(&booth, &title).is_empty());
}

/// A click on a cue of the list in the remote window does what it does on the show computer: the
/// cue stands by there, a GO there takes the selection along, and with the show's setting off it only
/// selects. The View menu's command goes the other way for this window.
#[test]
fn lock_1_a_click_moves_the_playhead_as_on_the_show_computer() {
    let mut pair = Pair::joined(false, true);
    let click = |s: &mut Screen, row| {
        let row = s.row(row).center();
        s.click_at(row, NONE);
    };
    click(&mut pair.laptop, TWO);
    pair.until("it stands by on both", |b, l| {
        head(b) == Some(cue_id(2)) && head(l) == Some(cue_id(2))
    });
    click(&mut pair.laptop, ONE);
    pair.until("back", |b, _| head(b) == Some(cue_id(1)));
    pair.booth.h.run_steps(30);
    pair.booth.key(NONE, Key::Space);
    pair.until("the selection goes along", |b, l| {
        b.state_of(1) == WireCueState::Running && l.selected() == [TWO]
    });
    // Off in the show, off here.
    let lock = |pair: &mut Pair, value: bool| {
        let setting = openlab_core::WorkspaceSetting::LockPlayhead { value };
        pair.booth.edit(Command::SetWorkspaceSetting { setting });
        pair.until("the setting", |_, l| {
            l.store().workspace().settings.lock_playhead == value
        });
    };
    lock(&mut pair, false);
    for s in [&mut pair.laptop, &mut pair.booth] {
        click(s, ONE);
        s.settle();
    }
    pair.booth.settle();
    assert_eq!(head(&pair.booth), Some(cue_id(2)));
    // Told to follow all the same, and told not to where the show does.
    pair.laptop.menu(menu::VIEW, words::FOLLOW);
    pair.laptop.settle();
    pair.booth.settle();
    assert_eq!(head(&pair.booth), Some(cue_id(2)), "the tick moves nothing");
    click(&mut pair.laptop, TWO);
    click(&mut pair.laptop, ONE);
    pair.until("it follows", |b, _| head(b) == Some(cue_id(1)));
    pair.laptop.menu(menu::VIEW, words::FOLLOW);
    lock(&mut pair, true);
    click(&mut pair.laptop, TWO);
    pair.laptop.settle();
    pair.booth.settle();
    assert_eq!(head(&pair.booth), Some(cue_id(1)));
}

/// Without the right to run cues, in Show Mode and with the link down a click selects and nothing
/// else: the playhead is drawn where it stands. None of them passing moves it, and a window told not
/// to follow stays so.
#[test]
fn lock_2_a_click_without_control_only_selects_and_the_playhead_stays_drawn_where_it_is() {
    let mut pair = Pair::joined(true, false);
    assert!(!follow_item(&mut pair.laptop), "not without Control");
    let rights = |control| CollabRights {
        view: true,
        edit: true,
        control,
    };
    let stays = |pair: &mut Pair, when: &str| {
        let row = pair.laptop.row(TWO).center();
        pair.laptop.click_at(row, NONE);
        pair.laptop.settle();
        pair.booth.settle();
        assert_eq!(pair.laptop.selected(), [TWO], "{when}");
        assert_eq!(head(&pair.laptop), Some(cue_id(1)), "{when}");
        assert_eq!(head(&pair.booth), Some(cue_id(1)), "{when}");
    };
    stays(&mut pair, "View and Edit");
    give(&mut pair, rights(true));
    pair.until("Control", |_, l| l.doc().control_refusal().is_none());
    pair.booth.settle();
    assert_eq!(head(&pair.booth), Some(cue_id(1)), "and nothing jumps");
    set_show_mode(&mut pair, true);
    stays(&mut pair, "Show Mode");
    set_show_mode(&mut pair, false);
    pair.until("it goes on", |_, l| l.doc().locks_playhead());
    pair.booth.settle();
    assert_eq!(head(&pair.booth), Some(cue_id(1)));
    pair.laptop.menu(menu::VIEW, words::FOLLOW);
    link(&mut pair.laptop, RemoteLink::Retrying);
    link(&mut pair.laptop, RemoteLink::Connected);
    stays(&mut pair, "told not to follow");
}

fn drawn_all(s: &Screen, words: &str) -> Vec<egui::Rect> {
    let all = s.drawn().into_iter().filter(|(text, _)| text == words);
    all.map(|(_, at)| at).collect()
}

/// What stands at the right of the strip, and where.
fn rights_at(s: &Screen) -> Option<(String, egui::Rect)> {
    let strip = drawn(s, "This show runs on Booth")?.0;
    s.drawn().into_iter().find(|(text, at)| {
        text.contains("iew")
            && (at.center().y - strip.center().y).abs() < 3.0
            && at.left() > strip.right()
    })
}

/// Chooses `rights` at the right of Laptop's strip.
fn choose_rights(pair: &mut Pair, rights: &str) {
    let (_, at) = rights_at(&pair.laptop).expect("the rights");
    pair.laptop.click_at(at.center(), NONE);
    pair.laptop.frame();
    let mut items = drawn_all(&pair.laptop, rights).into_iter();
    let item = items.find(|r| r.top() > at.bottom()).expect("the choice");
    pair.laptop.click_at(item.center(), NONE);
    let wanted = rights.to_owned();
    pair.until("the strip says so", |_, l| {
        rights_at(l).is_some_and(|(text, _)| text == wanted)
    });
}

/// The joined window says at the right of its strip, and no longer in its footer, what may be done.
/// Fewer rights chosen there hold for keys, menus, buttons and typing, as if no more had been given, and
/// the strip says why; the given ones can be had again. The show computer's page is as it was.
#[test]
fn rights_1_fewer_are_chosen_on_the_strip_and_hold_for_every_way_to_act() {
    let mut pair = Pair::joined(true, true);
    let all = "View, edit and control";
    let (said, at) = rights_at(&pair.laptop).expect("the rights");
    assert_eq!(said, all);
    assert_eq!(drawn_all(&pair.laptop, all).len(), 1, "nowhere else");
    let width = pair.laptop.h.ctx.content_rect().width();
    assert!(at.right() > width - 40.0, "{at:?} of {width}");

    choose_rights(&mut pair, "View and edit");
    let laptop = &mut pair.laptop;
    assert_eq!(
        laptop.doc().control_refusal(),
        Some(ErrorCode::NeedsControl)
    );
    for key in [Key::Space, Key::Escape] {
        laptop.key(NONE, key);
        assert_eq!(laptop.strip(), words::given_up(ErrorCode::NeedsControl));
    }
    let row = laptop.row(TWO).center();
    laptop.click_at(row, NONE);
    laptop.rename(ONE, "Renamed");
    pair.until("the edit is there", |b, _| b.name_of(1) == "Renamed");
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
    assert_eq!(head(&pair.booth), Some(cue_id(1)));
    assert_eq!(told(&pair.booth), [true; 3]);

    choose_rights(&mut pair, "View only");
    let laptop = &mut pair.laptop;
    assert!(laptop.doc().edit_locked());
    laptop.key(NONE, Key::Delete);
    assert_eq!(laptop.strip(), words::given_up(ErrorCode::NeedsEdit));
    laptop.settle();
    assert_eq!(laptop.store().index().len(), 2);

    choose_rights(&mut pair, all);
    assert!(pair.laptop.doc().control_refusal().is_none() && !pair.laptop.doc().edit_locked());
    pair.laptop.key(NONE, Key::Space);
    pair.until("GO", |b, _| b.state_of(1) == WireCueState::Running);
}

/// The show computer takes rights away → the choice goes down with them; it gives them back → the
/// choice stays and the menu offers them. Never more than is given is offered.
#[test]
fn rights_2_the_choice_follows_the_given_rights_down_and_not_up() {
    let mut pair = Pair::joined(true, true);
    choose_rights(&mut pair, "View and edit");
    let view = CollabRights {
        view: true,
        edit: false,
        control: false,
    };
    let says = |l: &Screen, words: &str| rights_at(l).is_some_and(|(text, _)| text == words);
    give(&mut pair, view);
    pair.until("View alone", |_, l| says(l, "View only"));
    let (_, at) = rights_at(&pair.laptop).unwrap();
    pair.laptop.click_at(at.center(), NONE);
    pair.laptop.frame();
    assert!(drawn_all(&pair.laptop, "View and edit").is_empty());
    assert!(drawn_all(&pair.laptop, "View, edit and control").is_empty());
    pair.laptop.click_at(at.center(), NONE);
    give(&mut pair, CollabRights::ALL);
    pair.until("they are given", |_, l| {
        l.doc().rights_given() == Some(CollabRights::ALL)
    });
    assert!(says(&pair.laptop, "View only"));
    choose_rights(&mut pair, "View, edit and control");
}

/// The playhead goes elsewhere under the operator's hand → GO starts the cue they saw standing
/// by; a moment later the new one is seen, and GO starts that.
#[test]
fn lock_3_go_starts_the_cue_the_operator_saw_standing_by() {
    let mut pair = Pair::joined(false, true);
    pair.booth.add_waits(&[30.0]);
    pair.until("three cues", |_, l| l.store().index().len() == 3);
    let first = pair.booth.window().rows.all()[0].cue;
    let go_to = |pair: &mut Pair, cue: CueId| {
        let cue_there = pair.laptop.store().cue(cue).unwrap();
        let (number, name) = (cue_there.number.clone().unwrap(), cue_there.name.clone());
        let row = pair.laptop.row(&format!("{number} \u{b7} {name}")).center();
        pair.laptop.click_at(row, NONE);
        pair.until("the move", |b, _| head(b) == Some(cue));
    };
    let list = pair.booth.window().list;
    go_to(&mut pair, cue_id(2));
    pair.booth.h.run_steps(30);
    go_to(&mut pair, first);
    let state = |b: &Screen, cue| b.store().state(cue).state;
    pair.booth.key(NONE, Key::Space);
    pair.booth.until("the cue it saw", |b| {
        state(b, cue_id(2)) == WireCueState::Running
    });
    assert_eq!(state(&pair.booth, first), WireCueState::Idle);
    // The playhead goes on from the cue that started.
    assert_ne!(pair.booth.store().playhead(list), Some(first));
    // With no device time gone by, as with no output device.
    go_to(&mut pair, first);
    pair.booth.h.run_steps(30);
    pair.booth.key(NONE, Key::Space);
    pair.booth.until("the cue it sees now", |b| {
        state(b, first) == WireCueState::Running
    });
}

impl Pair {
    /// Laptop's selection moves the playhead; both show five cues of 30 seconds.
    fn following() -> Self {
        Self::new().follow()
    }

    fn follow(self) -> Self {
        let mut pair = self.join(false, true);
        pair.booth.add_waits(&[30.0; 3]);
        pair.until("five cues", |_, l| l.store().index().len() == 5);
        pair
    }

    fn head_from_laptop(&mut self, n: u128) {
        let row = self.laptop.row(&format!("{n} \u{b7} cue {n}")).center();
        self.laptop.click_at(row, NONE);
        self.until("the move", |b, _| head(b) == Some(cue_id(n)));
    }

    fn plays(&self) -> Vec<u128> {
        let state = |n: &u128| self.booth.state_of(*n) == WireCueState::Running;
        (1..=5).filter(state).collect()
    }

    fn until_plays(&mut self, cues: &[u128]) {
        // As in `until`: the engine's own news is not what is waited for.
        let (mut waited, mut turns) = (0, 0);
        while self.plays() != cues && waited < 750 && turns < 1_200 {
            waited += u32::from(!self.booth.wait());
            turns += 1;
            self.booth.frame();
        }
        self.booth.settle();
        let there = self.laptop.strip();
        assert_eq!(self.plays(), cues, "the other computer says {there:?}");
    }
}

/// GO twice, fast, as another computer moves the playhead → the cue seen standing by and the one
/// after it, whichever came first, the news of the move or the key; and with nobody else there.
#[test]
fn lock_4_go_twice_starts_two_cues_whatever_moved_the_playhead() {
    let mut pair = Pair::following();
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[1, 2]);
    pair.booth.key(NONE, Key::Escape);
    pair.booth.advance(5.0);
    pair.until_plays(&[]);
    // The playhead goes one down: the second GO is for that cue.
    let row = pair.booth.row(ONE).center();
    pair.booth.click_at(row, NONE);
    pair.until("back at the top", |b, l| {
        head(b) == Some(cue_id(1)) && head(l) == Some(cue_id(1))
    });
    pair.head_from_laptop(2);
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[1, 2]);
}

/// Another computer moves the playhead, and the operator clicks the cue it is on now, or it is
/// long seen → GO starts that cue, in Show Mode too.
#[test]
fn lock_5_go_starts_the_cue_the_operator_clicked_or_has_seen() {
    let mut pair = Pair::following();
    pair.head_from_laptop(5);
    let row = pair.booth.row("5 \u{b7} cue 5").center();
    pair.booth.click_at(row, NONE);
    pair.booth.key(NONE, Key::Space);
    pair.until_plays(&[5]);
    pair.head_from_laptop(3);
    pair.booth.h.run_steps(30);
    set_show_mode(&mut pair, true);
    pair.booth.key(NONE, Key::Space);
    pair.until_plays(&[3, 5]);
}

// Workspace Settings of the show from the other computer (QLab 5 manual, "Collaboration": Edit
// covers the settings, the last edit stays).

/// Opens Workspace Settings by its key and shows `page`.
fn settings(s: &mut Screen, page: Page) {
    if !s.window().settings_open {
        s.key(CTRL, Key::Comma);
    }
    let category = page.category();
    let row = s.by_role(Role::ListItem, category.name()).unwrap();
    s.click_at(row, NONE);
    s.settle();
    if category.pages().len() > 1 {
        let tab = s.by_role(Role::Tab, page.name()).unwrap();
        s.click_at(tab, NONE);
        s.settle();
    }
    assert_eq!(s.window().settings_page, page);
}

fn panic_time(s: &Screen) -> f64 {
    s.store().workspace().settings.panic_duration
}

/// What a field shows.
fn field_text(s: &Screen, name: &str) -> String {
    let mut all = s.h.query_all_by_label(name);
    let field = all.find(|n| n.accesskit_node().role() == Role::TextInput);
    field.unwrap().accesskit_node().value().unwrap_or_default()
}

/// The device pop-up of a page's first row: what it says, and whether it can be opened.
fn device(s: &Screen, column: &str) -> (String, bool) {
    let name = strings::settings::row_field(column, 0);
    let mut all = s.h.query_all_by_label(&name);
    let popup = all.find(|n| n.accesskit_node().role() == Role::ComboBox);
    let node = popup.unwrap_or_else(|| panic!("no {name}"));
    let node = node.accesskit_node();
    (node.value().unwrap_or_default(), !node.is_disabled())
}

/// View alone: every page opens and shows the show's values, greyed, with the reason; nothing is
/// changed by a click.
#[test]
fn settings_1_with_view_only_they_are_read_and_not_changed() {
    let mut pair = Pair::joined(false, false);
    let l = &mut pair.laptop;
    let gear = strings::action(openlab_app::ui::actions::Action::Settings);
    l.click_button(gear);
    l.settle();
    assert!(l.window().settings_open);
    settings(l, Page::General);
    let panic = strings::settings::PANIC_TIME;
    let shown: f64 = field_text(l, panic).parse().unwrap();
    assert_eq!(shown, panic_time(&pair.booth));
    let l = &mut pair.laptop;
    assert!(!l.enabled(Role::TextInput, panic));
    assert!(l.shows(words::settings_locked(ErrorCode::NeedsEdit)));
    let revision = l.store().revision();
    let sent = l.h.state().client.waiting();
    for page in Page::ALL {
        settings(l, page);
        assert!(l.window().settings.problem.is_none(), "{page:?}");
    }
    settings(l, Page::General);
    let tick = l.by_role(Role::CheckBox, strings::settings::LOCK_PLAYHEAD);
    l.click_at(tick.unwrap(), NONE);
    l.settle();
    assert_eq!(l.h.state().client.waiting(), sent);
    assert_eq!(l.store().revision(), revision);
    assert!(l.store().workspace().settings.lock_playhead);
    // Given Edit, the open page can be used at once.
    let edit = CollabRights {
        view: true,
        edit: true,
        control: false,
    };
    give(&mut pair, edit);
    pair.until("the right", |_, l| l.enabled(Role::TextInput, panic));
}

/// With Edit a value typed on the other computer is the show's on both; a cue that plays does so
/// on, and what is about the show computer's disk stays off, with the reason.
#[test]
fn settings_2_with_edit_a_value_shows_on_both_computers_and_what_plays_plays_on() {
    let mut pair = Pair::joined(true, false);
    pair.booth.click("GO");
    pair.until("it plays", |b, _| b.state_of(1) == WireCueState::Running);
    settings(&mut pair.booth, Page::General);
    settings(&mut pair.laptop, Page::General);
    let panic = strings::settings::PANIC_TIME;
    pair.laptop.type_in(panic, "7");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("both show it", |b, l| {
        [b, l].iter().all(|s| field_text(s, panic) == "7")
    });
    assert_eq!(pair.booth.state_of(1), WireCueState::Running);
    let l = &mut pair.laptop;
    assert!(l.window().settings.problem.is_none());
    assert!(l.enabled(Role::CheckBox, strings::settings::LOCK_PLAYHEAD));
    settings(l, Page::Files);
    assert!(l.shows(words::SETTINGS_DISK_THEIRS));
    for off in [
        strings::settings::AUTOSAVE_THIS,
        strings::settings::ROTATE_BACKUPS,
        strings::settings::COPY_MEDIA_ON_ADD,
    ] {
        assert!(!l.enabled(Role::CheckBox, off), "{off}");
    }
    assert!(!l.enabled(Role::Button, strings::settings::REVEAL_BACKUPS));
    assert!(!l.enabled(Role::Button, strings::settings::EXPORT));
}

/// Both type in the same field at once: the last to finish is what both have.
#[test]
fn settings_3_the_last_of_two_who_type_the_same_setting_stays() {
    let mut pair = Pair::joined(true, false);
    let panic = strings::settings::PANIC_TIME;
    for s in [&mut pair.booth, &mut pair.laptop] {
        settings(s, Page::General);
    }
    pair.booth.type_in(panic, "5");
    pair.laptop.type_in(panic, "6");
    pair.booth.key(NONE, Key::Enter);
    pair.until("the first arrives", |_, l| panic_time(l) == 5.0);
    assert_eq!(field_text(&pair.laptop, panic), "6", "still being typed");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("the last stays", |b, l| {
        [b, l].iter().all(|s| field_text(s, panic) == "6")
    });
}

/// Undo takes back the person's own change of a setting and leaves the other's.
#[test]
fn settings_4_each_undoes_their_own_settings() {
    let mut pair = Pair::joined(true, false);
    let (panic, gap) = (
        strings::settings::PANIC_TIME,
        strings::settings::GO_INTERVAL,
    );
    let was = panic_time(&pair.booth);
    for s in [&mut pair.booth, &mut pair.laptop] {
        settings(s, Page::General);
    }
    pair.laptop.type_in(panic, "7");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("the first", |b, _| panic_time(b) == 7.0);
    pair.booth.type_in(gap, "3");
    pair.booth.key(NONE, Key::Enter);
    let interval = |s: &Screen| s.store().workspace().settings.min_go_interval;
    pair.until("the second", |_, l| interval(l) == 3.0);
    pair.laptop.click(strings::settings::DONE);
    pair.laptop.settle();
    pair.laptop.key_unanswered(CTRL, Key::Z);
    pair.until("its own goes back", |b, l| {
        [b, l].iter().all(|s| panic_time(s) == was)
    });
    assert_eq!(interval(&pair.booth), 3.0);
}

/// An undo gives no key back that has another use by now: the operator's press does what they set
/// it to, and who undid is told why.
#[test]
fn settings_4_an_undo_takes_no_key_the_other_gave_to_something_else() {
    use openlab_core::{TransportKey, WorkspaceSetting};
    let mut pair = Pair::joined(true, false);
    let space = pair.booth.store().workspace().settings.hotkeys.go.clone();
    assert!(space.is_some());
    let map = |key, value| Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Hotkey { key, value },
    };
    let keys = |s: &Screen| s.store().workspace().settings.hotkeys.clone();
    pair.laptop.edit(map(TransportKey::Go, None));
    pair.until("GO has no key", |b, _| keys(b).go.is_none());
    pair.booth.edit(map(TransportKey::PauseAll, space.clone()));
    pair.until("both know", |_, l| keys(l).pause_all == space);
    pair.laptop.key_unanswered(CTRL, Key::Z);
    pair.until("why not", |_, l| {
        l.drawn_words().iter().any(|w| {
            w.0.contains("the undo was not done: its key has another use")
        })
    });
    pair.booth.settle();
    pair.booth.key(NONE, Key::Space);
    pair.booth.settle();
    assert_eq!(pair.booth.state_of(1), WireCueState::Idle);
    assert_eq!(
        (keys(&pair.booth).go, keys(&pair.booth).pause_all),
        (None, space)
    );
}

/// Show Mode there makes the settings read-only at once here, with a value half typed, which is
/// not sent; they can be changed again after it.
#[test]
fn settings_5_show_mode_locks_them_at_once_with_a_value_half_typed() {
    let mut pair = Pair::joined(true, true);
    let panic = strings::settings::PANIC_TIME;
    let was = panic_time(&pair.booth);
    settings(&mut pair.laptop, Page::General);
    pair.laptop.type_in(panic, "8");
    set_show_mode(&mut pair, true);
    pair.until("it is locked", |_, l| !l.enabled(Role::TextInput, panic));
    let l = &pair.laptop;
    assert_eq!(field_text(l, panic).parse::<f64>().unwrap(), was);
    assert_eq!(panic_time(&pair.booth), was);
    set_show_mode(&mut pair, false);
    pair.until("it is back", |_, l| l.enabled(Role::TextInput, panic));
    assert!(pair.laptop.window().settings.problem.is_none());
    assert_eq!(panic_time(&pair.booth), was);
}

/// The mode and the rights it holds back are told one after the other: whichever comes first, and
/// whichever goes first, the page is locked and says Show Mode, never that Edit is missing.
#[test]
fn settings_5_the_reason_is_show_mode_whichever_is_told_first() {
    let mut pair = Pair::joined(true, true);
    settings(&mut pair.laptop, Page::General);
    let l = &mut pair.laptop;
    let panic = strings::settings::PANIC_TIME;
    let all = l.doc().store.remote.clone().unwrap();
    let mut held = all.clone();
    held.given = Some(all.rights);
    held.rights = CollabRights {
        view: true,
        edit: false,
        control: false,
    };
    let off = l.store().document.clone();
    let mut on = off.clone();
    on.show_mode = true;
    let mode = |document: &openlab_core::protocol::DocumentState| ServerMessage::Document {
        document: document.clone(),
    };
    let rights = |state: &RemoteShowState| ServerMessage::RemoteShow {
        state: Box::new(state.clone()),
    };
    let key = l.window().key;
    // What is told, and whether the page can be used after it.
    for (message, free) in [
        (rights(&held), false),
        (mode(&on), false),
        (mode(&off), false),
        (rights(&all), true),
        (mode(&on), false),
        (rights(&held), false),
        (rights(&all), false),
        (mode(&off), true),
    ] {
        l.h.state_mut()
            .client
            .doc_mut(key)
            .unwrap()
            .receive(message);
        l.frame();
        l.frame();
        assert_eq!(l.enabled(Role::TextInput, panic), free);
        assert!(!l.shows(words::settings_locked(ErrorCode::NeedsEdit)));
        let reason = words::settings_locked(ErrorCode::ShowModeViewOnly);
        assert_eq!(l.shows(reason), !free);
    }
}

/// The link drops with a value half typed: it is not sent then nor when the link is back, the
/// page greys and says why, and it can be typed again.
#[test]
fn settings_6_a_lost_link_sends_nothing_half_typed_then_or_later() {
    let mut pair = Pair::joined(true, true);
    let panic = strings::settings::PANIC_TIME;
    let was = panic_time(&pair.booth);
    settings(&mut pair.laptop, Page::General);
    pair.laptop.type_in(panic, "8");
    let l = &mut pair.laptop;
    link(l, RemoteLink::Retrying);
    l.settle();
    assert!(!l.enabled(Role::TextInput, panic));
    assert_eq!(field_text(l, panic).parse::<f64>().unwrap(), was);
    link(l, RemoteLink::Connected);
    l.settle();
    assert!(l.enabled(Role::TextInput, panic));
    assert_eq!(field_text(l, panic).parse::<f64>().unwrap(), was);
    assert_eq!(panic_time(&pair.booth), was);
    pair.laptop.type_in(panic, "9");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("typed again it counts", |b, _| panic_time(b) == 9.0);
}

/// The pages about devices name the show computer's, never this one's, and offer none; the name
/// of a patch can be changed. A patch made here is on no device until one is chosen there.
#[test]
fn settings_7_a_device_page_names_the_show_computers_devices_and_offers_none() {
    let mut pair = Pair::joined(true, false);
    let page_words = strings::settings::COL_DEVICE;
    settings(&mut pair.booth, Page::Audio);
    pair.booth.settle();
    let theirs = pair.booth.window().settings.mappings.clone().unwrap();
    let name = match &theirs[0].resolution {
        Some(openlab_core::protocol::WireResolution::Mapped { device, .. }) => device.clone(),
        other => panic!("{other:?}"),
    };
    settings(&mut pair.laptop, Page::Audio);
    pair.until("it is told", |_, l| l.window().settings.mappings.is_some());
    let (shown, on) = device(&pair.laptop, page_words);
    assert!(shown.contains(&name) && !on, "{shown}");
    assert!(pair.laptop.window().settings.devices.is_none());
    assert!(pair.laptop.shows(words::SETTINGS_DEVICES_THEIRS));
    let title = strings::settings::row_field(strings::settings::COL_NAME, 0);
    pair.laptop.type_in(&title, "PA");
    pair.laptop.key(NONE, Key::Enter);
    pair.until("the name is the show's", |b, _| {
        b.store().workspace().patches[0].name == "PA"
    });

    // MIDI: a device there, another here.
    pair.booth.plug("Booth Desk", true);
    let key = pair.laptop.window().key;
    let plugged = Request::MidiPlug {
        name: "Laptop Keys".into(),
        output: true,
    };
    pair.laptop.request(plugged).unwrap();
    let id = openlab_core::MidiPatchId(cue_id(70).0);
    let patch = openlab_core::MidiPatch {
        id,
        name: "Desk".into(),
        device: Some("Booth Desk".into()),
    };
    pair.booth.edit(Command::AddMidiPatch { index: 0, patch });
    let patches = |s: &Screen| s.store().workspace().midi_patches.clone();
    pair.until("the patch", |_, l| patches(l).len() == 1);
    settings(&mut pair.laptop, Page::MidiOutputs);
    let column = strings::settings::COL_OUTPUT_DEVICE;
    assert_eq!(
        device(&pair.laptop, column),
        ("Booth Desk".to_owned(), false)
    );
    pair.laptop.click_button(strings::settings::NEW_MIDI_PATCH);
    pair.until("a new one", |b, _| patches(b).len() == 2);
    assert_eq!(patches(&pair.booth)[1].device, None);
    for page in [
        Page::MidiOutputs,
        Page::AudioInputs,
        Page::Network,
        Page::VideoOutputs,
    ] {
        settings(&mut pair.laptop, page);
        assert!(!pair.laptop.shows("Laptop Keys"), "{page:?}");
        assert!(pair.laptop.window().settings.problem.is_none(), "{page:?}");
    }
    let store = pair.laptop.store_of(key).unwrap();
    assert!(store.midi_devices.is_none() && store.input_devices.is_none());

    // It would open this computer's display settings.
    settings(&mut pair.laptop, Page::VideoOutputs);
    assert!(
        !pair
            .laptop
            .enabled(Role::Button, strings::settings::DISPLAYS_SETTINGS)
    );
    // No line speaks of this computer where the show's is meant.
    for page in Page::ALL {
        settings(&mut pair.laptop, page);
        for this in ["this computer", "This computer", "this engine"] {
            assert!(!pair.laptop.shows(this), "{page:?}: {this}");
        }
    }
}

/// The inspector says nothing of this computer's devices as the show's: the outputs and rate a
/// patch's device has are said where it plays, and left out in the other computer's window, which
/// says when that device is gone.
#[test]
fn settings_7_the_inspector_tells_of_the_show_computers_device_and_not_of_this_ones() {
    let mut pair = Pair::joined(true, false);
    let list = pair.booth.window().list;
    let cue = openlab_app::cues::new_cue("audio", pair.booth.store().workspace(), None).unwrap();
    let id = cue.id;
    let at = openlab_core::Position {
        list,
        parent: None,
        index: 0,
    };
    pair.booth.edit(Command::AddCue {
        at,
        cue,
        auto_number: true,
    });
    pair.until("the cue", |_, l| l.store().cue(id).is_some());
    for s in [&mut pair.booth, &mut pair.laptop] {
        let key = s.window().key;
        s.h.state_mut().window_mut(key).unwrap().selection.set(id);
        s.settle();
        let tab = s.by_role(Role::Tab, "I/O").unwrap();
        s.click_at(tab, NONE);
        s.settle();
    }
    pair.booth.until("said where it plays", |b| {
        b.advance(0.1);
        b.shows("2 outputs, 48 kHz")
    });
    pair.laptop.settle();
    assert!(pair.laptop.shows(strings::EDIT_PATCH), "its tab is shown");
    assert!(!pair.laptop.shows(strings::OUTPUT_FORMAT));

    // That its device is gone there is said on both.
    let request = Request::StorePatchMapping {
        patch: pair.booth.store().workspace().patches[0].id,
        mapping: openlab_core::PatchMapping {
            device: "Gone".into(),
            channels: vec![0, 1],
            system: false,
        },
    };
    let key = pair.booth.window().key;
    pair.booth.h.state_mut().client.tell(key, request);
    pair.until("it is not connected", |b, l| {
        [b, l]
            .iter()
            .all(|s| s.shows(strings::OUTPUT_FORMAT_NOT_CONNECTED))
    });
}

/// The pages about the show computer itself are greyed with the reason, and its passcodes are not
/// on this computer at all.
#[test]
fn settings_8_the_show_computers_own_pages_are_greyed_and_no_passcode_comes() {
    let mut pair = Pair::joined(true, true);
    pair.booth.edit(Command::AddOscPasscode {
        index: 0,
        passcode: "86420135".into(),
        rights: CollabRights::ALL,
    });
    pair.booth.rename(ONE, "Overture");
    pair.until("what came after it", |_, l| l.name_of(1) == "Overture");
    for page in [
        Page::Osc,
        Page::Collaboration,
        Page::SavedTemplates,
        Page::VideoDevices,
    ] {
        settings(&mut pair.laptop, page);
        assert!(pair.laptop.shows(words::SETTINGS_PAGE_THEIRS), "{page:?}");
        assert!(!pair.laptop.shows("86420135"), "{page:?}");
        assert!(pair.laptop.window().settings.problem.is_none(), "{page:?}");
    }
    settings(&mut pair.laptop, Page::Osc);
    let laptop = &pair.laptop;
    assert!(!laptop.enabled(Role::CheckBox, strings::settings::OSC_ENABLED));
    let access = &pair.laptop.store().workspace().settings.osc_access;
    assert!(access.passcodes.is_empty());
}

/// In a remote window: its own operator's moves are known to them, GO starts the cue they chose
/// at once; one somebody else made is not until it was seen.
#[test]
fn lock_6_go_in_a_remote_window_starts_the_cue_seen_there() {
    let mut pair = Pair::following();
    // A cue chosen here and GO at once, the move coming back only after.
    pair.head_from_laptop(3);
    pair.until("it came back", |_, l| head(l) == Some(cue_id(3)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[3]);
    pair.until("the playhead went on", |_, l| head(l) == Some(cue_id(4)));
    // Another computer's, as the show computer tells it.
    let key = pair.laptop.window().key;
    let list = pair.laptop.window().list;
    let doc = pair.laptop.h.state_mut().client.doc_mut(key).unwrap();
    let seq = doc.store.runtime_seq() + 1;
    doc.receive(ServerMessage::Runtime {
        seq,
        changes: vec![openlab_core::protocol::RuntimeChange::Playhead {
            list,
            cue: Some(cue_id(1)),
            rev: 9_000_000_000_000_000,
            active: false,
            by: Some(openlab_core::protocol::Mover::Person(9)),
        }],
    });
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[3, 4]);
}

/// A remote window's operator chooses 3, 4 and 3 again and presses GO, all while the show computer
/// is slow to answer → 3 is selected, and 3 plays.
#[test]
fn lock_7_go_after_quick_choices_in_a_remote_window_starts_the_last() {
    let mut pair = Pair::following();
    let held = pair.booth.pause_engine();
    for n in [3, 4, 3] {
        let row = pair.laptop.row(&format!("{n} \u{b7} cue {n}")).center();
        pair.laptop.click_at(row, NONE);
    }
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until_plays(&[3]);
    // The same with every move back before GO.
    for n in [4, 5, 4] {
        let row = pair.laptop.row(&format!("{n} \u{b7} cue {n}")).center();
        pair.laptop.click_at(row, NONE);
    }
    pair.until("they are back", |b, l| {
        head(b) == Some(cue_id(4)) && head(l) == Some(cue_id(4))
    });
    pair.laptop.settle();
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[3, 4]);
}

/// The show computer's operator chooses 3 while the choice of 4 in a remote window is on its way
/// → GO there starts 4. A move of theirs that is not seen there yet: the cue that was.
#[test]
fn lock_8_go_in_a_remote_window_beside_the_show_computers_moves() {
    let mut pair = Pair::following();
    let held = pair.laptop.pause_engine();
    let row = pair.laptop.row("4 \u{b7} cue 4").center();
    pair.laptop.click_at(row, NONE);
    let row = pair.booth.row("3 \u{b7} cue 3").center();
    pair.booth.click_at(row, NONE);
    pair.booth
        .until("Booth's move", |b| head(b) == Some(cue_id(3)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until_plays(&[4]);
    pair.until("the playhead went on", |b, l| {
        head(b) == Some(cue_id(5)) && head(l) == Some(cue_id(5))
    });
    pair.laptop.settle();
    pair.laptop.h.run_steps(30);
    let row = pair.booth.row(TWO).center();
    pair.booth.click_at(row, NONE);
    pair.laptop
        .until("the news", |l| head(l) == Some(cue_id(2)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[4, 5]);
}

/// Both press GO for the cue that stands by, one a moment after the other → it plays once, though
/// a second trigger would stop it, the next does not start, and the second is told why.
#[test]
fn lock_9_two_who_press_go_for_one_cue_start_one() {
    let mut pair = Pair::following();
    pair.booth.edit(Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::SecondTrigger {
            value: openlab_core::SecondTrigger::HardStop,
        },
    });
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.laptop
        .until("the news", |l| head(l) == Some(cue_id(2)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until("it is told", |_, l| {
        l.strip() == refused(ErrorCode::AlreadyStarted)
    });
    pair.until_plays(&[1]);
    assert_eq!(head(&pair.booth), Some(cue_id(2)));
    // The other way round it is said in the show computer's footer.
    pair.laptop.h.run_steps(30);
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.booth.until("the news", |b| head(b) == Some(cue_id(3)));
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.until("it is told", |b, _| {
        b.shows(&refused(ErrorCode::AlreadyStarted))
    });
    pair.until_plays(&[1, 2]);
    // Whoever pressed goes on at once.
    pair.booth.h.run_steps(30);
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.booth.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[1, 2, 3, 4]);
}

/// A remote window shows cue 4 standing by; the show computer's operator moves to 3, and the news
/// is on its way as GO is pressed there → 4 plays.
#[test]
fn lock_10_go_names_the_cue_shown_when_the_news_of_a_move_is_on_its_way() {
    let mut pair = Pair::following();
    pair.head_from_laptop(4);
    pair.until("it stands by there", |_, l| head(l) == Some(cue_id(4)));
    pair.laptop.settle();
    let held = pair.laptop.pause_engine();
    let row = pair.booth.row("3 \u{b7} cue 3").center();
    pair.booth.click_at(row, NONE);
    pair.booth
        .until("Booth's move", |b| head(b) == Some(cue_id(3)));
    assert_eq!(head(&pair.laptop), Some(cue_id(4)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until_plays(&[4]);
}

/// Booth presses GO for 1 and moves the playhead on by hand while a GO for 1 there is on its way →
/// 1 plays once, the playhead stays, and that window says why. Booth goes back to 1, and that is
/// seen there → GO there starts it again.
#[test]
fn lock_11_a_go_for_a_cue_started_since_it_was_seen_starts_nothing() {
    let mut pair = Pair::following();
    let held = pair.laptop.pause_engine();
    pair.booth.key(NONE, Key::Space);
    let row = pair.booth.row("4 \u{b7} cue 4").center();
    pair.booth.click_at(row, NONE);
    pair.booth
        .until("Booth's move", |b| head(b) == Some(cue_id(4)));
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until("it is told", |_, l| {
        l.strip() == refused(ErrorCode::AlreadyStarted)
    });
    pair.until_plays(&[1]);
    assert_eq!(head(&pair.booth), Some(cue_id(4)));
    pair.booth.key(NONE, Key::Escape);
    pair.booth.advance(5.0);
    pair.until_plays(&[]);
    let row = pair.booth.row(ONE).center();
    pair.booth.click_at(row, NONE);
    pair.laptop
        .until("the news", |l| head(l) == Some(cue_id(1)));
    pair.laptop.h.run_steps(30);
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[1]);
}

const CTRL_SHIFT: Modifiers = Modifiers {
    shift: true,
    ..CTRL
};

impl Pair {
    fn told(&mut self, code: ErrorCode) {
        self.until("it is told", |_, l| l.strip() == refused(code));
    }

    /// Booth's operator chooses cue `n`.
    fn head_from_booth(&mut self, n: u128) {
        let row = self.booth.row(&format!("{n} \u{b7} cue {n}")).center();
        self.booth.click_at(row, NONE);
        self.booth
            .until("Booth's move", |b| head(b) == Some(cue_id(n)));
    }
}

/// A remote window shows 1; the show computer's operator presses GO for it and chooses 5; two GOs
/// there, on their way meanwhile → 1 plays once and nothing else: nobody there saw 5. It is told,
/// and a GO once the window shows 5 starts that.
#[test]
fn lock_12_gos_in_a_remote_window_start_nothing_nobody_saw_there() {
    let mut pair = Pair::following();
    let held = pair.laptop.pause_engine();
    pair.booth.key(NONE, Key::Space);
    pair.head_from_booth(5);
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.told(ErrorCode::GoOutdated);
    pair.until_plays(&[1]);
    assert_eq!(head(&pair.booth), Some(cue_id(5)));
    pair.laptop
        .until("the news", |l| head(l) == Some(cue_id(5)));
    pair.laptop.settle();
    pair.laptop.h.run_steps(30);
    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until_plays(&[1, 5]);
}

/// The playhead has just been moved from 1 to 5 by the show computer's operator; in a remote
/// window it is moved a step down, by its own keys or with the selection it follows, and GO
/// pressed at once → 2 plays.
#[test]
fn lock_13_a_step_in_a_remote_window_goes_from_the_cue_seen_there() {
    for (modifiers, key) in [(CTRL_SHIFT, Key::ArrowDown), (NONE, Key::ArrowDown)] {
        let mut pair = Pair::following();
        pair.head_from_laptop(1);
        pair.laptop.settle();
        pair.laptop.h.run_steps(30);
        pair.head_from_booth(5);
        pair.laptop
            .until("the news", |l| head(l) == Some(cue_id(5)));
        pair.laptop.key_unanswered(modifiers, key);
        pair.laptop.key_unanswered(NONE, Key::Space);
        pair.until_plays(&[2]);
        assert_eq!(head(&pair.booth), Some(cue_id(3)));
    }
}

/// GO, a step down and GO in a remote window before the first is answered, by the playhead's keys
/// or with the selection it follows → the first plays, the step and what follows it are not done,
/// and the window says so. Never 2, which was stepped over.
#[test]
fn lock_14_a_step_right_after_a_go_there_is_told_and_starts_nothing() {
    for (modifiers, key) in [
        (CTRL_SHIFT, Key::ArrowDown),
        (NONE, Key::ArrowDown),
        (NONE, Key::ArrowLeft),
    ] {
        let mut pair = Pair::following();
        let row = pair.laptop.row(ONE).center();
        pair.laptop.click_at(row, NONE);
        pair.laptop.settle();
        let held = pair.laptop.pause_engine();
        pair.laptop.key_unanswered(NONE, Key::Space);
        pair.laptop.key_unanswered(modifiers, key);
        assert_eq!(pair.laptop.strip(), words::NOT_KNOWN);
        assert_eq!(pair.laptop.selected(), [ONE]);
        pair.laptop.key_unanswered(NONE, Key::Space);
        drop(held);
        pair.until_plays(&[1]);
        pair.until("the next stands by", |b, l| {
            head(b) == Some(cue_id(2)) && head(l) == Some(cue_id(2))
        });
        pair.laptop.settle();
        // Now that it is seen it is done.
        pair.laptop.key_unanswered(CTRL_SHIFT, Key::ArrowDown);
        pair.laptop.key_unanswered(NONE, Key::Space);
        pair.until_plays(&[1, 3]);
    }
}

/// The playhead stands on 2; a remote window's operator clicks 5 and the show computer's clicks 2
/// before that window is drawn again → 2 is selected there, in the window clicked in and in the
/// other one that shows the list, as GO would start 2.
#[test]
fn lock_18_a_playhead_away_and_back_between_two_frames_takes_the_selection_back() {
    for in_list_window in [false, true] {
        let mut pair = Pair::following();
        pair.laptop.key(CTRL, Key::L);
        pair.laptop.click(strings::OPEN_IN_WINDOW);
        pair.laptop.settle();
        pair.head_from_booth(2);
        pair.laptop
            .until("the news", |l| head(l) == Some(cue_id(2)));
        let rows = pair.laptop.h.query_all_by_label_contains("5 \u{b7} cue 5");
        let mut rows: Vec<_> = rows.map(|n| n.rect()).collect();
        rows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert_eq!(rows.len(), 2, "the list is in both windows");
        let at = if in_list_window {
            rows[1].center()
        } else {
            egui::pos2(rows[0].left() + 100.0, rows[0].center().y)
        };
        // Nothing is told there while the click's own frames are drawn.
        let held = pair.laptop.pause_engine();
        pair.laptop.click_at(at, NONE);
        drop(held);
        pair.booth.until("5", |b| head(b) == Some(cue_id(5)));
        pair.head_from_booth(2);
        pair.laptop.wait_unframed("the news", |_| true);
        pair.laptop.settle();
        assert_eq!(head(&pair.laptop), Some(cue_id(2)));
        assert_eq!(pair.laptop.selected(), [TWO], "{in_list_window}");
        let theirs = pair.laptop.window().list_windows[0].selection();
        let is = |n| theirs.contains(cue_id(n));
        assert_eq!([2, 5].map(is), [true, false], "{in_list_window}");
    }
}

/// A remote window at 4: Reset All and GO at once there → 1 plays, not 4.
#[test]
fn lock_15_go_right_after_reset_all_starts_the_first_cue() {
    let mut pair = Pair::following();
    pair.head_from_laptop(4);
    pair.until("it stands by there", |_, l| head(l) == Some(cue_id(4)));
    pair.laptop.menu(menu::VIEW, strings::menu::SIDEBAR);
    pair.laptop.settle();
    let reset = pair.laptop.by_role(Role::Button, "Reset All").unwrap();
    let held = pair.laptop.pause_engine();
    pair.laptop.click_at(reset, NONE);
    pair.laptop.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until_plays(&[1]);
    assert_eq!(head(&pair.booth), Some(cue_id(2)));
}

/// The key of a GoTo cue and GO at once on the show computer, another computer there → the cue it
/// goes to plays.
#[test]
fn lock_16_go_right_after_a_goto_cues_key_starts_its_target() {
    let mut pair = Pair::following();
    let target = Some(cue_id(4));
    let mut cue = common::cue(6, openlab_core::CueKind::GoTo { target });
    cue.triggers.hotkey = Some(openlab_core::Hotkey {
        key: "f5".into(),
        modifiers: Default::default(),
    });
    cue.triggers.hotkey_enabled = true;
    let list = pair.booth.window().list;
    let at = openlab_core::Position {
        list,
        parent: None,
        index: 5,
    };
    pair.booth.edit(Command::AddCue {
        at,
        cue,
        auto_number: true,
    });
    pair.booth.settle();
    pair.head_from_booth(1);
    pair.booth.settle();
    let held = pair.booth.pause_engine();
    pair.booth.key_unanswered(NONE, Key::F5);
    pair.booth.key_unanswered(NONE, Key::Space);
    drop(held);
    pair.until_plays(&[4]);
    assert_eq!(head(&pair.booth), Some(cue_id(5)));
}

/// The show computer's engine crashes and is started again while a remote window shows 4 standing by
/// → a GO there meanwhile is told and not sent; once the show is joined again GO starts the cue the
/// window shows by then, once. What it saw of the engine before says nothing to the new one.
#[test]
fn lock_17_go_after_the_show_computers_engine_was_started_again() {
    let mut pair = Pair::new();
    let dir = tempfile::tempdir().unwrap();
    // A port nobody has now, for both runs of the engine.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let launch = launch_on("Booth", dir.path(), port);
    pair.booth = Screen::starting(launch, Look::default(), dir);
    open_show(&mut pair.booth, "Demo");
    let mut pair = pair.follow();
    pair.head_from_laptop(4);
    pair.until("it stands by there", |_, l| head(l) == Some(cue_id(4)));
    let list = pair.laptop.window().list;
    let before = pair.laptop.store().go_seen(list, false, f64::MAX);
    // Settings are written beside the show: a crash in that moment would take the Control just given.
    let kept = common::launch(pair.booth.dir.path())
        .info_path()
        .with_file_name("settings.json");
    pair.until("Control is saved", |_, _| {
        let saved = std::fs::read(&kept).ok();
        let saved = saved.and_then(|s| serde_json::from_slice::<serde_json::Value>(&s).ok());
        saved.is_some_and(|s| {
            let guests = s.pointer("/collaboration/guests").map(ToString::to_string);
            guests.is_some_and(|g| g.contains(r#""control":true"#))
        })
    });
    kill(&pair.booth);
    pair.laptop
        .until("the link is down", |l| l.doc().link_down());
    pair.laptop.key_unanswered(NONE, Key::Space);
    assert_eq!(pair.laptop.strip(), refused(ErrorCode::HostUnreachable));
    pair.until("it is joined again", |b, l| {
        !l.h.state().windows().is_empty() && !l.doc().link_down() && !b.shows("The engine crashed")
    });
    pair.booth.settle();
    pair.laptop.settle();
    assert_eq!(
        pair.plays(),
        [0u128; 0],
        "nothing pressed meanwhile came late"
    );
    assert_ne!(pair.laptop.store().go_seen(list, false, f64::MAX), before);
    let shown = head(&pair.laptop).expect("one stands by");
    assert_eq!(head(&pair.booth), Some(shown));
    pair.laptop.key_unanswered(NONE, Key::Space);
    let n = (1..=5).find(|n| cue_id(*n) == shown).unwrap();
    pair.until_plays(&[n]);
}

/// A View only guest goes to a cue's target list with the inspector's button, which changes
/// nothing of the show, and nothing of what the show computer's operator sees.
#[test]
fn a_view_only_guest_shows_a_cues_target_and_changes_nothing() {
    let mut pair = Pair::joined(false, false);
    let effects = CueListId(uuid::Uuid::from_u128(0x11));
    pair.booth.edit(Command::AddCueList {
        index: 1,
        id: effects,
        name: "Effects".into(),
    });
    bare_cue(&mut pair, "start");
    pair.booth.edit(Command::SetCueProperty {
        id: cue_id(77),
        property: CueProperty::Target {
            value: Some(effects.as_target()),
        },
    });
    pair.until("its target", |_, l| {
        l.store().cue(cue_id(77)).unwrap().kind.cue_target() == Some(effects.as_target())
    });
    select(&mut pair.laptop, cue_id(77));
    let before = pair.booth.store().revision();
    let (booth_list, main) = (pair.booth.window().list, pair.laptop.window().list);
    assert_ne!(main, effects);
    pair.laptop.click_button(strings::SHOW_TARGET);
    pair.laptop.settle();
    assert_eq!(pair.laptop.window().list, effects);
    pair.until("nothing more comes", |b, l| {
        b.h.state().client.waiting() == 0 && l.h.state().client.waiting() == 0
    });
    assert_eq!(pair.laptop.strip(), "");
    assert_eq!(pair.booth.store().revision(), before);
    assert_eq!(pair.booth.window().list, booth_list);
    assert_eq!(
        pair.laptop
            .store()
            .cue(cue_id(77))
            .unwrap()
            .kind
            .cue_target(),
        Some(effects.as_target())
    );
}

/// A guest with Edit and Control types a hex message and presses GO: both windows show it, and the
/// bytes leave the show computer, once. In the narrowest window the tab's pop-ups give way and
/// nothing overlaps.
#[test]
fn a_guest_edits_and_the_show_computer_sends() {
    let mut pair = Pair::new();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_millis(20)))
        .unwrap();
    let patch = openlab_core::NetworkPatch {
        id: openlab_core::NetworkPatchId(cue_id(900).0),
        name: "A lamp with quite a long name of its own".into(),
        host: "127.0.0.1".into(),
        port: socket.local_addr().unwrap().port(),
        protocol: openlab_core::NetworkProtocol::Udp,
        interface: None,
        message: openlab_core::NetworkMessageType::Hex,
    };
    let destination = patch.id;
    pair.booth
        .edit(Command::AddNetworkPatch { index: 0, patch });
    let list = pair.booth.window().list;
    let kind = CueKind::Network {
        destination,
        address: String::new(),
        args: Vec::new(),
        send: Default::default(),
    };
    pair.booth.edit(Command::AddCue {
        at: Position {
            list,
            parent: None,
            index: 0,
        },
        cue: common::cue(50, kind),
        auto_number: false,
    });
    let id = cue_id(50);
    let key = pair.booth.window().key;
    let first = openlab_core::protocol::TransportAction::SetPlayhead {
        list,
        cue: Some(id),
    };
    pair.booth.h.state_mut().client.transport(key, first);
    pair.booth
        .until("it stands by", |s| s.store().playhead(list) == Some(id));
    pair.booth.key(CTRL, Key::S);
    pair.booth
        .until("it is saved", |s| !s.store().document.dirty);
    let mut pair = pair.join(true, true);
    pair.until("the cue there", |_, l| l.doc().store.cue(id).is_some());

    let l = &mut pair.laptop;
    let title = openlab_app::cues::title(l.store(), l.store().cue(id).unwrap());
    let at = l.row(&title).center();
    l.click_at(at, NONE);
    let at = l.by_role(Role::Tab, "Settings").unwrap();
    l.click_at(at, NONE);
    l.type_in(strings::MESSAGE, "02 ff");
    l.key_unanswered(NONE, Key::Enter);
    let text = |s: &Screen| match &s.doc().store.cue(id).unwrap().kind {
        CueKind::Network { send, .. } => send.text.clone(),
        _ => String::new(),
    };
    pair.until("both show it", |b, l| {
        [b, l]
            .iter()
            .all(|s| text(s) == "02 ff" && s.shows(&title_of(s, id)))
    });

    // The narrowest window, before the cue moves on.
    let least = openlab_app::ui::window::MIN_SIZE;
    pair.laptop.h.set_size(least);
    pair.laptop.frame();
    pair.laptop.frame();
    let mut frames = Vec::new();
    for (role, name) in [
        (Role::ComboBox, strings::DESTINATION),
        (Role::ComboBox, strings::NET_FADE),
        (Role::ComboBox, strings::NET_RATE),
        (Role::TextInput, strings::DURATION),
        (Role::Button, strings::SEND),
    ] {
        let rect = pair.laptop.h.get_by_role_and_label(role, name).rect();
        assert!(
            rect.left() >= 0.0 && rect.right() <= least.x,
            "{name} {rect:?}"
        );
        assert!(rect.width() >= 20.0, "{name} {rect:?}");
        frames.push((name, rect));
    }
    for pair in frames.windows(2) {
        let [(a, ra), (b, rb)] = pair else { continue };
        assert!(!ra.shrink(1.0).intersects(*rb), "{a} and {b} overlap");
    }

    pair.laptop.key_unanswered(NONE, Key::Space);
    pair.until("the show computer plays past it", |b, _| {
        b.standby().is_some_and(|s| s.ends_with("cue 1"))
    });
    let mut heard = Vec::new();
    let mut buffer = [0; 64];
    for _ in 0..10 {
        pair.booth.advance(0.1);
        while let Ok(n) = socket.recv(&mut buffer) {
            heard.push(buffer[..n].to_vec());
        }
    }
    assert_eq!(heard, [vec![0x02, 0xFF]]);
}

fn title_of(s: &Screen, id: CueId) -> String {
    let store = &s.doc().store;
    openlab_app::cues::title(store, store.cue(id).unwrap())
}

/// A guest who may control moves a running cue by its row and both computers show it; one who may
/// only watch gets no line.
#[test]
fn scrubbing_flow_12_a_guest_who_may_control_moves_a_cue_and_one_who_watches_gets_no_line() {
    for control in [true, false] {
        let mut pair = Pair::joined(false, control);
        pair.booth.key_unanswered(NONE, Key::Space);
        pair.until("the cue plays on both", |b, l| {
            b.store().is_playing() && l.store().is_playing()
        });
        pair.booth.advance(3.0);
        let laptop = &mut pair.laptop;
        laptop.click(strings::action(
            openlab_app::ui::actions::Action::ToggleSidebar,
        ));
        laptop.click(&strings::active_count_tab(1));
        let title =
            openlab_app::cues::title(laptop.store(), laptop.store().cue(cue_id(1)).unwrap());
        let cell = laptop.scrub_cell(&title);
        laptop.point(Screen::along(cell, 0.5));
        assert_eq!(laptop.scrub_line(&title).is_some(), control);
        // A Wait of 30 s.
        laptop.button(Screen::along(cell, 0.5), true);
        laptop.point(Screen::along(cell, 0.8));
        laptop.button(Screen::along(cell, 0.8), false);
        laptop.settle();
        let moved = |s: &Screen| {
            let at = s.store().progress.get(&cue_id(1)).map(|p| p.elapsed);
            at.is_some_and(|at| at > 20.0)
        };
        pair.booth.advance(0.2);
        if control {
            pair.until("both show it", |b, l| moved(b) && moved(l));
        } else {
            pair.until("the engine reports", |b, _| {
                b.store().progress.contains_key(&cue_id(1))
            });
            assert!(!moved(&pair.booth) && !moved(&pair.laptop));
        }
    }
}
