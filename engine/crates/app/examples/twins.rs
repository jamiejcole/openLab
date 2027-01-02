// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::indexing_slicing
)]

//! Runs one of the macOS app's scenario files (`mac/scenarios/*.json`) on this app, so the two
//! can be put side by side: `cargo run -p openlab-app --example twins -- SCENARIO.json OUT [SCALE]`.
//! Writes `OUT/<nn>-<shot>.png`, numbered as the Mac's runner numbers them, and `OUT/steps.log`.
//! A step this app has no counterpart for is logged as skipped and the run goes on. SCALE (1 or 2,
//! default 2) is pixels per point, as the Mac's shots are drawn at 2.

#[path = "../tests/common/mod.rs"]
mod common;

#[path = "twins/controls.rs"]
mod controls;

#[path = "twins/remote.rs"]
mod remote;
#[path = "twins/templates.rs"]
mod templates;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{Look, Screen, wav};
use eframe::egui::{self, Key, Modifiers, Role, Theme, pos2, vec2};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use openlab_app::strings::{self, settings as words};
use openlab_app::ui::actions::Action;
use openlab_app::ui::window::{MENU_BAR, MIN_SIZE};
use serde_json::Value;

/// The cue list's rows are list items too: an effect's is named by its kind, or as the test
/// shows name the one openLab lacks.
fn is_effect_row(label: &str) -> bool {
    label.starts_with("A plug-in")
        || openlab_core::EffectKind::ALL
            .into_iter()
            .any(|k| label == openlab_app::strings::effects::kind(k))
}

/// Whether `label` names the setting `key` of any effect.
fn is_effect_param(label: &str, key: &str) -> bool {
    openlab_core::EffectKind::ALL
        .into_iter()
        .any(|k| k.params().iter().any(|p| p.key == key) && label == fx_param(k, key))
}

fn fx_param(kind: openlab_core::EffectKind, key: &str) -> String {
    openlab_app::strings::effects::param(kind, key)
}

/// The Mac's identifiers of the effects tabs and windows.
fn is_effect_id(id: &str) -> bool {
    id == "fade-effects-take"
        || ["effect-", "video-fx-", "video-effect-", "fade-video-fx-"]
            .iter()
            .any(|start| id.starts_with(start))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let scenario = PathBuf::from(args.next().expect("the scenario file"));
    let out = PathBuf::from(args.next().expect("the folder for the pictures"));
    let scale: f32 = args.next().map_or(2.0, |s| s.parse().expect("a scale"));
    std::fs::create_dir_all(&out).unwrap();
    let text = std::fs::read_to_string(&scenario).unwrap();
    let plan: Value = serde_json::from_str(&text).unwrap();
    let mut run = Run::start(&plan, scenario.parent().unwrap(), &out, scale);
    for step in plan["steps"].as_array().cloned().unwrap_or_default() {
        run.step(&step);
    }
    std::fs::write(out.join("steps.log"), &run.log).unwrap();
    print!("{}", run.log);
}

/// The app's window for a size a scenario gives, which is of the Mac window's inside: here the menu
/// bar is inside too, and no window is smaller than the system lets the operator make it.
fn window_size(width: f32, height: f32) -> [f32; 2] {
    vec2(width, height + MENU_BAR).max(MIN_SIZE).into()
}

struct Run<'a> {
    s: Screen,
    /// The computer's desktops, a stand-in's.
    desktops: std::sync::Arc<common::Desktops>,
    out: &'a Path,
    shots: usize,
    log: String,
    /// What the steps act on: the workspace window, or the settings window over it.
    focus: String,
    /// The effect windows already given their sizes.
    sized: std::collections::HashSet<openlab_app::ui::tool_window::Which>,
    /// The window's size, appearance and scale, for an app started again.
    look: ([f32; 2], Theme, f32),
}

impl<'a> Run<'a> {
    fn start(plan: &Value, base: &Path, out: &'a Path, scale: f32) -> Self {
        let theme = match plan["appearance"].as_str() {
            Some("light") => Theme::Light,
            _ => Theme::Dark,
        };
        let size = window_size(
            plan["window"]["width"].as_f64().unwrap_or(1200.0) as f32,
            plan["window"]["height"].as_f64().unwrap_or(800.0) as f32,
        );
        let look = Look {
            size,
            theme,
            pictures: true,
            scale,
        };
        let dir = tempfile::tempdir().unwrap();
        let steps = plan["steps"].as_array();
        let collaborates = steps.is_some_and(|s| s.iter().any(|s| s.get("receive").is_some()));
        let mut launch = if collaborates {
            common::launch_as("Booth", dir.path())
        } else {
            common::launch(dir.path())
        };
        if let Some(displays) = plan["displays"].as_str() {
            launch
                .arguments
                .extend(["--virtual-displays".into(), displays.into()]);
        }
        // The computer's settings (which display each output route is on), as the Mac's runner
        // gives them to the engine it starts.
        if let Some(settings) = plan.get("settings") {
            let file = dir.path().join("openLab/settings.json");
            std::fs::create_dir_all(dir.path().join("openLab")).unwrap();
            std::fs::write(file, settings.to_string()).unwrap();
        }
        let mut s = Screen::starting(launch, look, dir);
        let desktops = common::Desktops::stand_in(&mut s);
        let mut log = String::new();
        match plan["show"].as_str().unwrap_or("new") {
            "new" => {
                s.click("New Workspace");
                s.until("the workspace", |s| !s.h.state().windows().is_empty());
            }
            show => {
                let file = open_copy(&mut s, show, base, plan);
                // The engine looks at the show's media after it opens: each file is read or
                // missing (its warning) before the first step, as the Mac's runner waits.
                s.until("the media looked at", media_looked_at);
                writeln!(log, "show {show} from {}", file.display()).unwrap();
            }
        }
        s.settle();
        Self {
            s,
            desktops,
            out,
            shots: 0,
            log,
            focus: "workspace".into(),
            sized: Default::default(),
            look: (size, theme, scale),
        }
    }

    fn note(&mut self, line: String) {
        self.log.push_str(&line);
        self.log.push('\n');
    }

    fn skip(&mut self, step: &Value, why: &str) {
        self.note(format!("skip {step}: {why}"));
    }

