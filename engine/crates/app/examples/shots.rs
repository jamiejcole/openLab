// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Pictures of the window, to look at: `cargo run -p openlab-app --example shots -- <folder>`.
//! Drawn without a screen, over the test engine, in dark and light at two sizes.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use common::{Look, Screen, wav};
use eframe::egui::{self, Key, Modifiers, Theme};
use egui_kittest::kittest::Queryable as _;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_core::protocol::Request;
use openlab_core::{CollabRights, Command, CueKind, MediaRef, Position};

fn main() {
    let folder = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("the folder for the pictures"),
    );
    std::fs::create_dir_all(&folder).unwrap();
    // A second argument, `settings`, draws only Workspace Settings and the tool windows.
    let only_settings = std::env::args().nth(2).as_deref() == Some("settings");
    if std::env::args().nth(2).as_deref() == Some("remote") {
        for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
            remote(&folder, name, theme);
        }
        return;
    }
    for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        if !only_settings {
            for size in [[1280.0, 800.0], [1000.0, 650.0]] {
                let name = format!("{name}-{}", size[0]);
                scenes(&folder, &name, size, theme);
                inspector(&folder, &name, size, theme);
                levels_playing(&folder, &name, size, theme);
            }
        }
        settings_scenes(&folder, name, theme);
    }
}

