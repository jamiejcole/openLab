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
use eframe::egui::{Key, Modifiers, Theme};
use egui_kittest::kittest::Queryable as _;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};

fn main() {
    let folder = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("the folder for the pictures"),
    );
    std::fs::create_dir_all(&folder).unwrap();
    // A second argument, `settings`, draws only Workspace Settings and the tool windows.
    let only_settings = std::env::args().nth(2).as_deref() == Some("settings");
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
    use openlab_app::strings::{self, settings as words};
    use openlab_app::ui::actions::Action;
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
    s.key(Modifiers::COMMAND, Key::Comma);
    // A MIDI cue in each of its three message types, and a MIDI trigger.
    s.click("MIDI");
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
        (words::PAGE_KEYS, "keys"),
        (words::PAGE_OSC_CONTROLS, "osc-controls"),
        (words::PAGE_MIDI_CONTROLS, "midi-controls"),
        (words::PAGE_MIDI_OUTPUTS, "midi-outputs"),
        (words::PAGE_TEMPLATES, "templates"),
        (words::PAGE_VIDEO, "video"),
        (words::PAGE_VIDEO_OUTPUTS, "routing"),
        (words::PAGE_NETWORK, "network"),
        (words::PAGE_OSC, "osc"),
        (words::PAGE_AUDIO, "audio"),
    ] {
        s.click(page);
        s.settle();
        shot(&mut s, scene);
    }
    // The patch editor, metering a cue that plays.
    s.until("the patches", |s| s.window().settings.mappings.is_some());
    s.click(words::EDIT);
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
    s.click(words::EDIT);
    shot(&mut s, "stage-editor");
    s.key(Modifiers::COMMAND, Key::Comma);
    s.menu(strings::MENU_FILE, strings::action(Action::Preferences));
    s.until("the preferences", |s| !s.shows(words::ASKING));
    shot(&mut s, "preferences");
    s.menu(words::MENU_TOOLS, strings::action(Action::PreshowCheck));
    s.until("the report", |s| {
        s.window()
            .settings
            .preshow
            .as_ref()
            .is_some_and(Option::is_some)
    });
    shot(&mut s, "preshow");
    s.menu(words::MENU_TOOLS, strings::action(Action::FindMissing));
    shot(&mut s, "missing");
    s.menu(words::MENU_TOOLS, strings::action(Action::Overrides));
    shot(&mut s, "overrides");
    s.key(Modifiers::COMMAND, Key::F);
    s.type_text("over");
    s.key(Modifiers::NONE, Key::Enter);
    shot(&mut s, "find");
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