    fn step(&mut self, step: &Value) {
        let Some((action, value)) = step.as_object().and_then(|o| {
            let keys = [
                "select",
                "tab",
                "key",
                "advance",
                "resize",
                "shot",
                "click",
                "focus",
                "tool",
                "menu_bar",
                "type",
                "list",
                "row_menu",
                "list_menu",
                "midi",
                "mtc",
                "input",
                "device",
                "cue_prompt",
                "delete_list",
                "confirm",
                "paste_properties",
                "open_menu",
                "choose",
                "hover",
                "menu_command",
                "scroll",
                "magnify",
                "double_click",
                "drag",
                "engine",
                "find_missing_files",
                "tile_menu",
                "set_media",
                "remove_stage",
                "receive",
                "find_state",
                "update",
                "active_row",
                "sidebar_width",
            ];
            keys.iter()
                .find_map(|k| o.get(*k).map(|v| (k.to_string(), v.clone())))
        }) else {
            return self.skip(step, "no step this runner knows");
        };
        if self.remote_step(step, &action, &value) || self.tool_step(&action, &value) {
            return;
        }
        match action.as_str() {
            "shot" => self.shot(value.as_str().unwrap_or("shot")),
            "advance" => {
                self.s.advance(value.as_f64().unwrap_or(0.1));
                self.note(format!("advance {value}"));
            }
            "resize" => {
                let [w, h] = window_size(
                    value[0].as_f64().unwrap() as f32,
                    value[1].as_f64().unwrap() as f32,
                );
                self.s.h.set_size(vec2(w, h));
                self.s.frame();
                self.s.frame();
                self.note(format!("resize {w}x{h}"));
            }
            "select" => self.select(&value),
            "active_row" => self.active_row(step, value.as_str().unwrap_or("")),
            "sidebar_width" => self.sidebar_width(step, value.as_f64().unwrap_or(280.0) as f32),
            "list" => self.choose_list(step, value.as_str().unwrap_or("")),
            "mtc" => self.mtc(step, value.as_str().unwrap_or("")),
            "click" if value == "inspector-tab-list-timecode" => {
                let at = self
                    .s
                    .h
                    .query_by_role_and_label(Role::Tab, strings::timecode::TAB)
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note("the list's Timecode tab".into());
                    }
                    None => self.skip(step, "no Timecode tab"),
                }
            }
            "type" | "choose" | "click"
                if value
                    .as_str()
                    .is_some_and(|v| v.starts_with("inspector-timecode-trigger-")) =>
            {
                self.timecode_trigger(step, &action, value.as_str().unwrap_or(""));
            }
            "confirm" if matches!(value.as_str(), Some("delete_template" | "replace_template")) => {
                self.confirm_template(step, value == "replace_template");
            }
            "tab" => self.tab(step, value.as_str().unwrap_or("")),
            "key" => self.key(step, value.as_str().unwrap_or("")),
            "click" if self.status_step("click", value.as_str().unwrap_or("")) => {}
            "click" => self.click(step, value.as_str().unwrap_or("")),
            "focus" => self.focus(step, value.as_str().unwrap_or("")),
            "update" => self.update(value.as_str().unwrap_or("")),
            "tool" if value == "load_to_time" => self.act(Action::LoadToTime),
            "tool" if value == "find" => self.act(Action::Find),
            "tool" if value == "always_audition" => self.act(Action::AlwaysAudition),
            "tool" if value == "black_out_desktops" => {
                self.close_menu();
                self.menu(strings::menu::TOOLS, strings::menu::BLACK_OUT_DESKTOPS);
                self.s.until("the desktops are black", |s| {
                    s.h.state().desktop.can_restore()
                });
            }
            "tool" if value == "restore_desktops" => {
                self.menu(strings::menu::TOOLS, strings::menu::RESTORE_DESKTOPS);
                self.s.until("the desktops changed", |s| {
                    s.h.state().desktop.can_black_out()
                });
            }
            "tool" if value == "desktop_by_hand_and_one_lost" => {
                // A picture given by hand turns the pictures of all displays on again.
                let mut state = self.desktops.state.lock().unwrap();
                state.pictures = true;
                state.displays[1].lost = true;
            }
            "menu_bar" => {
                self.close_menu();
                self.s.click(value.as_str().unwrap_or(""));
                let path = step["path"].as_array().cloned().unwrap_or_default();
                let path: Vec<&str> = path.iter().filter_map(Value::as_str).collect();
                if !path.is_empty() {
                    self.s.choose_in_menu(&path);
                }
                self.note(format!("menu bar {value} {}", step["path"]));
            }
            "type" if value == "find-field" => {
                self.s.type_text(step["text"].as_str().unwrap_or(""));
                self.s.settle();
                self.note(format!("type find {}", step["text"]));
            }
            "type" if value == "load-time-field" => {
                let field = (self.s.h)
                    .query_by_role_and_label(Role::TextInput, strings::LOAD_BAR_FIELD)
                    .map(|n| n.rect().center());
                let Some(at) = field else {
                    return self.skip(step, "the bar is not open");
                };
                self.s.click_at(at, Modifiers::NONE);
                self.s.key_down(Modifiers::COMMAND, Key::A, false);
                self.s.type_text(step["text"].as_str().unwrap_or(""));
                self.s.key(Modifiers::NONE, Key::Enter);
                self.note(format!("type load time {}", step["text"]));
            }
            "engine" if value == "stop" => {
                let launch = common::launch(self.s.dir.path());
                if let Ok(info) = openlab_app::processes::read_info(&launch.info_path()) {
                    use openlab_app::processes::{Processes as _, SystemProcesses};
                    SystemProcesses::new(launch).end(info.pid);
                }
                let (headline, _) =
                    strings::alarm(&openlab_app::supervisor::Alarm::EngineStopped {
                        crashed: true,
                    });
                self.s.until("the alarm", |s| s.shows(headline));
                self.note("engine stop".into());
            }
            "menu_command" => match value.as_str() {
                Some("undo") => self.act(Action::Undo),
                Some("redo") => self.act(Action::Redo),
                _ => self.skip(step, "no such command here"),
            },
            "find_missing_files" => {
                let folder = step["folder"].as_str().unwrap_or("found");
                let dir = self.s.dir.path().join(folder);
                for file in value.as_array().cloned().unwrap_or_default() {
                    let path = dir.join(file.as_str().unwrap_or("x.wav"));
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    wav(&path, 1.0);
                }
                self.act(Action::FindMissing);
                self.s.picks.borrow_mut().push_back(dir);
                self.s.click(strings::MISSING_CHOOSE);
                self.s.settle();
                self.focus = "missing".into();
                self.note(format!("find missing files in {folder}"));
            }
            "paste_properties" => {
                let number = value.as_str().unwrap_or("");
                self.select(&Value::String(number.into()));
                self.s.copy();
                self.act(Action::PasteProperties);
                self.s.paste();
            }
            "midi" => {
                let name = step["name"].as_str().unwrap_or("MIDI");
                match value.as_str() {
                    Some("plug") => self.s.plug(name, step["output"].as_bool() == Some(true)),
                    Some("unplug") => self.s.unplug(name),
                    Some("play") => {
                        let bytes = step["bytes"].as_array().cloned().unwrap_or_default();
                        let byte = |b: &Value| b.as_u64().and_then(|b| u8::try_from(b).ok());
                        let bytes: Vec<u8> = bytes.iter().filter_map(byte).collect();
                        self.s.play(name, &bytes);
                    }
                    _ => return self.skip(step, "MIDI step"),
                }
                self.s.advance(0.1);
                self.note(format!("midi {value} {name}"));
            }
            "input" => self.input(step, value.as_str().unwrap_or("")),
            "hover" if value == "cue-list" => self.hover_row(step),
            "open_menu"
                if value.as_str().is_some_and(|v| {
                    v.starts_with("inspector-mic-") || v.starts_with("settings-inputs-device-")
                }) =>
            {
                self.open_mic_menu(step, value.as_str().unwrap_or(""));
            }
            "choose"
                if value
                    .as_str()
                    .is_some_and(|v| v.starts_with("inspector-mic-")) =>
            {
                self.choose_mic(step, value.as_str().unwrap_or(""));
            }
            "type" | "drag" | "open_menu" | "choose" | "scroll"
                if value.as_str().is_some_and(is_effect_id) =>
            {
                self.effect_step(step, &action, value.as_str().unwrap_or(""));
            }
            "type" | "double_click" | "drag" | "open_menu" | "choose" | "magnify" | "scroll"
                if value.as_str().is_some_and(|v| {
                    v.starts_with("time-loops-") || v == "inspector-midi-patch"
                }) =>
            {
                self.time_loops(step, &action, value.as_str().unwrap_or(""));
            }
            "scroll" if value == "patch-editor-matrix" => {
                // The caption over the row labels stays in place however far the boxes scroll.
                let at = (self.s.drawn_words().into_iter())
                    .find(|(w, ..)| w == openlab_app::strings::settings::ROUTING_CUE_OUTPUTS);
                match at {
                    Some((_, at, _)) => self.wheel(step, at + vec2(0.0, 30.0)),
                    None => self.skip(step, "the routing is not shown"),
                }
            }
            "scroll" if value == "patch-editor-cue-outputs" => {
                let editor = tool_shots::which(&self.s, "patch-editor");
                match editor.and_then(|which| tool_shots::frame(&self.s, which)) {
                    Some(frame) => self.wheel(step, frame.center()),
                    None => self.skip(step, "the patch editor is not open"),
                }
            }
            "scroll" if value == "levels-board" || value == "trim-board" => self.scroll_board(step),
            "row_menu" => {
                let number = value.as_str().unwrap_or("");
                let rows = self.s.row_names().into_iter();
                let Some(row) = { rows }.find(|r| r.starts_with(&format!("{number} \u{b7} ")))
                else {
                    return self.skip(step, "no such row");
                };
                self.s.key(Modifiers::NONE, Key::Escape);
                self.s.right_click_at(self.s.row(&row).center());
                let path = step["path"].as_array().cloned().unwrap_or_default();
                let path: Vec<&str> = path.iter().filter_map(Value::as_str).collect();
                self.s.choose_in_menu(&path);
                self.note(format!("row menu {number} {}", step["path"]));
            }
            "set_media" => self.set_media(step, value.as_str().unwrap_or("")),
            "tile_menu" => {
                let at = value.as_str().and_then(tile_at);
                match at.and_then(|(row, column)| self.tile(row, column)) {
                    Some(rect) => {
                        self.s.right_click_at(rect.center());
                        self.note(format!("tile menu {value}"));
                    }
                    None => self.skip(step, "no such tile drawn"),
                }
            }
            "type" if inspector_field(value.as_str()).is_some() => {
                let name = inspector_field(value.as_str()).unwrap_or_default();
                let at = (self.s.h)
                    .query_by_role_and_label(Role::TextInput, name)
                    .map(|n| n.rect().center());
                let Some(at) = at else {
                    return self.skip(step, "the field is not shown");
                };
                self.s.click_at(at, Modifiers::NONE);
                self.typed(step);
            }
            _ if self.status_step(&action, value.as_str().unwrap_or("")) => {}
            _ if self.control_step(step, &action, value.as_str().unwrap_or("")) => {}
            _ => self.skip(step, "no counterpart in this app's runner"),
        }
    }

    /// The pointer on the Active Cues row of the cue numbered `number`, `at` a part of the way
    /// along the row: over it, pressed, dragged or let go.
    fn active_row(&mut self, step: &Value, number: &str) {
        fn find<'a>(cues: &'a [openlab_core::Cue], number: &str) -> Option<&'a openlab_core::Cue> {
            cues.iter().find_map(|c| {
                if c.number.as_deref() == Some(number) {
                    return Some(c);
                }
                find(c.children(), number)
            })
        }
        let store = self.s.store();
        let mut lists = store.workspace().cue_lists.iter();
        let title = lists
            .find_map(|l| find(&l.cues, number))
            .map(|cue| openlab_app::cues::title(store, cue));
        let Some(title) = title else {
            return self.skip(step, "no such cue");
        };
        let cell = self.s.scrub_cell(&title);
        let to = Screen::along(cell, step["at"].as_f64().unwrap_or(0.5) as f32);
        let mouse = step["mouse"].as_str().unwrap_or("");
        match mouse {
            "hover" => self.s.point(to),
            "press" => self.s.button(to, true),
            "drag" => self.s.point(to),
            "release" => {
                self.s.button(to, false);
                self.s.settle();
            }
            _ => return self.skip(step, "no such use of the mouse"),
        }
        let line = self.s.scrub_line(&title);
        let words = self.s.active_words(&title);
        self.note(format!(
            "active_row {number} {mouse}: line {line:?}, reads {words:?}"
        ));
    }

    /// The sidebar's divider dragged until it is `width` points wide.
    fn sidebar_width(&mut self, step: &Value, width: f32) {
        // The sidebar's left edge is 10 points left of its first tab.
        let tab = (self.s.h)
            .query_all_by_label_contains("Cue List")
            .find(|n| {
                let label = n.accesskit_node().label();
                label.is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit()))
            })
            .map(|n| n.rect());
        let Some(tab) = tab else {
            return self.skip(step, "the sidebar is not drawn");
        };
        let right = self.s.h.ctx.content_rect().right();
        // Level with the tabs: the inspector spans the window under the sidebar.
        let from = pos2(tab.left() - 11.0, tab.center().y);
        let to = pos2(right - width, tab.center().y);
        self.s.button(from, true);
        self.s.point(to);
        self.s.button(to, false);
        self.s.settle();
        self.note(format!("sidebar_width {width}"));
    }

    /// A wheel over a Levels or Trim tab's board, which scrolls only when it is taller than the
    /// tab: the pointer goes over the main level's column, inside the board's vertical bar's span.
    fn scroll_board(&mut self, step: &Value) {
        let main = self
            .s
            .h
            .query_by_role_and_label(Role::SpinButton, strings::LEVEL_MAIN_NAME)
            .map(|n| n.rect());
        let Some(main) = main else {
            return self.skip(step, "no board on this tab");
        };
        // Under the inspector's tabs: the cue list's bar is above them.
        let Some(tabs) = self
            .s
            .h
            .query_by_role_and_label(Role::Tab, "Levels")
            .map(|t| t.rect().bottom())
        else {
            return self.skip(step, "no Levels tab");
        };
        let bar = self
            .s
            .h
            .get_all_by_role(Role::ScrollBar)
            .map(|n| n.rect())
            .find(|b| b.height() > b.width() && b.left() > main.right() && b.top() >= tabs);
        let Some(bar) = bar else {
            return self.skip(step, "the board fits its tab: no scroll bar");
        };
        self.wheel(step, pos2(main.center().x, bar.center().y));
    }

    /// The wheel turned by the step's `dx` and `dy` with the pointer at `at`.
    fn wheel(&mut self, step: &Value, at: egui::Pos2) {
        let dx = step["dx"].as_f64().unwrap_or(0.0) as f32;
        let dy = step["dy"].as_f64().unwrap_or(0.0) as f32;
        self.s.h.hover_at(at);
        // A mouse wheel's step, then its end: no trackpad bounce past the board's ends.
        for (delta, phase) in [
            (vec2(dx, dy), egui::TouchPhase::Move),
            (vec2(0.0, 0.0), egui::TouchPhase::End),
        ] {
            self.s.h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers: Modifiers::NONE,
                phase,
                source: egui::MouseWheelSource::Wheel,
            });
            self.s.frame();
        }
        for _ in 0..30 {
            self.s.frame();
        }
        self.s.settle();
        self.note(format!("scroll {} {dx} {dy}", step["scroll"]));
    }

    /// A cue list chosen in the sidebar by its name: the inspector shows the list.
    /// With the sidebar hidden, as the Mac's runner picks a list without it, the sidebar is
    /// shown for the pick and hidden again.
    fn choose_list(&mut self, step: &Value, name: &str) {
        let find = |s: &Screen| {
            (s.h)
                .query_by_role_and_label(Role::ListItem, name)
                .map(|n| n.rect().center())
        };
        let mut shown = false;
        if find(&self.s).is_none() {
            self.act(Action::ToggleSidebar);
            shown = true;
        }
        let at = find(&self.s);
        if let Some(at) = at {
            self.s.click_at(at, Modifiers::NONE);
            self.s.settle();
        }
        if shown {
            self.act(Action::ToggleSidebar);
        }
        match at {
            Some(_) => self.note(format!("list {name}")),
            None => self.skip(step, "no such list in the sidebar"),
        }
    }

    /// MIDI timecode from a virtual input, as the Mac's runner sends it.
    fn mtc(&mut self, step: &Value, device: &str) {
        let format = step.get("rate").cloned().map_or(
            Ok(openlab_core::TimecodeFormat::Fps30Nd),
            serde_json::from_value,
        );
        let Ok(format) = format else {
            return self.skip(step, "not a rate this app's lists read");
        };
        let from = step["from"].as_str().unwrap_or("0:00:00:00");
        let seconds = step["seconds"].as_f64().unwrap_or(1.0);
        let full = step["full"].as_bool().unwrap_or(true);
        self.s.mtc(device, from, format, seconds, full);
        self.note(format!("mtc from {device}: {from} for {seconds} s"));
    }

    /// The Triggers tab's timecode row: its time typed, its format chosen, its Capture.
    fn timecode_trigger(&mut self, step: &Value, action: &str, id: &str) {
        use strings::timecode as tc;
        let (role, name) = match id {
            "inspector-timecode-trigger-time" => (Role::TextInput, tc::TRIGGER_TIME),
            "inspector-timecode-trigger-format" => (Role::ComboBox, tc::TRIGGER_FORMAT),
            "inspector-timecode-trigger-capture" => (Role::Button, tc::CAPTURE_NAME),
            "inspector-timecode-trigger-enabled" => (Role::CheckBox, tc::TRIGGER_ON),
            _ => return self.skip(step, "no counterpart for this control"),
        };
        let at = self
            .s
            .h
            .query_by_role_and_label(role, name)
            .map(|n| n.rect().center());
        let Some(at) = at else {
            return self.skip(step, "the control is not drawn");
        };
        self.s.click_at(at, Modifiers::NONE);
        self.s.settle();
        match action {
            "type" => {
                self.s.key(Modifiers::COMMAND, Key::A);
                self.s.type_text(step["text"].as_str().unwrap_or(""));
                self.s.key(Modifiers::NONE, Key::Enter);
                self.s.settle();
            }
            "choose" => {
                let item = step["item"].as_str().unwrap_or("");
                let item = match item {
                    "Real time" => tc::TRIGGER_REAL_TIME,
                    "Timecode" | "Frames" => tc::TRIGGER_FRAMES,
                    other => other,
                };
                let at = self
                    .s
                    .h
                    .query_by_role_and_label(Role::Button, item)
                    .map(|n| n.rect().center());
                let Some(at) = at else {
                    return self.skip(step, "the menu has no such item");
                };
                self.s.click_at(at, Modifiers::NONE);
                self.s.settle();
            }
            _ => {}
        }
        self.note(format!("{action} {id} {}", step["text"]));
    }

    /// A virtual audio input plugged in or out, or the microphone access the system gives.
    fn input(&mut self, step: &Value, what: &str) {
        use openlab_core::protocol::Request;
        let name = step["name"].as_str().unwrap_or("Input").to_owned();
        let asked = match what {
            "plug" => Request::InputPlug {
                name: name.clone(),
                channels: step["channels"].as_u64().unwrap_or(2) as u16,
            },
            "unplug" => Request::InputUnplug { name: name.clone() },
            "access" => {
                let access = match step["access"].as_str() {
                    Some("denied") => openlab_core::MicrophoneAccess::Denied,
                    Some("undetermined") => openlab_core::MicrophoneAccess::Undetermined,
                    _ => openlab_core::MicrophoneAccess::Granted,
                };
                Request::InputAccess { access }
            }
            _ => return self.skip(step, "no such input step"),
        };
        if let Err(e) = self.s.request(asked) {
            return self.skip(step, &format!("refused: {e:?}"));
        }
        self.s.advance(0.1);
        self.note(format!("input {what} {name}"));
    }

    /// The pointer rests on a row of the list, at a fraction of its width and height, until its
    /// tooltip shows.
    fn hover_row(&mut self, step: &Value) {
        let wanted = step["row"].as_str().unwrap_or("");
        let row = self
            .s
            .row_names()
            .into_iter()
            .find(|t| t.split(" \u{b7} ").next() == Some(wanted));
        let Some(title) = row else {
            return self.skip(step, "no such row");
        };
        let rect = self.s.row(&title);
        let at = &step["at"];
        let x = at[0].as_f64().unwrap_or(0.5) as f32;
        let y = at[1].as_f64().unwrap_or(0.5) as f32;
        let over = egui::pos2(
            rect.left() + rect.width() * x,
            rect.top() + rect.height() * y,
        );
        self.s.h.hover_at(over);
        // egui's tooltip waits half a second of the app's clock.
        for _ in 0..45 {
            self.s.frame();
        }
        self.note(format!("hover row {title}"));
    }

    /// Opens one of the Mic cue's pop-ups (and a submenu of it), or a device pop-up of the Audio
    /// Inputs page.
    fn open_mic_menu(&mut self, step: &Value, id: &str) {
        let name = match id {
            "inspector-mic-input" => strings::MIC_INPUT.to_owned(),
            "inspector-mic-channels" => strings::MIC_CHANNELS.to_owned(),
            "inspector-mic-first-channel" => strings::MIC_FROM.to_owned(),
            _ => match id
                .strip_prefix("settings-inputs-device-")
                .and_then(|n| n.parse::<usize>().ok())
            {
                Some(n) if n > 0 => words::row_field(words::COL_INPUT_DEVICE, n - 1),
                _ => return self.skip(step, "no such pop-up here"),
            },
        };
        let combo = self
            .s
            .h
            .query_by_role_and_label(egui::Role::ComboBox, &name)
            .map(|n| n.rect().center());
        let Some(at) = combo else {
            return self.skip(step, "the pop-up is not drawn");
        };
        self.s.click_at(at, Modifiers::NONE);
        self.s.settle();
        if let Some(sub) = step["submenu"].as_str() {
            // The Mac's word for the submenu is ours too.
            let item = self
                .s
                .h
                .query_all_by_label(sub)
                .next()
                .map(|n| n.rect().center());
            match item {
                Some(item) => {
                    self.s.h.hover_at(item);
                    for _ in 0..10 {
                        self.s.frame();
                    }
                }
                None => return self.skip(step, "the submenu is not drawn"),
            }
        }
        self.note(format!("open {name}"));
    }

    /// An item picked from a Mic cue's pop-up: the menu opened, then the item clicked.
    fn choose_mic(&mut self, step: &Value, id: &str) {
        let Some(item) = step["item"].as_str() else {
            return self.skip(step, "no item");
        };
        self.open_mic_menu(step, id);
        let at = self
            .s
            .h
            .query_by_role_and_label(Role::Button, item)
            .or_else(|| self.s.h.query_by_role_and_label(Role::MenuItem, item))
            .map(|n| n.rect().center());
        let Some(at) = at else {
            self.s.key(Modifiers::NONE, Key::Escape);
            return self.skip(step, "the menu has no such item");
        };
        self.s.click_at(at, Modifiers::NONE);
        self.s.settle();
        self.note(format!("choose {item}"));
    }

    // The inspector's Timing & Loops tab.

    /// The waveform's rect: the picture named for screen readers.
    fn waveform(&self) -> Option<egui::Rect> {
        self.s
            .h
            .query_all_by_label_contains(strings::WAVEFORM)
            .find(|n| n.accesskit_node().role() == egui::Role::Image)
            .map(|n| n.rect())
    }

    /// A point in the waveform at fractions of its width and height, as the Mac's steps give.
    fn in_waveform(&self, at: &Value) -> Option<egui::Pos2> {
        let rect = self.waveform()?;
        let x = at[0].as_f64().unwrap_or(0.5) as f32;
        let y = at[1].as_f64().unwrap_or(0.5) as f32;
        Some(rect.min + vec2(rect.width() * x, rect.height() * y))
    }

    fn time_loops(&mut self, step: &Value, action: &str, id: &str) {
        match (action, id) {
            ("click", "time-loops-waveform") => match self.in_waveform(&step["at"]) {
                Some(at) => {
                    self.s.click_at(at, Modifiers::NONE);
                    self.note(format!("click waveform {}", step["at"]));
                }
                None => self.skip(step, "the waveform is not drawn"),
            },
            ("double_click", "time-loops-waveform") => match self.in_waveform(&step["at"]) {
                Some(at) => {
                    self.s.double_click_at(at);
                    self.s.settle();
                    self.note(format!("double-click waveform {}", step["at"]));
                }
                None => self.skip(step, "the waveform is not drawn"),
            },
            // A pinch: the Mac's magnification m zooms by 1 + m about the pointer.
            ("magnify", "time-loops-waveform") => match self.in_waveform(&step["at"]) {
                Some(at) => {
                    let by = step["by"].as_f64().unwrap_or(0.0) as f32;
                    self.s.h.hover_at(at);
                    self.s.h.event(egui::Event::Zoom(1.0 + by));
                    self.s.settle();
                    self.note(format!("magnify waveform by {by}"));
                }
                None => self.skip(step, "the waveform is not drawn"),
            },
            // A trackpad's sideways scroll, in points.
            ("scroll", "time-loops-waveform") => match self.in_waveform(&step["at"]) {
                Some(at) => {
                    let dx = step["dx"].as_f64().unwrap_or(0.0) as f32;
                    let dy = step["dy"].as_f64().unwrap_or(0.0) as f32;
                    self.s.h.hover_at(at);
                    self.s.h.event(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(dx, dy),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                    });
                    self.s.settle();
                    self.note(format!("scroll waveform {dx} {dy}"));
                }
                None => self.skip(step, "the waveform is not drawn"),
            },
            ("drag", "time-loops-waveform") => {
                match (
                    self.in_waveform(&step["from"]),
                    self.in_waveform(&step["to"]),
                ) {
                    (Some(from), Some(to)) => {
                        self.s.drag(from, to);
                        self.note(format!("drag waveform {} {}", step["from"], step["to"]));
                    }
                    _ => self.skip(step, "the waveform is not drawn"),
                }
            }
            ("type", _) => {
                let name = match id {
                    "time-loops-start" => strings::START_TIME,
                    "time-loops-end" => strings::END_TIME,
                    "time-loops-count" => strings::PLAY_TIMES,
                    "time-loops-rate" => strings::PLAYBACK_RATE,
                    "time-loops-slice-count" => strings::SLICE_COUNT,
                    _ => return self.skip(step, "no counterpart for this field"),
                };
                let field = self
                    .s
                    .h
                    .query_all_by_label(name)
                    .find(|n| n.accesskit_node().role() == egui::Role::TextInput)
                    .map(|n| n.rect().center());
                let Some(at) = field else {
                    return self.skip(step, "the field is not drawn");
                };
                // The slice count's field already has the focus; a click would not change that.
                if id != "time-loops-slice-count" {
                    self.s.click_at(at, Modifiers::NONE);
                }
                self.typed(step);
            }
            ("open_menu", "inspector-midi-patch") => {
                let combo = self
                    .s
                    .h
                    .query_by_role_and_label(egui::Role::ComboBox, strings::MIDI_PATCH)
                    .map(|n| n.rect().center());
                let Some(at) = combo else {
                    return self.skip(step, "the patch pop-up is not drawn");
                };
                self.s.click_at(at, Modifiers::NONE);
                self.s.settle();
                self.note("open the MIDI patch pop-up".into());
            }
            ("open_menu", "time-loops-fade-curve") => {
                self.click_first(strings::FADE_SHAPE);
                self.note("open the fade shape".into());
            }
            ("choose", "time-loops-fade-curve") => {
                let item = step["item"].as_str().unwrap_or("");
                // The Mac's lock item is worded our own way here.
                let item = if item.starts_with("Keep Fades") {
                    strings::FADES_TO_TRIMS
                } else {
                    item
                };
                if self.s.h.query_all_by_label(item).next().is_none() {
                    self.click_first(strings::FADE_SHAPE);
                }
                let at = self
                    .s
                    .h
                    .query_all_by_label(item)
                    .find(|n| n.accesskit_node().role() == egui::Role::MenuItem)
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("choose {item}"));
                    }
                    None => self.skip(step, "no such item"),
                }
            }
            ("click", _) => {
                let name = match id {
                    "time-loops-add-slice" => {
                        if self.s.shows(strings::NEW_SLICES) {
                            strings::NEW_SLICES
                        } else {
                            strings::NEW_SLICE
                        }
                    }
                    "time-loops-delete-slices" => strings::DELETE_SLICES,
                    "time-loops-fades" => strings::BUILT_IN_FADES,
                    "time-loops-hold-at-end" => strings::HOLD_AT_END,
                    "time-loops-loop" => strings::PLAY_ENDLESS,
                    "time-loops-play" => strings::PLAY_TIMES,
                    "time-loops-preserve-pitch" => strings::KEEP_PITCH,
                    "time-loops-preview" => {
                        if self.s.shows(strings::STOP_PREVIEW) {
                            strings::STOP_PREVIEW
                        } else {
                            strings::PREVIEW
                        }
                    }
                    "time-loops-reset" => strings::RESET_PREVIEW,
                    "time-loops-zoom-in" => strings::ZOOM_IN_ABOUT,
                    "time-loops-zoom-out" => strings::ZOOM_OUT_ABOUT,
                    _ => return self.skip(step, "no counterpart for this control"),
                };
                let at = self
                    .s
                    .h
                    .query_all_by_label(name)
                    .find(|n| n.accesskit_node().role() != egui::Role::TextInput)
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click {name}"));
                    }
                    None => self.skip(step, "the control is not drawn"),
                }
            }
            _ => self.skip(step, "no counterpart in this app's runner"),
        }
    }

    fn shot(&mut self, name: &str) {
        self.s.settle();
        self.s.frame();
        self.shots += 1;
        let path = self.out.join(format!("{:02}-{name}.png", self.shots));
        // The Mac's runner shoots the cue prompt's sheet alone, and the save sheet.
        if self.focus == "cue-prompt" || self.focus == "template-save" {
            let sheet = self
                .s
                .h
                .ctx
                .memory(|m| m.area_rect(egui::Id::unique("question")));
            if let Some(sheet) = sheet {
                let scale = self.s.h.ctx.pixels_per_point();
                let got = tool_shots::cut(&mut self.s, sheet, scale, &path);
                self.note(format!("shot {} (the sheet {got:?})", path.display()));
                return;
            }
        }
        self.s.h.render().unwrap().save(&path).unwrap();
        self.note(format!("shot {}", path.display()));
    }

    fn act(&mut self, action: Action) {
        let chord = match action {
            Action::LoadToTime => Some((Modifiers::COMMAND, Key::T)),
            Action::ToggleInspector => Some((Modifiers::COMMAND, Key::I)),
            Action::ToggleToolbox => Some((Modifiers::COMMAND, Key::K)),
            Action::ToggleSidebar => Some((Modifiers::COMMAND, Key::L)),
            Action::Warnings => Some((Modifiers::COMMAND, Key::B)),
            Action::Settings => Some((Modifiers::COMMAND, Key::Comma)),
            Action::Undo => Some((Modifiers::COMMAND, Key::Z)),
            Action::Redo => Some((Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)),
            Action::SelectCue => Some((Modifiers::COMMAND, Key::J)),
            Action::MovePlayheadToCue => Some((Modifiers::COMMAND | Modifiers::SHIFT, Key::J)),
            Action::Find => Some((Modifiers::COMMAND, Key::F)),
            Action::TimecodeStatus => Some((Modifiers::COMMAND | Modifiers::SHIFT, Key::E)),
            _ => None,
        };
        match chord {
            Some((m, k)) => self.s.key(m, k),
            None => {
                let (menu, item) = match action {
                    Action::Preferences => (strings::menu::FILE, strings::menu::PREFERENCES),
                    Action::PasteProperties => {
                        (strings::menu::EDIT, strings::menu::PASTE_PROPERTIES)
                    }
                    Action::FindMissing => (strings::menu::TOOLS, strings::menu::FIND_MISSING),
                    Action::Overrides => (strings::menu::WINDOW, strings::menu::OVERRIDES),
                    Action::AlwaysAudition => {
                        (strings::menu::TOOLS, strings::menu::ALWAYS_AUDITION)
                    }
                    _ => (strings::menu::VIEW, strings::action(action)),
                };
                self.menu(menu, item);
            }
        }
        self.note(format!("act {}", strings::action(action)));
    }

    /// Clicks the first thing drawn with this whole name (the menu bar's comes first).
    /// The cue on a tile of the cart shown, by its title.
    fn tile_title(&self, row: u16, column: u16) -> Option<String> {
        let store = self.s.store();
        let at = openlab_core::CartPosition { row, column };
        let cue = openlab_app::cues::cart_cue(store, self.s.window().list, at)?;
        Some(openlab_app::cues::title(store, cue))
    }

    /// Where a tile of the cart shown is drawn, empty or holding a cue.
    fn tile(&self, row: u16, column: u16) -> Option<egui::Rect> {
        match self.tile_title(row, column) {
            Some(title) => self.s.row_drawn(&title),
            None => (self.s.h)
                .query_by_label(&strings::empty_tile(row, column))
                .map(|n| n.rect()),
        }
    }

    /// A cue's file set as an edit; a file that is not there leaves the cue missing it.
    fn set_media(&mut self, step: &Value, number: &str) {
        let cue = (self.s.store().workspace().cues())
            .find(|c| c.number.as_deref() == Some(number))
            .map(|c| c.id);
        let Some(id) = cue else {
            return self.skip(step, "no such cue");
        };
        let file = step["file"].as_str().unwrap_or("");
        let value = Some(openlab_core::MediaRef::new(file));
        let property = openlab_core::CueProperty::Media { value };
        self.s.edit(openlab_app::cues::set(id, property));
        // Its probe answers as device time moves.
        for _ in 0..5 {
            self.s.advance(0.1);
        }
        self.s.until("the media looked at", media_looked_at);
        self.note(format!("set_media {number}: {file}"));
    }

    fn click_first(&mut self, name: &str) -> bool {
        let at = self
            .s
            .h
            .query_all_by_label(name)
            .next()
            .map(|n| n.rect().center());
        if let Some(at) = at {
            self.s.click_at(at, Modifiers::NONE);
            self.s.settle();
        }
        at.is_some()
    }

    /// A newer openLab: the line that one is out, or what the card of the menu item says.
    fn update(&mut self, look: &str) {
        use openlab_app::updates::{Found, Version, read};
        let updates = &mut self.s.h.state_mut().updates;
        updates.close_window();
        let answer = match look {
            "looking" => None,
            "newest" => Some(Ok(common::releases(&["v0.1.0"]))),
            "unknown" => Some(Err("offline".to_owned())),
            _ => Some(Ok(common::releases(&["v0.2.0"]))),
        };
        if look == "notice" {
            let list = common::releases(&["v0.2.0"]);
            let own = Version::of("0.1.0");
            if let Ok(Found::Newer(release)) = read(&list, own.as_ref()) {
                updates.notice = Some(release);
            }
            // Past the moment its buttons wait.
            for _ in 0..120 {
                self.s.frame();
            }
        } else {
            self.s.releases.borrow_mut().answers.push_back(answer);
            self.menu(strings::menu::HELP, openlab_app::strings::updates::LOOK);
            self.s.frame();
        }
        if self.focus != "launcher" {
            self.focus = "workspace".into();
        }
        self.note(format!("update {look}"));
    }

    fn menu(&mut self, menu: &str, item: &str) {
        self.click_first(menu);
        let at = self
            .s
            .h
            .query_all_by_label_contains(item)
            .next()
            .map(|n| n.rect().center());
        if let Some(at) = at {
            self.s.click_at(at, Modifiers::NONE);
            self.s.settle();
        }
    }

    /// Whether `title`'s row is drawn above the inspector's tabs, where a click reaches it.
    fn row_in_view(&self, title: &str) -> bool {
        let Some(row) = self.s.row_drawn(title) else {
            return false;
        };
        let tabs = self
            .s
            .h
            .query_all_by_role(egui::Role::Tab)
            .map(|n| n.rect().top())
            .fold(f32::INFINITY, f32::min);
        row.bottom() <= tabs - 4.0
    }

    /// Scrolls the cue list down a row's height at a time, over the list, until `title` is drawn.
    fn scroll_list_to(&mut self, title: &str) {
        let Some(over) = self.s.h.query_all_by_role(egui::Role::ListItem).next() else {
            return;
        };
        let over = over.rect().center();
        for _ in 0..40 {
            if self.row_in_view(title) {
                return;
            }
            self.s.h.hover_at(over);
            self.s.h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -40.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Trackpad,
            });
            self.s.settle();
        }
    }

    /// A menu still open from the step before is put away, as the Mac's runner puts it.
    fn close_menu(&mut self) {
        if egui::Popup::is_any_open(&self.s.h.ctx) {
            self.s.key(Modifiers::NONE, Key::Escape);
            self.s.settle();
        }
    }

    fn select(&mut self, value: &Value) {
        self.close_menu();
        let wanted: Vec<String> = match value {
            Value::Array(items) => items
                .iter()
                .map(|v| v.as_str().unwrap_or("").to_owned())
                .collect(),
            other => vec![
                other
                    .as_str()
                    .map_or_else(|| other.to_string(), str::to_owned),
            ],
        };
        let titles = self.s.row_names();
        for (i, want) in wanted.iter().enumerate() {
            let numbered = format!("{want} \u{b7} ");
            let title = titles
                .iter()
                .find(|t| t.starts_with(&numbered))
                .or_else(|| {
                    titles
                        .iter()
                        .find(|t| *t == want || t.ends_with(&format!(" \u{b7} {want}")))
                })
                .cloned();
            let Some(title) = title else {
                self.note(format!("select {want}: no such row among {titles:?}"));
                return;
            };
            // A further row out of view is scrolled to, so the rows before it stay chosen.
            if i > 0 && !self.row_in_view(&title) {
                self.scroll_list_to(&title);
            }
            let Some(at) = self.s.row_drawn(&title) else {
                // Out of view: chosen by its number, as View > Select Cue does.
                self.act(Action::SelectCue);
                self.s.type_text(want);
                self.s.key(Modifiers::NONE, Key::Enter);
                self.note(format!("select {title} by number"));
                continue;
            };
            // The name column, clear of the status marks and the number.
            let point = egui::pos2(at.left() + at.width() * 0.3, at.center().y);
            let modifiers = if i == 0 {
                Modifiers::NONE
            } else {
                Modifiers::COMMAND
            };
            self.s.click_at(point, modifiers);
            self.s.settle();
            // A row the list holds below its visible part takes no click: chosen by number.
            if i == 0 && !self.s.selected().contains(&title) {
                self.act(Action::SelectCue);
                self.s.type_text(want);
                self.s.key(Modifiers::NONE, Key::Enter);
                self.note(format!("select {title} by number"));
                continue;
            }
            self.note(format!("select {title}"));
        }
        let chosen = self.s.selected();
        if chosen.len() != wanted.len() {
            self.note(format!("selected {chosen:?}"));
        }
    }

    fn tab(&mut self, step: &Value, id: &str) {
        if self.status_step("tab", id) {
            return;
        }
        if self.tool_tab(id) {
            return;
        }
        let name = if self.focus == "settings" || self.focus == "patch-editor" {
            match id {
                "general" => words::GROUP_GENERAL,
                "keys" => words::PAGE_KEYS,
                "oscControls" => words::PAGE_OSC_CONTROLS,
                "midiControls" => words::PAGE_MIDI_CONTROLS,
                "cueTemplates" => words::PAGE_TEMPLATES,
                "audio" => words::PAGE_AUDIO,
                "midi" => words::PAGE_MIDI_OUTPUTS,
                "video" => words::PAGE_VIDEO,
                "videoRouting" => words::PAGE_VIDEO_OUTPUTS,
                "network" => words::PAGE_NETWORK,
                "osc" => words::PAGE_OSC,
                "collaboration" => strings::collab::PAGE,
                "audition" => words::PAGE_AUDITION,
                "routing" => words::TAB_ROUTING,
                "cueOutputs" => words::TAB_CUE_OUTPUTS,
                "deviceOutputs" => words::TAB_DEVICE_OUTPUTS,
                _ => return self.skip(step, "no such settings page here"),
            }
        } else {
            match id {
                "basics" => "Basics",
                "triggers" => "Triggers",
                "io" => "I/O",
                "timeLoops" => "Timing & Loops",
                "levels" | "fadeLevels" => "Levels",
                "trim" => "Trim",
                "curve" => "Curve",
                "audioFx" | "fadeAudioFx" => "Audio FX",
                "mode" => "Mode",
                "playlist" => "Playlist",
                "loadTime" => "Load Time",
                "newTarget" => "New Target",
                "geometry" | "fadeGeometry" => strings::GEOMETRY,
                "text" => strings::TEXT_TAB,
                "devamp" => "Devamp",
                "videoFx" | "fadeVideoFx" => "Video FX",
                "network" | "timecode" | "midi" => "Settings",
                _ => return self.skip(step, "no such inspector tab here"),
            }
        };
        if !self.s.shows(name) {
            return self.skip(step, "the tab is not drawn");
        }
        // An inspector tab before any other control of its name: a Devamp cue's tab shares its
        // name with the toolbar's button that adds one.
        let tab = self
            .s
            .h
            .query_by_role_and_label(Role::Tab, name)
            .map(|n| n.rect().center());
        let node = tab.or_else(|| {
            self.s
                .h
                .query_all_by_label(name)
                .last()
                .map(|n| n.rect().center())
        });
        if let Some(at) = node {
            self.s.click_at(at, Modifiers::NONE);
            self.s.settle();
            self.note(format!("tab {name}"));
        }
    }

    fn key(&mut self, step: &Value, key: &str) {
        // The Mac's runner shuts the menu an earlier step left open before it sends a key.
        if key != "escape" && eframe::egui::Popup::is_any_open(&self.s.h.ctx) {
            eframe::egui::Popup::close_all(&self.s.h.ctx);
            self.s.frame();
        }
        let typed: Vec<char> = key.chars().collect();
        let key = match key {
            "space" | " " => Key::Space,
            "escape" => Key::Escape,
            "return" => Key::Enter,
            "tab" => Key::Tab,
            "delete" => Key::Backspace,
            "up" => Key::ArrowUp,
            "down" => Key::ArrowDown,
            "left" => Key::ArrowLeft,
            "right" => Key::ArrowRight,
            other => match Key::from_name(&other.to_uppercase()) {
                Some(k) => k,
                None => return self.skip(step, "no such key"),
            },
        };
        let mut modifiers = Modifiers::NONE;
        for m in step["modifiers"].as_array().cloned().unwrap_or_default() {
            match m.as_str() {
                Some("shift") => modifiers |= Modifiers::SHIFT,
                Some("command") => modifiers |= Modifiers::COMMAND,
                Some("option") => modifiers |= Modifiers::ALT,
                Some("control") => modifiers |= Modifiers::CTRL,
                _ => {}
            }
        }
        // Close goes to the window in front, which here shares the workspace window's keys: its
        // own close button does the same.
        if key == Key::W
            && modifiers == Modifiers::COMMAND
            && let Some(which) = tool_shots::which(&self.s, &self.focus)
        {
            tool_shots::close(&mut self.s, which);
            return self.note(format!("close {which:?}"));
        }
        // A keyboard sends the letter with the key, in one frame, for a field that is typed in.
        if let (true, [c]) = (!modifiers.any(), typed.as_slice()) {
            self.s.h.event(egui::Event::Text(c.to_string()));
        }
        self.s.key(modifiers, key);
        self.note(format!("key {key:?}"));
    }

    /// A control of the effects tab or an effect window, by the Mac's identifier.
    fn effect_control(&mut self, step: &Value, id: &str) {
        use openlab_app::strings::effects as fx;
        if id.starts_with("effect-row") {
            self.close_effect_windows();
        }
        let at = if id == "effect-reset" {
            self.named_at(
                egui::Role::Button,
                |n| {
                    openlab_core::EffectKind::ALL
                        .into_iter()
                        .any(|k| n == fx::reset(fx::kind(k)))
                },
                0,
            )
        } else if let Some(key) = id.strip_prefix("effect-fades-") {
            self.named_at(
                egui::Role::CheckBox,
                |l| {
                    l.strip_prefix("Fade ")
                        .is_some_and(|l| is_effect_param(l, key))
                },
                0,
            )
        } else if matches!(id, "fade-effects-take" | "fade-video-fx-take") {
            self.named_at(egui::Role::Button, |n| n == fx::TAKE, 0)
        } else if id == "effect-on" {
            self.named_at(
                egui::Role::CheckBox,
                |n| n == fx::WINDOW_ON || n == fx::WINDOW_FADES,
                0,
            )
        } else if let Some(key) = id.strip_prefix("effect-param-") {
            let name = fx::param(openlab_core::EffectKind::Eq, key);
            self.named_at(
                egui::Role::CheckBox,
                |l| {
                    l == openlab_app::strings::effects::filter(key.split('.').next().unwrap_or(""))
                        .0
                        || l == name
                },
                0,
            )
        } else if matches!(id, "effect-add" | "video-effect-add") {
            self.named_at(egui::Role::ComboBox, |n| n == fx::ADD, 0)
        } else if let Some((stem, n)) = id
            .rsplit_once('-')
            .and_then(|(stem, n)| Some((stem, n.parse::<usize>().ok()?.checked_sub(1)?)))
        {
            match stem {
                "effect-row-edit" => {
                    self.named_at(egui::Role::Button, |l| l.starts_with("Open "), n)
                }
                "effect-row-on" => self.named_at(egui::Role::CheckBox, |l| l.ends_with(" on"), n),
                "effect-row-remove" => self.named_at(
                    egui::Role::Button,
                    |l| l.starts_with("Take ") && l.ends_with(" off"),
                    n,
                ),
                "effect-row" => self.named_at(egui::Role::ListItem, is_effect_row, n),
                _ => None,
            }
        } else {
            None
        };
        match at {
            Some(at) => {
                self.s.click_at(at.center(), Modifiers::NONE);
                self.s.settle();
                self.note(format!("click {id}"));
            }
            None => self.skip(step, "no such effect control here"),
        }
    }

    /// Adds, drags, types and scrolls in the effects tab and an effect window.
    fn effect_step(&mut self, step: &Value, action: &str, id: &str) {
        use openlab_app::strings::effects as fx;
        let fraction = |v: &Value, rect: egui::Rect| {
            let x = v[0].as_f64().unwrap_or(0.5) as f32;
            let y = v[1].as_f64().unwrap_or(0.5) as f32;
            rect.min + rect.size() * vec2(x, y)
        };
        // A menu left open for a shot is put away, as the Mac's runner does.
        if openlab_app::ui::controls::menu_open(&self.s.h.ctx) {
            self.s.key(Modifiers::NONE, egui::Key::Escape);
        }
        let done = match (action, id) {
            ("open_menu" | "choose", "effect-add" | "video-effect-add") => {
                self.effect_control(step, id);
                if action == "choose" {
                    self.s.click(step["item"].as_str().unwrap_or(""));
                    self.s.settle();
                }
                true
            }
            ("open_menu" | "choose", _) => {
                let key = id.strip_prefix("effect-param-").unwrap_or(id);
                let popup = self.named_at(
                    egui::Role::ComboBox,
                    |l| match id {
                        "video-fx-blend" => l == fx::BLEND,
                        _ => is_effect_param(l, key),
                    },
                    0,
                );
                popup
                    .map(|at| {
                        self.s.click_at(at.center(), Modifiers::NONE);
                        self.s.settle();
                        if action == "choose" {
                            let item = step["item"].as_str().unwrap_or("");
                            let item = self.named_at(egui::Role::Button, |l| l == item, 0);
                            if let Some(item) = item {
                                self.s.click_at(item.center(), Modifiers::NONE);
                                self.s.settle();
                            }
                        }
                    })
                    .is_some()
            }
            ("scroll", "effect-controls-scroll") => {
                // One in view: those scrolled past the tab's edges are still named.
                let tab = self.s.at("Video FX").bottom() + 20.0;
                let foot = self.s.h.ctx.content_rect().height() - 80.0;
                let seen = (0..40)
                    .map_while(|n| {
                        self.named_at(egui::Role::Slider, |l| l.ends_with(", slider"), n)
                    })
                    .find(|r| r.top() > tab && r.bottom() < foot);
                match seen {
                    Some(row) => self.wheel(step, row.center()),
                    None => return self.skip(step, "no controls"),
                }
                true
            }
            ("scroll", "effect-list" | "video-effect-list") => {
                match self.named_at(egui::Role::ListItem, is_effect_row, 0) {
                    Some(row) => self.wheel(step, row.center()),
                    None => return self.skip(step, "no rows"),
                }
                true
            }
            ("drag", "effect-graph") => {
                let graph = self.named_at(
                    egui::Role::Image,
                    |n| n == fx::graph(openlab_core::EffectKind::Eq),
                    0,
                );
                graph
                    .map(|g| {
                        self.s
                            .drag(fraction(&step["from"], g), fraction(&step["to"], g));
                        self.s.settle();
                    })
                    .is_some()
            }
            ("drag", _) if id.ends_with("-slider") => {
                let key = id.strip_prefix("effect-param-").unwrap_or(id);
                let key = key.strip_suffix("-slider").unwrap_or(key);
                let slider = self.named_at(
                    egui::Role::Slider,
                    |l| {
                        l.strip_suffix(", slider")
                            .is_some_and(|l| is_effect_param(l, key))
                    },
                    0,
                );
                slider
                    .map(|r| {
                        self.s
                            .drag(fraction(&step["from"], r), fraction(&step["to"], r));
                        self.s.settle();
                    })
                    .is_some()
            }
            ("drag", _) => {
                self.close_effect_windows();
                let n = id.rsplit('-').next().and_then(|n| n.parse::<usize>().ok());
                let row = n.and_then(|n| {
                    self.named_at(egui::Role::ListItem, is_effect_row, n.saturating_sub(1))
                });
                row.map(|r| {
                    self.s
                        .drag(fraction(&step["from"], r), fraction(&step["to"], r));
                    self.s.settle();
                })
                .is_some()
            }
            ("type", _) => {
                let key = id.strip_prefix("effect-param-").unwrap_or(id);
                match self.named_at(egui::Role::TextInput, |l| is_effect_param(l, key), 0) {
                    Some(at) => {
                        self.s.click_at(at.center(), Modifiers::NONE);
                        self.s.type_text(step["text"].as_str().unwrap_or(""));
                        self.s.key(Modifiers::NONE, Key::Enter);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if done {
            self.note(format!("{action} {id}"));
        } else {
            self.skip(step, "no such effect control here");
        }
    }

    /// The Mac's effect windows stand beside the workspace's; here they lie over its rows.
    fn close_effect_windows(&mut self) {
        for which in self.s.window().effect_windows.windows() {
            tool_shots::close(&mut self.s, which);
        }
        self.focus = "workspace".into();
    }

    /// The `n`th control of `role`, from the top, whose name `wanted` takes.
    fn named_at(
        &self,
        role: egui::Role,
        wanted: impl Fn(&str) -> bool,
        n: usize,
    ) -> Option<egui::Rect> {
        let mut found: Vec<egui::Rect> = self
            .s
            .h
            .query_all_by_role(role)
            .filter(|node| node.accesskit_node().label().is_some_and(|l| wanted(&l)))
            .map(|node| node.rect())
            .collect();
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        found.get(n).copied()
    }

    fn click(&mut self, step: &Value, id: &str) {
        let x = step["at"][0].as_f64().unwrap_or(0.5);
        if is_effect_id(id) {
            return self.effect_control(step, id);
        }
        if id.starts_with("template-") || id == "settings-manage-templates" {
            return self.template_control(step, id);
        }
        match id {
            "toggle-sidebar" => self.act(Action::ToggleSidebar),
            "toggle-inspector" => self.act(Action::ToggleInspector),
            "toggle-masthead" => self.act(Action::ToggleMasthead),
            "toggle-toolbox" => self.act(Action::ToggleToolbox),
            "cue-list-disclosure" => {
                let list = self
                    .s
                    .store()
                    .workspace()
                    .cue_lists
                    .first()
                    .map(|l| l.name.clone());
                let name = strings::sidebar_open_list(&list.unwrap_or_default());
                if self.click_first(&name) {
                    self.note(format!("click {name}"));
                } else {
                    self.skip(step, "the sidebar's lists are not drawn");
                }
            }
            "override-external-input"
            | "override-local-input"
            | "override-network"
            | "override-local-output"
            | "override-timecode-input"
            | "override-midi-voice-in" => {
                self.click_first(match id {
                    "override-external-input" => words::OVERRIDE_EXTERNAL_INPUT,
                    "override-local-input" => words::OVERRIDE_LOCAL_INPUT,
                    "override-network" => words::OVERRIDE_EXTERNAL_OUTPUT,
                    "override-local-output" => words::OVERRIDE_LOCAL_OUTPUT,
                    "override-timecode-input" => words::OVERRIDE_TIMECODE_INPUT,
                    _ => words::OVERRIDE_VOICE_IN,
                });
                self.note(format!("click {id}"));
            }
            "mode-switch" => {
                let name = if x < 0.5 {
                    strings::action(Action::EditMode)
                } else {
                    strings::action(Action::ShowMode)
                };
                self.click_first(name);
                self.note(format!("click {name}"));
            }
            "sidebar-tabs" => {
                // The tabs are named by their counts: "1 Cue List", "3 Active Cues".
                let part = if x < 0.5 { "Cue List" } else { "Active Cue" };
                let at = self
                    .s
                    .h
                    .query_all_by_label_contains(part)
                    .find(|n| {
                        n.accesskit_node()
                            .label()
                            .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit()))
                    })
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click the {part} tab"));
                    }
                    None => self.skip(step, "the sidebar is not drawn"),
                }
            }
            "go-button" => {
                self.s.click("GO");
                self.s.settle();
                self.note("click GO".into());
            }
            "new-list-button" => {
                self.click_first(strings::NEW_LIST);
                self.note("click New List".into());
            }
            "new-cart-button" => {
                self.click_first(strings::NEW_CART);
                self.s.until("the cart shown", |s| {
                    s.store().list(s.window().list).is_some_and(|l| l.is_cart())
                });
                self.note("click New Cart".into());
            }
            "inspector-tab-cart-grid-size" => {
                let at = (self.s.h)
                    .query_by_role_and_label(Role::Tab, strings::GRID_TAB)
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note("the cart's Grid Size tab".into());
                    }
                    None => self.skip(step, "no Grid Size tab"),
                }
            }
            tile if tile.starts_with("cart-tile-") => {
                let start = tile.starts_with("cart-tile-start-");
                let place = tile
                    .trim_start_matches("cart-tile-start-")
                    .trim_start_matches("cart-tile-")
                    .replace('-', ",");
                let Some((row, column)) = tile_at(&place) else {
                    return self.skip(step, "not a tile");
                };
                let at = if start {
                    self.tile_title(row, column).and_then(|title| {
                        (self.s.h)
                            .query_by_label(&strings::start_tile(&title))
                            .map(|n| n.rect())
                    })
                } else {
                    self.tile(row, column)
                };
                match at {
                    Some(at) => {
                        self.s.click_at(at.center(), Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click {tile}"));
                    }
                    None => self.skip(step, "the tile or its button is not drawn"),
                }
            }
            "cue-toolbar" => {
                // The Mac's step names a place along the toolbar's cue buttons: the button there.
                let doc = &self.s.store().workspace().settings.toolbox_order;
                let kinds = openlab_app::ui::actions::toolbox(doc);
                let rects: Vec<egui::Rect> = kinds
                    .iter()
                    .filter_map(|k| {
                        (self.s.h)
                            .query_by_role_and_label(Role::Button, strings::kind(k))
                            .map(|n| n.rect())
                    })
                    .collect();
                let (Some(first), Some(last)) = (rects.first(), rects.last()) else {
                    return self.skip(step, "the cue toolbar is not drawn");
                };
                let at = pos2(
                    first.left() + (last.right() - first.left()) * x as f32,
                    first.center().y,
                );
                self.s.click_at(at, Modifiers::NONE);
                self.s.settle();
                self.note(format!("click the cue toolbar at {x}"));
            }
            size if size.starts_with("settings-cart-tile-size-") => {
                let value = match &size["settings-cart-tile-size-".len()..] {
                    "small" => openlab_core::RowSize::Small,
                    "medium" => openlab_core::RowSize::Medium,
                    _ => openlab_core::RowSize::Large,
                };
                // The row size's buttons come first, the cart tile size's after them. Pressed
                // as a screen reader does: the row may be scrolled out of a short window.
                let found = (self.s.h)
                    .query_all_by_role_and_label(Role::RadioButton, strings::row_size(value))
                    .last()
                    .map(|n| n.click_accesskit())
                    .is_some();
                if found {
                    self.s.frame();
                    self.s.settle();
                    self.note(format!("click {size}"));
                } else {
                    self.skip(step, "the General page is not shown");
                }
            }
            "inspector-pop-in" | "inspector-pop-out" => {
                let name = if id == "inspector-pop-in" {
                    strings::POP_IN
                } else {
                    strings::POP_OUT
                };
                if self.click_first(name) {
                    self.note(format!("click {name}"));
                } else {
                    self.skip(step, "the button is not drawn");
                }
            }
            "settings-patch-edit-1" => {
                let first = self
                    .s
                    .store()
                    .workspace()
                    .patches
                    .first()
                    .map(|p| p.name.clone());
                self.click_first(&words::patch_edit_for(&first.unwrap_or_default()));
                self.note("click Edit".into());
            }
            // With the settings window in front: a tab of the Cue Templates page's inspector,
            // the last tab of that name drawn (the workspace's inspector is drawn first).
            tab if self.focus == "settings" && tab.starts_with("inspector-tab-") => {
                let name = match &tab["inspector-tab-".len()..] {
                    "basics" => "Basics",
                    "triggers" => "Triggers",
                    "mode" => "Mode",
                    _ => return self.skip(step, "no such template tab"),
                };
                let at = (self.s.h.query_all_by_role_and_label(Role::Tab, name))
                    .last()
                    .map(|n| n.rect().center());
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click the template's {name} tab"));
                    }
                    None => self.skip(step, "the tab is not drawn"),
                }
            }
            _ if id.starts_with("time-loops-") => self.time_loops(step, "click", id),
            "levels-gangs"
            | "fade-gangs"
            | "fade-rate"
            | "fade-preview"
            | "fade-geometry-preview"
            | "fade-from-target"
            | "fade-silent"
            | "inspector-group-loop" => {
                let name = match id {
                    "fade-preview" | "fade-geometry-preview" => strings::PREVIEW,
                    "fade-from-target" => strings::LEVEL_FROM_TARGET,
                    "fade-silent" => strings::LEVEL_SILENT,
                    "inspector-group-loop" => strings::PLAYLIST_LOOP,
                    "levels-gangs" => strings::LEVEL_GANGS,
                    "fade-gangs" => strings::LEVEL_FADE_GANGS,
                    _ => strings::FADE_RATE,
                };
                if self.click_first(name) {
                    self.note(format!("click {name}"));
                } else {
                    self.skip(step, "the control is not drawn");
                }
            }
            "active-cue-pause" => {
                // Named with its cue: the first active cue's, whichever of the two it reads now.
                let at = [strings::PAUSE, strings::RESUME].iter().find_map(|name| {
                    let named = format!("{name}: ");
                    let of_cue = |n: &egui_kittest::Node<'_>| {
                        (n.accesskit_node().label()).is_some_and(|l| l.starts_with(&named))
                    };
                    (self.s.h.query_all_by_role(Role::Button))
                        .find(of_cue)
                        .map(|n| n.rect().center())
                });
                match at {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note("click the active cue's pause".into());
                    }
                    None => self.skip(step, "no active cue is drawn"),
                }
            }
            // A Windows-only step: the first thing drawn with this name.
            label if label.starts_with("label:") => {
                let label = &label["label:".len()..];
                self.click_first(label);
                self.note(format!("click {label}"));
            }
            _ if self.control_step(step, "click", id) => {}
            _ => self.skip(step, "no counterpart for this control"),
        }
    }

    fn focus(&mut self, step: &Value, what: &str) {
        match what {
            "settings" => {
                if self.focus != "settings" {
                    self.act(Action::Settings);
                }
                self.focus = "settings".into();
            }
            "workspace" => {
                // The Settings command only brings the window to the front: Done closes it.
                // The patch editor is drawn over the settings: its Done first.
                if self.focus == "patch-editor" {
                    self.click_first(words::DONE);
                    self.s.settle();
                }
                if matches!(self.focus.as_str(), "settings" | "patch-editor") {
                    self.click_first(words::DONE);
                }
                // The Mac's other windows are windows of their own, out of the workspace
                // window's picture; here they are drawn over it, so they are closed.
                let closed = tool_shots::close_all(&mut self.s);
                tool_shots::restore_room(&mut self.s);
                self.focus = "workspace".into();
                self.note(format!("focus workspace (closed {closed:?})"));
            }
            "status" => {
                self.act(Action::Warnings);
                self.focus = "status".into();
            }
            "preferences" => {
                self.act(Action::Preferences);
                self.focus = "preferences".into();
            }
            "effect-window" => {
                if self.s.window().effect_windows.windows().is_empty() {
                    return self.skip(step, "no effect window is open");
                }
                self.focus = "effect-window".into();
                self.note("focus effect-window".into());
            }
            "timecode-status" => {
                if !self.s.h.state().timecode_status.open {
                    self.act(Action::TimecodeStatus);
                }
                self.focus = "timecode-status".into();
            }
            "overrides" => {
                if !self.s.window().settings.overrides_open {
                    self.act(Action::Overrides);
                }
                // The switches are greyed until the engine has said how they are.
                self.s.overrides_known();
                self.focus = "overrides".into();
            }
            "launcher" => {
                // The app starts again with the recents the scenario names ("Name" or
                // "Name@/folder"), as the launcher is what it shows with nothing open.
                let named = step.get("recents").and_then(Value::as_array);
                let recent: Vec<String> = named
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|name| {
                        let (name, folder) =
                            name.split_once('@').unwrap_or((name, "/Shows/Season"));
                        format!("{folder}/{name}.openlab")
                    })
                    .collect();
                let dir = tempfile::tempdir().unwrap();
                templates::write(dir.path(), step);
                let stored = serde_json::json!({ "recent": recent });
                std::fs::write(
                    dir.path().join("openLab/windows-app.json"),
                    stored.to_string(),
                )
                .unwrap();
                // At the Mac launcher's own size, or the step's, to set beside its pictures.
                let (_, theme, scale) = self.look;
                let side = |at: usize, own| step["size"][at].as_f64().unwrap_or(own) as f32;
                let look = Look {
                    size: [side(0, 640.0), side(1, 400.0)],
                    theme,
                    pictures: true,
                    scale,
                };
                self.s = Screen::with(look, dir);
                // As the Mac's runner: a show under /Volumes is on a disk that does not
                // answer, so its look never returns and runs out of time; the others are there.
                self.s.h.state_mut().set_recent_exists(std::sync::Arc::new(
                    |path: &std::path::Path| {
                        if path.starts_with("/Volumes") {
                            loop {
                                std::thread::park();
                            }
                        }
                        true
                    },
                ));
                self.s.frame();
                let now = self.s.h.ctx.input(|i| i.time);
                self.s.h.input_mut().time = Some(now + openlab_app::recent_check::WAIT + 0.1);
                self.s.settle();
                // "notice": the first show on a disk that does not answer is opened, as a
                // double click does, for the notice that says so.
                if step.get("notice").and_then(Value::as_bool) == Some(true)
                    && let Some(gone) = recent.iter().find(|p| p.starts_with("/Volumes"))
                {
                    let name = gone.rsplit('/').next().unwrap_or(gone);
                    let name = name.trim_end_matches(".openlab").to_owned();
                    self.s.open_recent(&name);
                    self.s.settle();
                }
                if step["list_tab"] == "templates" {
                    templates::show_tab(&mut self.s);
                }
                self.focus = "launcher".into();
                self.note("focus launcher (the app started again)".into());
            }
            "list-window" => {
                if self.s.window().list_windows.is_empty() {
                    // Opened from the sidebar, which is put back as it was.
                    let hidden = !self.s.window().layout.sidebar;
                    if hidden {
                        self.act(Action::ToggleSidebar);
                    }
                    self.click_first(strings::OPEN_IN_WINDOW);
                    if hidden {
                        self.act(Action::ToggleSidebar);
                    }
                }
                self.focus = "list-window".into();
                self.note("focus list-window (drawn over the workspace window)".into());
            }
            // The inspector's window (drawn inside the workspace window by this runner).
            "inspector-window" => {
                if self.focus != "inspector-window" && self.s.shows(strings::POP_OUT) {
                    self.click_first(strings::POP_OUT);
                }
                self.focus = "inspector-window".into();
                let wide = self.s.h.ctx.content_rect().width();
                self.note(format!("focus inspector-window (workspace {wide} wide)"));
            }
            "template-new" | "template-manage" | "template-save" | "template-rename" => {
                self.focus_templates(step, what);
            }
            "patch-editor" => {
                self.note("focus patch-editor (drawn over the settings)".into());
                self.focus = "patch-editor".into();
            }
            "stage-editor" | "route-editor" | "resize-stage" => {
                self.s.settle();
                if tool_shots::which(&self.s, what).is_none() {
                    return self.skip(step, "that window is not open");
                }
                self.focus = what.into();
                self.note(format!("focus {what}"));
            }
            _ if self.status_step("focus", what) => {}
            _ => self.skip(step, "no such window here"),
        }
    }
}