/// Workspace Settings' pages, the patch and stage editors, Preferences and the Tools windows.
fn settings_scenes(folder: &Path, name: &str, theme: Theme) {
    use eframe::egui::Role;
    use openlab_app::strings::{self, settings as words};
    use openlab_app::ui::settings::Page;
    let look = Look {
        size: [1280.0, 800.0],
        theme,
        pictures: true,
        scale: 1.0,
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    let shot = |s: &mut Screen, scene: &str| {
        s.frame();
        let path = folder.join(format!("{name}-settings-{scene}.png"));
        s.h.render().unwrap().save(&path).unwrap();
    };
    s.plug("Stage Rack", true);
    s.plug("Band Keys", false);
    s.click("New Workspace");
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    let file = s.dir.path().join("Overture.wav");
    wav(&file, 30.0);
    s.drop_files(&[file]);
    s.until("the length", |s| s.store().durations.len() == 1);
    s.key(Modifiers::COMMAND, Key::Comma);
    shot(&mut s, "general");
    for (tab, scene) in [
        (words::PAGE_FILES, "files"),
        (words::PAGE_DISPLAY, "display"),
        (strings::PAGE_GENERAL, "general"),
    ] {
        let tab = s.h.get_by_role_and_label(Role::Tab, tab);
        let at = tab.rect().center();
        s.click_at(at, Modifiers::NONE);
        shot(&mut s, scene);
    }
    s.click(words::DONE);
    // A MIDI cue in each of its three message types, and a MIDI trigger.
    s.click("MIDI");
    s.until("the cue", |s| s.h.query_by_label("Settings").is_some());
    s.click("Settings");
    shot(&mut s, "midi-cue-voice");
    pick_message(&mut s);
    s.click(strings::midi_message_type(
        openlab_core::MidiMessageType::Msc,
    ));
    s.settle();
    shot(&mut s, "midi-cue-msc");
    pick_message(&mut s);
    s.click(strings::midi_message_type(
        openlab_core::MidiMessageType::Sysex,
    ));
    shot(&mut s, "midi-cue-sysex");
    s.click("Triggers");
    shot(&mut s, "midi-cue-triggers");
    s.key(Modifiers::COMMAND, Key::Comma);
    for (page, scene) in [
        (Page::Keys, "keys"),
        (Page::OscControls, "osc-controls"),
        (Page::MidiControls, "midi-controls"),
        (Page::MidiOutputs, "midi-outputs"),
        (Page::Templates, "templates"),
        (Page::Video, "video"),
        (Page::VideoOutputs, "routing"),
        (Page::Network, "network"),
        (Page::Osc, "osc"),
        (Page::Audio, "audio"),
    ] {
        let mut click = |role, name: &str| {
            // The page before may list something by the same name, right of the pages.
            let all = s.h.query_all_by_role_and_label(role, name);
            let at = all.map(|n| n.rect().center());
            let at = at.min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
            s.click_at(at, Modifiers::NONE);
            s.settle();
        };
        click(Role::ListItem, page.category().name());
        if page.category().pages().len() > 1 {
            click(Role::Tab, page.name());
        }
        shot(&mut s, scene);
    }
    // The patch editor, metering a cue that plays.
    s.until("the patches", |s| s.window().settings.mappings.is_some());
    open_editor(&mut s);
    s.key(Modifiers::NONE, Key::Space);
    s.advance(0.6);
    shot(&mut s, "patch-editor");
    s.click(words::TAB_CUE_OUTPUTS);
    shot(&mut s, "patch-outputs");
    s.click(words::TAB_DEVICE_OUTPUTS);
    shot(&mut s, "patch-devices");
    s.key(Modifiers::NONE, Key::Escape);
    s.key(Modifiers::NONE, Key::Escape);
    s.key(Modifiers::COMMAND, Key::Comma);
    s.key(Modifiers::COMMAND, Key::Comma);
    s.click(words::PAGE_VIDEO);
    s.settle();
    open_editor(&mut s);
    shot(&mut s, "stage-editor");
    s.key(Modifiers::COMMAND, Key::Comma);
    s.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    s.until("the preferences", |s| !s.shows(words::ASKING));
    shot(&mut s, "preferences");
    s.menu(strings::menu::TOOLS, strings::menu::FIND_MISSING);
    shot(&mut s, "missing");
    s.menu(strings::menu::WINDOW, strings::menu::OVERRIDES);
    shot(&mut s, "overrides");
    s.key(Modifiers::COMMAND, Key::F);
    s.type_text("over");
    s.key(Modifiers::NONE, Key::Enter);
    shot(&mut s, "find");
}

/// Presses the first row's edit button of the settings page shown.
fn open_editor(s: &mut Screen) {
    use egui_kittest::kittest::NodeT as _;
    let first = s.h.query_all_by_role(eframe::egui::Role::Button).find(|n| {
        let label = n.accesskit_node().label().unwrap_or_default();
        label.starts_with("Edit ") && label != "Edit Mode"
    });
    let at = first.unwrap().rect().center();
    s.click_at(at, Modifiers::NONE);
}

fn scenes(folder: &Path, name: &str, size: [f32; 2], theme: Theme) {
    let look = Look {
        size,
        theme,
        pictures: true,
        scale: 1.0,
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    let shot = |s: &mut Screen, scene: &str| {
        s.frame();
        let path = folder.join(format!("{name}-{scene}.png"));
        s.h.render().unwrap().save(&path).unwrap();
    };
    shot(&mut s, "launcher");
    s.click("New Workspace");
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    shot(&mut s, "empty");

    let files: Vec<PathBuf> = ["Rain loop", "Thunder", "Act One walk-in"]
        .iter()
        .map(|n| s.dir.path().join(format!("{n}.wav")))
        .collect();
    for file in &files {
        wav(file, 20.0);
    }
    s.drop_files(&files);
    s.until("the lengths", |s| s.store().durations.len() == 3);
    for key in [Key::Num5, Key::Num1, Key::Num2, Key::Num8] {
        s.key(Modifiers::COMMAND, key);
    }
    let first = s.row("1 \u{b7} Rain loop.wav").center();
    s.click_at(first, Modifiers::NONE);
    s.settle();
    shot(&mut s, "list");
    s.click("Triggers");
    shot(&mut s, "triggers");
    s.click("I/O");
    shot(&mut s, "io");
    s.click("Timing & Loops");
    shot(&mut s, "time-loops");
    s.key(Modifiers::NONE, Key::Space);
    s.advance(0.8);
    s.key(Modifiers::NONE, Key::Space);
    s.advance(3.0);
    s.click("Active Cues (2)");
    shot(&mut s, "playing");
    s.click("Show Mode");
    s.settle();
    shot(&mut s, "show-mode");
    s.click("Edit Mode");
    s.settle();
    s.click("Warnings");
    shot(&mut s, "warnings");
    s.key(Modifiers::COMMAND, Key::W);
    shot(&mut s, "question");
    s.click("Cancel");
    let launch = common::launch(s.dir.path());
    let pid = read_info(&launch.info_path()).unwrap().pid;
    SystemProcesses::new(launch).end(pid);
    s.until("the alarm", |s| s.shows("The engine crashed"));
    shot(&mut s, "alarm");
}

/// A show joined on another computer, both real: the page on the show computer once it has, the
/// window here, and what is said when the show closes there.
fn remote(folder: &Path, name: &str, theme: Theme) {
    use openlab_app::strings::{self, collab as words};
    let computer = |name: &str| {
        let look = Look {
            size: [1000.0, 760.0],
            theme,
            pictures: true,
            scale: 1.0,
        };
        let dir = tempfile::tempdir().unwrap();
        Screen::starting(common::launch_as(name, dir.path()), look, dir)
    };
    let shot = |s: &mut Screen, scene: &str| {
        s.frame();
        let path = folder.join(format!("{name}-remote-{scene}.png"));
        s.h.render().unwrap().save(&path).unwrap();
    };
    let (mut booth, mut laptop) = (computer("Booth"), computer("Laptop"));
    booth.click("New Workspace");
    booth.until("the workspace", |s| !s.h.state().windows().is_empty());
    booth.add_waits(&[30.0, 30.0]);
    booth.key(Modifiers::COMMAND, Key::Comma);
    booth.click(words::PAGE);
    booth.settle();
    booth.click(words::SHARE);
    booth.until("the port", |s| join_with(s).is_some());
    let (address, code) = join_with(&booth).unwrap();
    laptop.click(words::CONNECT_TITLE);
    let connect = &mut laptop.h.state_mut().connect;
    connect.address = address;
    connect.code = code;
    shot(&mut laptop, "connect");
    laptop.click(words::CONNECT);
    let let_in = words::of_computer(words::LET_VIEW, "Laptop");
    booth.until("the question", |s| s.shows(&let_in));
    laptop.until("that it waits", |s| s.shows(&words::waiting("Booth")));
    for _ in 0..60 {
        booth.frame();
    }
    shot(&mut booth, "asks");
    shot(&mut laptop, "waits");
    // It is on the page and over the footer.
    let at = booth.h.query_all_by_label(&let_in).next().unwrap();
    let at = at.rect().center();
    booth.click_at(at, Modifiers::NONE);
    laptop.until("the show", |s| !s.h.state().windows().is_empty());
    booth.until("the computer", |s| s.shows("Laptop"));
    shot(&mut booth, "page");
    shot(&mut laptop, "window");
    dots(&mut laptop);
    shot(&mut laptop, "dots");
    laptop.key(Modifiers::NONE, Key::Space);
    shot(&mut laptop, "refused");
    show_files(&mut booth, &mut laptop, shot);
    // The preferences beside a joined show are this computer's own.
    laptop.menu(strings::menu::FILE, strings::menu::PREFERENCES);
    laptop.until("the values", |s| {
        let machine = s.h.state().preferences.state.machine.as_ref();
        machine.is_some_and(|m| m.values.is_some())
    });
    shot(&mut laptop, "preferences");
    laptop.h.state_mut().preferences.open = false;
    laptop.menu(strings::menu::FILE, words::CONNECT_MENU);
    let booth_row = |s: &Screen| {
        let row = s.h.query_by_role_and_label(egui::Role::ListItem, "Booth");
        row.map(|n| n.rect().center())
    };
    laptop.until("Booth is listed", |s| booth_row(s).is_some());
    laptop.click_at(booth_row(&laptop).unwrap(), Modifiers::NONE);
    laptop.click(words::FORGET_HOST);
    shot(&mut laptop, "forget");
    laptop.h.state_mut().connect.forgetting = None;
    // Its engine ends with a goodbye: the show is closed there.
    booth.h.state_mut().client.end(true);
    laptop.until("the show is closed", |s| s.h.state().windows().is_empty());
    shot(&mut laptop, "ended");
}

/// Seven people with the first cue selected, chosen here too, and three with the second.
fn dots(laptop: &mut Screen) {
    use openlab_core::protocol::{PersonSelection, ServerMessage};
    let row = laptop.row("1 \u{b7} cue 1").center();
    laptop.click_at(row, Modifiers::NONE);
    let ids = laptop.window().rows.all().iter().map(|r| r.cue);
    let ids: Vec<_> = ids.collect();
    let people = (0u8..7).map(|i| PersonSelection {
        person: u64::from(i),
        name: (i > 0).then(|| format!("Computer {i}")),
        colour: i,
        cues: ids[..if i < 3 { 2 } else { 1 }].to_vec(),
    });
    let people = people.collect();
    let key = laptop.window().key;
    let doc = laptop.h.state_mut().client.doc_mut(key).unwrap();
    doc.receive(ServerMessage::Selections { people });
    laptop.frame();
}

/// Choosing a sound cue's file from the show folder: nothing there, the list, and the list while
/// the show computer is in Show Mode.
fn show_files(booth: &mut Screen, laptop: &mut Screen, shot: impl Fn(&mut Screen, &str)) {
    use openlab_app::strings::{CANCEL, CHOOSE, collab as words};
    let folder = booth.dir.path().to_owned();
    let window = booth.window().key;
    let client = &mut booth.h.state_mut().client;
    let path = folder.join("Demo.openlab");
    client.tell(
        window,
        Request::SaveAs {
            path: path.to_str().unwrap().to_owned(),
        },
    );
    let guest = booth.store().collaboration.as_ref().unwrap().guests[0].clone();
    let rights = CollabRights {
        view: true,
        edit: true,
        control: false,
    };
    let key = guest.key;
    let client = &mut booth.h.state_mut().client;
    client.tell(
        window,
        Request::SetGuestRights {
            key,
            rights: rights.into(),
        },
    );
    booth.settle();
    laptop.until("Edit", |s| {
        let doc = s.h.state().client.doc(s.window().key).unwrap();
        doc.edit_refusal().is_none() && s.store().document.path.is_some()
    });
    let kind = laptop.store().workspace();
    let mut cue = openlab_app::cues::new_cue("audio", kind, None).unwrap();
    cue.name = "Weather".into();
    let id = cue.id;
    let at = Position {
        list: laptop.window().list,
        parent: None,
        index: 2,
    };
    let add = |cue| Command::AddCue {
        at: at.clone(),
        cue,
        auto_number: true,
    };
    laptop.edit(add(cue.clone()));
    laptop.until("the cue", |s| s.store().cue(id).is_some());
    let window_key = laptop.window().key;
    let app = laptop.h.state_mut();
    app.window_mut(window_key).unwrap().selection.set(id);
    laptop.frame();
    laptop.click(CHOOSE);
    laptop.until("nothing", |s| s.shows(words::FILES_NONE_AUDIO));
    shot(laptop, "files-none");
    laptop.click(CANCEL);

    for (n, name) in [
        "Preshow.wav",
        "Act 1/Rain on the roof, long version with thunder.wav",
        "Act 1/Rain.wav",
        "Act 1/Thunder.wav",
        "Act 2/Birds.wav",
        "Act 2/Doors/Bell.wav",
        "Act 2/Doors/Slam.wav",
    ]
    .iter()
    .enumerate()
    {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        wav(&file, 1.0 + n as f64);
    }
    // One is a cue's already, so its length is known.
    if let CueKind::Audio { media, .. } = &mut cue.kind {
        *media = Some(MediaRef::new("Act 1/Rain.wav"));
    }
    (cue.id, cue.name) = (common::cue_id(78), String::new());
    laptop.edit(add(cue));
    // The show computer's engine reads the file as its own app goes on.
    while !(laptop.store().durations.values()).any(|d| d.file.is_some()) {
        for s in [&mut *booth, &mut *laptop] {
            s.frame();
            s.wait();
        }
    }
    laptop.click(CHOOSE);
    laptop.until("the files", |s| s.shows("Thunder.wav"));
    laptop.click("Act 1/Thunder.wav");
    shot(laptop, "files");
    let client = &mut booth.h.state_mut().client;
    client.tell(window, Request::SetShowMode { on: true });
    booth.settle();
    laptop.until("Show Mode", |s| s.store().document.show_mode);
    shot(laptop, "files-show-mode");
}

/// The address and code to join with, once the show is shared.
fn join_with(s: &Screen) -> Option<(String, String)> {
    let code = s.store().collaboration.as_ref()?.code.as_ref()?;
    let port = (s.store().log.iter())
        .find_map(|(_, e)| Some(e.message.split_once("can join on port ")?.1.to_owned()))?;
    let code = openlab_app::strings::collab::code(&code.code);
    Some((format!("127.0.0.1:{port}"), code))
}

/// Each tab of the inspector, for each type of cue.
fn inspector(folder: &Path, name: &str, size: [f32; 2], theme: Theme) {
    let look = Look {
        size,
        theme,
        pictures: true,
        scale: 1.0,
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    let shot = |s: &mut Screen, scene: &str| {
        s.settle();
        s.frame();
        let path = folder.join(format!("{name}-tab-{scene}.png"));
        s.h.render().unwrap().save(&path).unwrap();
    };
    s.click("New Workspace");
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    let file = s.dir.path().join("Storm.wav");
    wav(&file, 20.0);
    s.drop_files(&[file]);
    s.until("the length", |s| !s.store().durations.is_empty());
    let first = s.row("1 \u{b7} Storm.wav").center();
    s.click_at(first, Modifiers::NONE);
    let tabs: &[(&str, &[(&str, &str)])] = &[
        (
            "",
            &[
                ("I/O", "audio-io"),
                ("Timing & Loops", "audio-time-loops"),
                ("Levels", "audio-levels"),
                ("Trim", "audio-trim"),
            ],
        ),
        (
            "Fade",
            &[
                ("Curve", "fade-curve"),
                ("Levels", "fade-levels"),
                ("Audio FX", "fade-audio-fx"),
            ],
        ),
        ("Group", &[("Mode", "group-mode")]),
        ("Load", &[("Load Time", "load")]),
        ("Target", &[("New Target", "target")]),
        ("Devamp", &[("Settings", "devamp")]),
        ("Network", &[("Settings", "network")]),
        ("Timecode", &[("Settings", "timecode")]),
        (
            "Video",
            &[
                ("I/O", "video-io"),
                ("Geometry", "video-geometry"),
                ("Timing & Loops", "video-time-loops"),
            ],
        ),
        (
            "Text",
            &[
                ("I/O", "text-io"),
                ("Geometry", "text-geometry"),
                (openlab_app::strings::TEXT_TAB, "text-style"),
            ],
        ),
        ("Fade", &[("Geometry", "fade-geometry")]),
    ];
    for (add, tabs) in tabs {
        if !add.is_empty() {
            s.click(add);
            s.settle();
        }
        for (tab, scene) in *tabs {
            // The inspector's tab, not a toolbar button of the same name.
            let at =
                s.h.get_by_role_and_label(eframe::egui::Role::Tab, tab)
                    .rect()
                    .center();
            s.click_at(at, Modifiers::NONE);
            shot(&mut s, scene);
        }
    }
    // A Text cue in custom placement, and the properties of one pasted onto a Fade's.
    let text = s.row_names()[s.row_names().len() - 2].clone();
    let at = s.row(&text).center();
    s.click_at(at, Modifiers::NONE);
    s.click("Geometry");
    let placement =
        s.h.get_by_role_and_label(eframe::egui::Role::ComboBox, "Placement")
            .rect();
    s.click_at(placement.center(), Modifiers::NONE);
    s.click("Custom");
    shot(&mut s, "text-geometry-custom");
    s.copy();
    s.menu("Edit", "Paste Properties\u{2026}");
    s.paste();
    shot(&mut s, "paste-properties");
}

/// Opens the MIDI cue's message-type pop-up.
fn pick_message(s: &mut Screen) {
    use egui_kittest::kittest::Queryable as _;
    let at =
        s.h.get_by_role_and_label(eframe::egui::Role::ComboBox, "Message")
            .rect()
            .center();
    s.click_at(at, Modifiers::NONE);
}

/// The Levels tab of a cue while it sounds, and again once it has stopped and the bars fall.
fn levels_playing(folder: &Path, name: &str, size: [f32; 2], theme: Theme) {
    let look = Look {
        size,
        theme,
        pictures: true,
        scale: 1.0,
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    s.click("New Workspace");
    s.until("the workspace", |s| !s.h.state().windows().is_empty());
    let file = s.dir.path().join("Storm.wav");
    wav(&file, 20.0);
    let next = s.dir.path().join("Rain.wav");
    wav(&next, 20.0);
    s.drop_files(&[file, next]);
    s.until("the lengths", |s| s.store().durations.len() == 2);
    let first = s.row("1 \u{b7} Storm.wav").center();
    s.click_at(first, Modifiers::NONE);
    s.click("Levels");
    s.key(Modifiers::NONE, Key::Space);
    s.advance(0.5);
    s.click_at(first, Modifiers::NONE);
    s.advance(0.2);
    s.frame();
    s.h.render()
        .unwrap()
        .save(folder.join(format!("{name}-tab-audio-levels-playing.png")))
        .unwrap();
}