impl Run<'_> {
    /// The status and About windows' steps: a page of the status window, the About window
    /// brought up. False when the step is not one of theirs.
    fn status_step(&mut self, step: &str, what: &str) -> bool {
        match (step, what) {
            ("focus", "about") => {
                self.menu(strings::menu::HELP, strings::menu::ABOUT);
                self.focus = "about".into();
            }
            ("click", "cue-prompt-close" | "paste-properties-cancel") => {
                self.s.key(Modifiers::NONE, Key::Escape);
                self.s.settle();
                self.focus = "workspace".into();
            }
            ("focus", "missing") => {
                self.act(Action::FindMissing);
                self.focus = "missing".into();
            }
            ("focus", "qlab-import") => {
                let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/qlab/cue-types/cue-types.qlab5");
                self.s.picks.borrow_mut().push_back(file);
                self.s
                    .menu(strings::menu::FILE, strings::menu::NEW_FROM_QLAB);
                self.s.until("the QLab sheet", |s| s.shows(strings::CANCEL));
            }
            ("focus", "sheet" | "qlab-notes") => {}
            ("click", "qlab-create") => {
                self.s.click(words::QLAB_CREATE);
                self.s.settle();
            }
            ("click", "qlab-primary") => self.s.key(Modifiers::NONE, Key::Enter),
            ("cue_prompt", which) => {
                // The Mac's runner puts the sheet before away first.
                if self.s.shows(strings::SELECT_PROMPT) {
                    self.s.key(Modifiers::NONE, Key::Escape);
                    self.s.settle();
                }
                let action = if which == "move" {
                    Action::MovePlayheadToCue
                } else {
                    Action::SelectCue
                };
                self.act(action);
                self.focus = "cue-prompt".into();
            }
            ("click", "missing-files-relink") => {
                self.s.click(words::RELINK);
                self.s.settle();
            }
            // The tick boxes of the table's rows, top to bottom.
            ("click", id) if id.starts_with("missing-files-use-") => {
                let row = id["missing-files-use-".len()..].parse::<usize>();
                let table = tool_shots::frame(&self.s, tool_shots::MISSING);
                let mut boxes: Vec<egui::Rect> = (self.s.h.query_all_by_role(Role::CheckBox))
                    .map(|n| n.rect())
                    .filter(|r| table.is_some_and(|t| t.contains_rect(*r)))
                    .collect();
                boxes.sort_by(|a, b| a.top().total_cmp(&b.top()));
                let Some(at) = row.ok().and_then(|n| boxes.get(n)) else {
                    return false;
                };
                self.s.click_at(at.center(), Modifiers::NONE);
                self.s.settle();
            }
            ("click", "missing-file-choice-use") => {
                self.s.click(words::FOUND_USE);
                self.s.settle();
            }
            ("click", "missing-file-choice-skip") => {
                self.s.click(words::FOUND_SKIP);
                self.s.settle();
            }
            ("click", "missing-file-choice-list") => {
                let at = self
                    .s
                    .h
                    .query_all_by_label_contains("gone")
                    .chain(self.s.h.query_all_by_label_contains("o.wav"))
                    .next()
                    .map(|n| n.rect().center());
                if let Some(at) = at {
                    self.s.click_at(at, Modifiers::NONE);
                    self.s.settle();
                }
            }
            // The confirmation before a workspace in Show Mode closes, or the app quits: asked
            // here by Close or Quit itself.
            ("confirm", which) => {
                let key = match which {
                    "close_show_mode" => Key::W,
                    "quit_show_mode" => Key::Q,
                    _ => return false,
                };
                // One shown before is put away first, as the Mac's runner shows one at a time.
                if self.s.h.state().question().is_some() {
                    self.s.key(Modifiers::NONE, Key::Escape);
                }
                self.s.key(Modifiers::COMMAND, key);
            }
            // The list's Delete from its menu in the sidebar; a second list first, as the last
            // one cannot be deleted here.
            ("delete_list", name) => {
                // The Mac's runner answers each one's sheet; here the last one's is still up.
                if self.s.shows(strings::CANCEL) {
                    self.s.click(strings::CANCEL);
                    self.s.settle();
                }
                if !self.s.shows(strings::NEW_LIST) {
                    self.act(Action::ToggleSidebar);
                }
                self.s.click(strings::NEW_LIST);
                self.s.settle();
                let row = self
                    .s
                    .h
                    .query_all_by_label(name)
                    .find(|n| n.accesskit_node().role() == egui::accesskit::Role::ListItem)
                    .map(|n| n.rect().center());
                let Some(at) = row else { return false };
                self.s.h.event(egui::Event::PointerMoved(at));
                for pressed in [true, false] {
                    self.s.h.event(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
                self.s.frame();
                self.s.frame();
                self.s.click(strings::DELETE_LIST);
                self.s.settle();
            }
            ("tab", page) if self.focus == "status" => {
                let name = match page {
                    "warnings" => strings::STATUS_WARNINGS,
                    "logs" => strings::STATUS_LOGS,
                    "info" => strings::STATUS_INFO,
                    _ => return false,
                };
                let tab = self
                    .s
                    .h
                    .query_all_by_label(name)
                    .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Tab)
                    .map(|n| n.rect().center());
                let Some(at) = tab else { return false };
                self.s.click_at(at, Modifiers::NONE);
                self.s.settle();
            }
            _ => return false,
        }
        self.note(format!("{step} {what}"));
        true
    }
}

/// The inspector's field a `type` step names, as this app calls it.
fn inspector_field(id: Option<&str>) -> Option<&'static str> {
    Some(match id? {
        "inspector-cart-rows" => strings::GRID_ROWS,
        "inspector-cart-columns" => strings::GRID_COLUMNS,
        "inspector-number" => "Number",
        "inspector-name" => strings::NAME,
        "inspector-target" => strings::TARGET,
        "inspector-pre-wait" => "Pre-Wait",
        "inspector-text-view" => strings::TEXT_FIELD,
        "fade-rate-to" => strings::FADE_RATE_TO,
        "inspector-duck-others-db" => strings::DUCK_LEVEL,
        _ => return None,
    })
}

/// One of the scenario's media files, its kind by its extension, as the Mac's runner makes it: a
/// tone, or a movie at 25 fps or a still made by the stage host built with test support.
fn make_media(path: &Path, spec: &Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let seconds = spec
        .as_f64()
        .or_else(|| spec["seconds"].as_f64())
        .unwrap_or(5.0);
    let codec = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "mov" => "h264",
        "mp4" => "hevc",
        "png" => "png",
        "jpg" | "jpeg" => "jpeg",
        "tif" | "tiff" => "tiff",
        _ => return wav(path, seconds),
    };
    let host = common::stage_host().expect("openlab-stage built beside the test engine");
    let mut tool = std::process::Command::new(host);
    let sound = spec["sound"].as_str().map(|s| format!("+{s}"));
    tool.arg("--make-test-media")
        .arg(format!("{codec}{}", sound.unwrap_or_default()))
        .arg(path);
    if matches!(codec, "h264" | "hevc") {
        let frames = (seconds * 25.0).round().max(1.0);
        tool.args([format!("{frames:.0}"), "25".into()]);
    }
    let made = tool.output().unwrap();
    assert!(
        made.status.success(),
        "{}: {}",
        path.display(),
        String::from_utf8_lossy(&made.stderr)
    );
}

/// Copies a show (a test show's name, or a file beside the scenario) with its folder into the
/// screen's folder, writes the scenario's media into it, and hands it to the app to open.
fn open_copy(s: &mut Screen, show: &str, base: &Path, plan: &Value) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../mac/TestShows");
    let (folder, name) = if show.ends_with(".openlab") {
        let file = base.join(show);
        let name = file.file_name().unwrap().to_owned();
        (file.parent().unwrap().to_owned(), name)
    } else {
        (root.join(show), format!("{show}.openlab").into())
    };
    let into = s.dir.path().join("show");
    copy_dir(&folder, &into);
    if let Some(media) = plan["media"].as_object() {
        for (path, spec) in media {
            make_media(&into.join(path), spec);
        }
    }
    let file = into.join(name);
    s.hand_over(vec![file.clone()]);
    s.until("the show", |s| !s.h.state().windows().is_empty());
    s.settle();
    file
}

/// Every cue with a file has its length read or a problem.
fn media_looked_at(s: &mut Screen) -> bool {
    let store = s.store();
    let mut stack: Vec<&openlab_core::Cue> = store
        .workspace()
        .cue_lists
        .iter()
        .flat_map(|l| l.cues.iter())
        .collect();
    while let Some(cue) = stack.pop() {
        stack.extend(cue.children());
        let has_file = cue.kind.media().is_some_and(|m| !m.as_str().is_empty());
        if has_file && !store.durations.contains_key(&cue.id) && store.problems(cue.id).is_empty() {
            return false;
        }
    }
    true
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.path().is_file() {
            std::fs::copy(entry.path(), target).unwrap();
        }
        // Anything else beside a scenario (a socket, a pipe, a link to nothing) is no part of a
        // show, and is left behind.
    }
}

/// A tool window (settings, patch editor, preferences, status, about) pictured alone, as the
/// Mac's runner pictures the window in front. The harness draws a tool window inside the
/// workspace window (`tool_window`'s embedded form), so the workspace window is made large
/// enough to hold it, a "resize" drags the tool window's corner to the size, and a shot is cut
/// to the tool window: its inside, under egui's title bar.
mod tool_shots {
    use super::*;
    use openlab_app::ui::tool_window::{Tool, Which};

    pub const MISSING: Which = Which::of(Tool::MissingFiles);

    thread_local! {
        /// The size each tool window was last asked to be, at least its own size.
        static SIZES: std::cell::RefCell<std::collections::HashMap<Which, egui::Vec2>> =
            std::cell::RefCell::default();
        /// The workspace window's size before a tool window was sized, which grows it.
        static ROOM: std::cell::Cell<Option<egui::Vec2>> = const { std::cell::Cell::new(None) };
    }

    /// The workspace window back at its size before tool windows were sized.
    pub fn restore_room(s: &mut Screen) {
        if let Some(room) = ROOM.with(std::cell::Cell::take) {
            s.h.set_size(room);
            s.frame();
            s.frame();
        }
    }

    impl Run<'_> {
        /// A shot or resize while a tool window is in front: true when it was taken here.
        pub(super) fn tool_step(&mut self, action: &str, value: &Value) -> bool {
            let Some(which) = which(&self.s, &self.focus) else {
                return false;
            };
            match action {
                "resize" => {
                    let want = egui::vec2(
                        value[0].as_f64().unwrap_or(0.0) as f32,
                        value[1].as_f64().unwrap_or(0.0) as f32,
                    );
                    SIZES.with(|m| m.borrow_mut().insert(which, want));
                    let got = resize(&mut self.s, which, want);
                    self.note(format!("resize {which:?} to {want:?}: {got:?}"));
                }
                "shot" => {
                    let want = SIZES.with(|m| m.borrow().get(&which).copied());
                    // The inspector's window opens at a size made from the workspace window's,
                    // as the Mac's does: that size, not the room the workspace window leaves it.
                    // An effect's window has its kind's own size, given once as it first is shot.
                    let effect = which.tool == Tool::Effect;
                    if want.is_none()
                        && effect
                        && self.sized.insert(which)
                        && let Some(size) = self.s.window().effect_windows.size_of(which)
                    {
                        let got = resize(&mut self.s, which, size);
                        self.note(format!("resize {which:?} as it opens: {got:?}"));
                    }
                    if want.is_none() && which.tool.spec().resizable && !effect {
                        let size = if which.tool == Tool::Inspector {
                            self.s.window().inspector.popped_size()
                        } else {
                            which.tool.spec().size
                        };
                        SIZES.with(|m| m.borrow_mut().insert(which, size));
                        let got = resize(&mut self.s, which, size);
                        self.note(format!("sized {which:?} to {size:?}: {got:?}"));
                    }
                    self.s.settle();
                    self.s.frame();
                    self.shots += 1;
                    let name = value.as_str().unwrap_or("shot");
                    let path = self.out.join(format!("{:02}-{name}.png", self.shots));
                    let scale = self.s.h.ctx.pixels_per_point();
                    let got = shot(&mut self.s, which, scale, &path);
                    self.note(format!("shot {} ({which:?} {got:?})", path.display()));
                }
                _ => return false,
            }
            true
        }
    }

    impl Run<'_> {
        /// Shows a settings page as the operator does: its category in the list, then its
        /// segment of the page bar. False for an id that is no page here.
        /// A page or tab of the settings window or of Preferences: true when it was chosen
        /// here.
        pub(super) fn tool_tab(&mut self, id: &str) -> bool {
            match self.focus.as_str() {
                "settings" => self.settings_page(id),
                "preferences" => {
                    let name = match id {
                        "general" => openlab_app::strings::settings::PREFS_GENERAL,
                        "audio" => openlab_app::strings::settings::PREFS_AUDIO,
                        _ => return false,
                    };
                    let at = (self.s.h.query_all_by_label(name))
                        .find(|n| n.accesskit_node().role() == egui::Role::Tab)
                        .map(|n| n.rect().center());
                    if let Some(at) = at {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                    }
                    self.note(format!("preferences tab {name} (found: {})", at.is_some()));
                    true
                }
                _ => false,
            }
        }

        fn settings_page(&mut self, id: &str) -> bool {
            use openlab_app::ui::settings::Page;
            let page = match id {
                "general" => Page::General,
                "files" => Page::Files,
                "display" => Page::Display,
                "keys" => Page::Keys,
                "oscControls" => Page::OscControls,
                "midiControls" => Page::MidiControls,
                "cueTemplates" => Page::Templates,
                "workspaceTemplates" => Page::SavedTemplates,
                "audio" => Page::Audio,
                "midi" => Page::MidiOutputs,
                "video" => Page::Video,
                "videoRouting" => Page::VideoOutputs,
                "audioInputs" => Page::AudioInputs,
                "videoDevices" => Page::VideoDevices,
                "network" => Page::Network,
                "osc" => Page::Osc,
                "audition" => Page::Audition,
                _ => return false,
            };
            let category = page.category();
            let click = |s: &mut Screen, role: egui::Role, name: &str| {
                let at =
                    s.h.query_all_by_label(name)
                        .find(|n| n.accesskit_node().role() == role)
                        .map(|n| n.rect().center());
                if let Some(at) = at {
                    s.click_at(at, Modifiers::NONE);
                    s.settle();
                }
                at.is_some()
            };
            let listed = click(&mut self.s, egui::Role::ListItem, category.name());
            if category.pages().len() > 1 {
                click(&mut self.s, egui::Role::Tab, page.name());
            }
            self.note(format!("settings page {} (listed: {listed})", page.name()));
            true
        }
    }

    /// The stage whose editor is in front.
    fn stage(window: &openlab_app::ui::window::Window) -> Option<u128> {
        window.settings.open_stages().last().map(|s| s.0.as_u128())
    }

    /// The app starts again: its windows have no sizes yet.
    pub fn forget() {
        SIZES.with(|m| m.borrow_mut().clear());
        ROOM.with(|r| r.set(None));
    }

    /// Gives a window the size a scenario names, kept for its shots.
    pub fn size(s: &mut Screen, which: Which, inside: egui::Vec2) -> Option<egui::Vec2> {
        SIZES.with(|m| m.borrow_mut().insert(which, inside));
        resize(s, which, inside)
    }

    /// The tool window a focus name stands for, if it is one.
    pub fn which(s: &Screen, focus: &str) -> Option<Which> {
        let window = s.h.state().windows().first().map(|_| s.window())?;
        Some(match focus {
            "settings" => Which::of(Tool::Settings),
            "preferences" => Which::of(Tool::Preferences),
            "timecode-status" => Which::of(Tool::TimecodeStatus),
            "overrides" => Which::of(Tool::Overrides),
            "status" => Which::of(Tool::Status),
            "missing" => Which::of(Tool::MissingFiles),
            "about" => Which::of(Tool::About),
            "inspector-window" => Which::of(Tool::Inspector),
            "effect-window" => *window.effect_windows.windows().last()?,
            "list-window" => Which::part(Tool::List, u128::from(window.list_windows.first()?.id)),
            "patch-editor" => Which::part(Tool::PatchEditor, window.settings.patch?.0.as_u128()),
            "stage-editor" => Which::part(Tool::StageEditor, stage(window)?),
            "resize-stage" => Which::part(Tool::ResizeStage, stage(window)?),
            "route-editor" => Which::of(Tool::RouteEditor),
            "template-new" => Which::of(Tool::TemplateChooser),
            "template-manage" => Which::of(Tool::TemplateManager),
            "template-rename" => Which::of(Tool::TemplateRename),
            _ => return None,
        })
    }

    /// The tool window's frame as drawn, egui's title bar included.
    pub fn frame(s: &Screen, which: Which) -> Option<egui::Rect> {
        let owner = owner(s, which.tool);
        let id = egui::Id::unique(("tool window", owner, which));
        s.h.ctx.memory(|m| m.area_rect(id))
    }

    pub fn shown(s: &Screen, which: Which) -> bool {
        let id = egui::Id::unique(("tool window", owner(s, which.tool), which));
        let layer = egui::LayerId::new(egui::Order::Middle, id);
        s.h.ctx.memory(|m| m.areas().is_visible(&layer))
    }

    /// Whose a tool window is: Preferences and the timecode windows are the app's, not a
    /// workspace's.
    fn owner(s: &Screen, tool: Tool) -> u64 {
        match tool {
            Tool::Preferences => u64::MAX,
            Tool::TimecodeStatus | Tool::TimecodeMonitor => openlab_app::ui::timecode_status::OWNER,
            Tool::TemplateChooser | Tool::TemplateManager | Tool::TemplateRename => {
                openlab_app::ui::templates::OWNER
            }
            _ => s.window().key.0,
        }
    }

    /// The height of egui's title bar over a tool window's inside.
    fn title_bar(s: &Screen) -> f32 {
        let style = s.h.ctx.global_style();
        let font = style.text_styles[&egui::TextStyle::Heading].size;
        let margin = style.spacing.window_margin;
        // As egui lays a window's title out: its heading row and the margin round it.
        (font.max(style.spacing.interact_size.y) + f32::from(margin.top) + f32::from(margin.bottom))
            .round()
    }

    /// Makes the workspace window large enough for a tool window `inside` big, then drags the
    /// tool window's corner until its inside is that size.
    pub fn resize(s: &mut Screen, which: Which, inside: egui::Vec2) -> Option<egui::Vec2> {
        // The system stops a window at its least size.
        let inside = if which.tool == Tool::Effect {
            inside
        } else {
            inside.max(which.tool.spec().least)
        };
        let room = egui::vec2((inside.x + 400.0).max(1200.0), inside.y + 600.0 + MENU_BAR);
        if ROOM.with(std::cell::Cell::get).is_none() {
            let was = s.h.ctx.content_rect().size();
            ROOM.with(|r| r.set(Some(was)));
        }
        s.h.set_size(room);
        s.frame();
        s.frame();
        // Up to the top left of the room first, so it can grow right and down.
        let at = frame(s, which)?;
        let grip = egui::pos2(at.center().x, at.top() + 8.0);
        s.drag(grip, grip + (egui::pos2(20.0, 220.0) - at.min));
        for _ in 0..3 {
            let at = frame(s, which)?;
            let want = egui::vec2(inside.x, inside.y + title_bar(s));
            let delta = want - at.size();
            if delta.length() < 0.5 {
                break;
            }
            let corner = at.max - egui::vec2(2.0, 2.0);
            s.drag(corner, corner + delta);
        }
        let at = frame(s, which)?;
        Some(egui::vec2(at.width(), at.height() - title_bar(s)))
    }

    /// Closes a tool window by its title bar's button.
    pub fn close(s: &mut Screen, which: Which) {
        let Some(at) = frame(s, which) else { return };
        // egui's close button sits at the title bar's right, inside the window margin.
        let style = s.h.ctx.global_style();
        let margin = f32::from(style.spacing.window_margin.right);
        let button = style.spacing.interact_size.y;
        let x = egui::pos2(
            at.right() - margin - button / 2.0,
            at.top() + title_bar(s) / 2.0,
        );
        s.click_at(x, Modifiers::NONE);
        s.settle();
    }

    /// Closes the status, Preferences, About and list windows drawn over the workspace window,
    /// by their title bars' close buttons: the ones closed.
    pub fn close_all(s: &mut Screen) -> Vec<Tool> {
        let mut closed = Vec::new();
        let lists = s.window().list_windows.iter();
        let lists: Vec<Which> = lists
            .map(|l| Which::part(Tool::List, u128::from(l.id)))
            .collect();
        let tools = [
            Tool::Status,
            Tool::Preferences,
            Tool::About,
            Tool::Overrides,
            Tool::TimecodeStatus,
            Tool::TimecodeMonitor,
            Tool::MissingFiles,
        ]
        .map(Which::of);
        let effects = s.window().effect_windows.windows();
        for which in tools.into_iter().chain(lists).chain(effects) {
            let tool = which.tool;
            if !shown(s, which) {
                continue;
            }
            close(s, which);
            if !shown(s, which) {
                closed.push(tool);
            }
        }
        closed
    }

    /// Writes the picture of the tool window's inside to `path`.
    pub fn shot(s: &mut Screen, which: Which, scale: f32, path: &Path) -> Option<egui::Vec2> {
        let at = frame(s, which)?;
        let inside =
            egui::Rect::from_min_max(egui::pos2(at.left(), at.top() + title_bar(s)), at.max);
        cut(s, inside, scale, path)
    }

    /// Writes the picture of `inside`, in points, to `path`.
    pub fn cut(s: &mut Screen, inside: egui::Rect, scale: f32, path: &Path) -> Option<egui::Vec2> {
        let image = s.h.render().ok()?;
        let (w, h) = (image.width() as usize, image.height() as usize);
        let px = |v: f32| (v * scale).round().max(0.0) as usize;
        let (x0, y0) = (px(inside.left()).min(w), px(inside.top()).min(h));
        let (x1, y1) = (px(inside.right()).min(w), px(inside.bottom()).min(h));
        let raw = image.as_raw();
        let mut cut = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            cut.extend_from_slice(&raw[(y * w + x0) * 4..(y * w + x1) * 4]);
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path).ok()?);
        let mut png = png::Encoder::new(file, (x1 - x0) as u32, (y1 - y0) as u32);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header().ok()?.write_image_data(&cut).ok()?;
        Some(inside.size())
    }
}

/// A tile as the Mac's steps name it: "row,column".
fn tile_at(text: &str) -> Option<(u16, u16)> {
    let (row, column) = text.split_once(',')?;
    Some((row.trim().parse().ok()?, column.trim().parse().ok()?))
}
