// SPDX-License-Identifier: GPL-3.0-or-later

//! The controls the Mac's steps name by their identifiers, found here by what a screen reader
//! calls them, and worked as the operator works them.

use eframe::egui::{Key, Modifiers, Rect, Role, pos2, vec2};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use openlab_app::geometry::{Fade, Field, Reset};
use openlab_app::strings::{self, settings as words};
use openlab_app::ui::actions::Action;
use openlab_app::ui::settings::Page;

use openlab_core::protocol::Request;
use openlab_core::{Axis, OscControlAction, PatchPlace, RowSize};
use serde_json::Value;

use super::{Run, tool_shots};

/// The virtual outputs of the test engine, in the Mac runner's order.
const OUTPUTS: [&str; 2] = ["openlab:virtual", "openlab:virtual-2"];

/// What the Mac's patch board holds left of and over its crosspoints, and its whole width.
const PATCH_NAMES: f32 = 164.0;
const PATCH_FADERS: f32 = 191.0;
const PATCH_WIDTH: f32 = 544.0;

/// What a control is and what it is called.
type Named = (Role, String);

fn named(role: Role, name: impl Into<String>) -> Option<Named> {
    Some((role, name.into()))
}

/// The row an identifier ends in, counted from 1, and what is before it.
fn numbered(id: &str) -> Option<(&str, usize)> {
    let (stem, n) = id.rsplit_once('-')?;
    Some((stem, n.parse().ok()?))
}

/// The turn an identifier's last letter names.
fn axis(id: &str) -> Option<Axis> {
    match id.rsplit('-').next()? {
        "x" => Some(Axis::X),
        "y" => Some(Axis::Y),
        "z" => Some(Axis::Z),
        _ => None,
    }
}

/// A row's pop-up on the Audition page, or its Edit button.
fn of_audition(id: &str) -> Option<Named> {
    let row = |id: &str| {
        Some(match id {
            "audio" => words::AUDITION_AUDIO,
            "video" => words::AUDITION_VIDEO,
            "midi" => words::AUDITION_MIDI,
            "timecode" => words::AUDITION_TIMECODE,
            "network" => words::AUDITION_NETWORK,
            "patch_cues" => words::AUDITION_PATCH_CUES,
            _ => return None,
        })
    };
    if id == "windows" {
        return named(Role::Button, words::AUDITION_WINDOWS);
    }
    match id.strip_prefix("edit-") {
        Some(id) => named(Role::Button, words::audition_edit(row(id)?)),
        None => named(Role::ComboBox, row(id)?),
    }
}

impl Run<'_> {
    /// The control `id` names, if this runner knows it.
    fn control(&self, id: &str) -> Option<Named> {
        match id {
            _ if id.starts_with("stage-editor-") => self.of_stage_editor(id),
            _ if id.starts_with("resize-stage-") => of_resize(id),
            _ if id.starts_with("route-editor-") => of_route(id),
            _ if id.starts_with("settings-video-") => self.of_video(id),
            _ if id.starts_with("settings-") => self.of_settings(id),
            _ if id.starts_with("patch-editor-") => {
                self.of_patch_effects(id).or_else(|| of_patch_editor(id))
            }
            _ if id.starts_with("fade-") => of_fade(id),
            // A Network cue's path has the Fade's controls.
            _ if id.starts_with("network-path-") => of_fade(&id.replacen("network", "fade", 1)),
            _ if id.starts_with("playlist-crossfade") => of_crossfade(id),
            _ if id.starts_with("inspector-geometry-") => of_geometry(id),
            _ if id.starts_with("inspector-") => of_inspector(id),
            _ if id.starts_with("log-") => of_log(id),
            "transport-pause" => named(Role::Button, strings::action(Action::PauseAll)),
            "transport-resume" => named(Role::Button, strings::action(Action::ResumeAll)),
            "levels-default" => named(Role::Button, strings::LEVEL_DEFAULTS),
            _ => None,
        }
    }

    /// The menus and effect rows of a patch's outputs: `patch-editor-output-add-2`,
    /// `patch-editor-device-1-effect-row-edit-3`.
    fn of_patch_effects(&self, id: &str) -> Option<Named> {
        use openlab_app::strings::effects as fx;
        let rest = id.strip_prefix("patch-editor-")?;
        let (cue_side, rest) = match rest.strip_prefix("output-") {
            Some(rest) => (true, rest),
            None => (false, rest.strip_prefix("device-")?),
        };
        let place = |n: usize| {
            let output = n.checked_sub(1)?;
            Some(if cue_side {
                PatchPlace::Output { output }
            } else {
                PatchPlace::DeviceOutput {
                    device_output: u32::try_from(output).ok()?,
                }
            })
        };
        if let Some(n) = rest.strip_prefix("add-").and_then(|n| n.parse().ok()) {
            return named(Role::ComboBox, fx::add_to(&fx::place(place(n)?)));
        }
        if let Some(n) = rest.strip_prefix("channels-").and_then(|n| n.parse().ok()) {
            return named(Role::ComboBox, fx::channels_of(&fx::place(place(n)?)));
        }
        let (n, row) = rest.split_once("-effect-row")?;
        let at = place(n.parse().ok()?)?;
        let (stem, row) = numbered(row)?;
        let patch = self.s.window().settings.patch?;
        let patches = &self.s.store().workspace().patches;
        let patch = patches.iter().find(|p| p.id == patch)?;
        let effects = openlab_app::effects::chain(patch, at)?.effects;
        let title = openlab_app::effects::title(effects.to_vec().get(row.checked_sub(1)?)?);
        let name = fx::of_output(&title, &fx::place(at));
        match stem {
            "" => named(Role::ListItem, name),
            "-edit" => named(Role::Button, fx::row_edit(&name)),
            "-on" => named(Role::CheckBox, fx::row_on(&name)),
            "-remove" => named(Role::Button, fx::row_remove(&name)),
            _ => None,
        }
    }

    fn of_stage_editor(&self, id: &str) -> Option<Named> {
        let letter = |n: usize| char::from(b'A' + n as u8 - 1).to_string();
        let fixed = match id {
            "stage-editor-resize" => (Role::Button, words::RESIZE),
            "stage-editor-new-region" => (Role::ComboBox, words::NEW_REGION),
            "stage-editor-scale" => (Role::ComboBox, words::SCALE),
            "stage-editor-guides" => (Role::CheckBox, words::GUIDES_OF_STAGE),
            "stage-editor-grid-options" => (Role::Button, words::GRID_SETTINGS),
            "stage-editor-clear-mask" => (Role::Button, words::MASK_CLEAR),
            "stage-editor-blend-auto" => (Role::CheckBox, words::BLEND_AUTO),
            "stage-editor-blend-right" => (Role::TextInput, words::BLEND_SIDES[2]),
            "stage-editor-blend-gamma" => (Role::TextInput, words::BLEND_GAMMA),
            "stage-editor-region-width" => (Role::TextInput, words::REGION_WIDTH),
            "stage-editor-canvas" => (Role::Image, words::CANVAS),
            "stage-editor-warp-canvas" => (Role::Image, words::WARP_CANVAS),
            "stage-editor-warp-kind" => (Role::ComboBox, words::WARP_KIND),
            "stage-editor-warp-guides" => (Role::ComboBox, words::WARP_GUIDES_POPUP),
            _ => {
                let (stem, n) = numbered(id)?;
                return match stem {
                    "stage-editor-region" => named(Role::RadioButton, words::region(&letter(n))),
                    "stage-editor-region-grid" => {
                        named(Role::CheckBox, words::region_grid(&letter(n)))
                    }
                    "stage-editor-region-route" => {
                        named(Role::ComboBox, words::region_route(&letter(n)))
                    }
                    _ => None,
                };
            }
        };
        named(fixed.0, fixed.1)
    }

    /// The stage or route in row `n` of the Video page shown.
    fn video_row(&self, n: usize) -> Option<String> {
        let show = self.s.store().workspace();
        if self.s.window().settings_page == Page::VideoOutputs {
            show.routes.get(n - 1).map(|r| r.name.clone())
        } else {
            show.stages.get(n - 1).map(|s| s.name.clone())
        }
    }

    fn of_video(&self, id: &str) -> Option<Named> {
        if id == "settings-video-add" {
            let routes = self.s.window().settings_page == Page::VideoOutputs;
            let name = if routes {
                words::NEW_ROUTE
            } else {
                words::NEW_STAGE
            };
            return named(Role::ComboBox, name);
        }
        let (stem, n) = numbered(id)?;
        let row = self.video_row(n)?;
        match stem {
            "settings-video-edit" => named(Role::Button, words::edit_named(&row)),
            "settings-video-monitor" => named(Role::Button, words::monitor_of(&row)),
            "settings-video-remove" => named(Role::Button, words::remove_named(&row)),
            "settings-video-name" => {
                named(Role::TextInput, words::row_field(words::COL_NAME, n - 1))
            }
            "settings-video-layout" => {
                named(Role::ComboBox, words::row_field(words::COL_LAYOUT, n - 1))
            }
            "settings-video-guides" => named(Role::CheckBox, words::guides_of(&row)),
            "settings-video-guide-colour" => named(Role::Button, words::guide_colour_of(&row)),
            _ => None,
        }
    }

    fn of_settings(&self, id: &str) -> Option<Named> {
        let fixed = match id {
            "settings-open-cue" => (Role::CheckBox, words::OPEN_CUE_NUMBER),
            "settings-close-cue" => (Role::CheckBox, words::CLOSE_CUE_NUMBER),
            "settings-open-cue-field" => (Role::TextInput, words::OPEN_CUE_NUMBER),
            "settings-close-cue-field" => (Role::TextInput, words::CLOSE_CUE_NUMBER),
            "settings-go-interval-field" => (Role::TextInput, words::GO_INTERVAL),
            "settings-copy-media" => (Role::CheckBox, words::COPY_MEDIA_ON_ADD),
            "settings-osc-add" => (Role::Button, words::NEW_PASSCODE),
            "settings-osc-none-view" => {
                return named(Role::CheckBox, format!("{} none", words::RIGHT_VIEW));
            }
            "settings-osc-none-control" => {
                return named(Role::CheckBox, format!("{} none", words::RIGHT_CONTROL));
            }
            "settings-osc-enabled" => (Role::CheckBox, words::OSC_ENABLED),
            "settings-patch-add" => (Role::Button, words::NEW_PATCH),
            "settings-network-add" => (Role::Button, words::NEW_DESTINATION),
            "settings-midi-add" => (Role::Button, words::NEW_MIDI_PATCH),
            _ => {
                // A click on the key's box waits for a key, as its Capture button does.
                if let Some(name) = id.strip_prefix("settings-keys-") {
                    let name = name.strip_prefix("capture-").unwrap_or(name);
                    return named(Role::TextInput, words::transport_key(name));
                }
                if let Some(name) = id.strip_prefix("settings-osc-controls-") {
                    let action = OscControlAction::ALL
                        .into_iter()
                        .find(|a| format!("{a:?}").to_lowercase() == name.replace('_', ""))?;
                    return named(Role::TextInput, action.words());
                }
                if let Some(row) = id.strip_prefix("settings-audition-") {
                    return of_audition(row);
                }
                let (stem, n) = numbered(id)?;
                let field = |column: &str| words::row_field(column, n - 1);
                let passcode = || {
                    let access = &self.s.store().workspace().settings.osc_access;
                    let row = access.passcodes.get(n.checked_sub(1)?)?;
                    Some(row.passcode.clone())
                };
                let right = |right: &str| Some(format!("{right} {}", passcode()?));
                return match stem {
                    "settings-osc-code" => named(Role::TextInput, field(words::PASSCODE)),
                    "settings-osc-view" => named(Role::CheckBox, right(words::RIGHT_VIEW)?),
                    "settings-osc-edit" => named(Role::CheckBox, right(words::RIGHT_EDIT)?),
                    "settings-osc-control" => named(Role::CheckBox, right(words::RIGHT_CONTROL)?),
                    "settings-patch-name" => named(Role::TextInput, field(words::COL_NAME)),
                    "settings-patch-device" => named(Role::ComboBox, field(words::COL_DEVICE)),
                    "settings-midi-name" => named(Role::TextInput, field(words::COL_NAME)),
                    "settings-midi-device" => {
                        named(Role::ComboBox, field(words::COL_OUTPUT_DEVICE))
                    }
                    "settings-network-message" => named(Role::ComboBox, field(words::COL_SENDS)),
                    "settings-network-interface" => {
                        named(Role::ComboBox, field(words::COL_INTERFACE))
                    }
                    _ => None,
                };
            }
        };
        named(fixed.0, fixed.1)
    }

    /// Whether the window in front, or the workspace window's own part, holds a control there.
    fn in_front(&self, at: Rect) -> bool {
        let over = tool_shots::which(&self.s, &self.focus)
            .and_then(|which| tool_shots::frame(&self.s, which));
        over.is_none_or(|over| over.contains(at.center()))
    }

    /// Where a control is drawn: the last of its name in the window in front, which is over the
    /// others.
    fn at_named(&self, (role, name): &Named) -> Option<Rect> {
        self.s
            .h
            .query_all_by_label(name)
            .filter(|n| n.accesskit_node().role() == *role)
            .map(|n| n.rect())
            .filter(|r| self.in_front(*r))
            .last()
    }

    /// Any menu item with these words, however spaced: the menu opened last.
    fn menu_words(&self, item: &str) -> Option<Rect> {
        let plain = |s: &str| s.replace([' ', '\u{a0}'], "").to_lowercase();
        let item = plain(item);
        let roles = [
            Role::Button,
            Role::MenuItem,
            Role::RadioButton,
            Role::CheckBox,
        ];
        self.s
            .h
            .query_all_by(|n| {
                roles.contains(&n.role()) && n.label().is_some_and(|l| plain(&l) == item)
            })
            .map(|n| n.rect())
            .next_back()
    }

    fn named_control(&mut self, step: &Value, id: &str) -> Option<Result<Rect, ()>> {
        let control = self.control(id)?;
        if let Some(at) = self.at_named(&control) {
            return Some(Ok(at));
        }
        self.skip(step, &format!("not drawn: {control:?}"));
        Some(Err(()))
    }

    /// A step on a control this file names: true when it was one.
    pub(super) fn control_step(&mut self, step: &Value, action: &str, id: &str) -> bool {
        // A dialog that closed gives the keys back to the window it was over.
        if let Some(which) = tool_shots::which(&self.s, &self.focus)
            && !tool_shots::shown(&self.s, which)
        {
            self.focus = match self.focus.as_str() {
                "resize-stage" => "stage-editor",
                "route-editor" | "stage-editor" => "settings",
                same => same,
            }
            .into();
        }
        match (action, id) {
            // Two segments, picked by which half the Mac's step clicks.
            ("click", "stage-editor-tabs" | "stage-editor-mode") => {
                let second = step["at"][0].as_f64().unwrap_or(0.0) > 0.5;
                let name = match (id, second) {
                    ("stage-editor-tabs", false) => words::TAB_LAYOUT,
                    ("stage-editor-tabs", true) => words::TAB_WARPING,
                    (_, false) => words::MODE_MOVE,
                    (_, true) => words::MODE_DRAW,
                };
                self.click_words(step, name);
                return true;
            }
            ("click", "stage-editor-warp-columns-stepper" | "stage-editor-warp-rows-stepper") => {
                let name = if id.contains("columns") {
                    words::MESH_ACROSS_STEPPER
                } else {
                    words::MESH_DOWN_STEPPER
                };
                let up = step["at"][1].as_f64().unwrap_or(0.0) < 0.5;
                self.click_words(step, &format!("{name} {}", if up { "+" } else { "-" }));
                return true;
            }
            ("click", "fade-geometry-curve-path") => {
                let path = step["at"][0].as_f64().unwrap_or(0.0) > 0.5;
                let name = if path {
                    strings::FADE_ALONG_PATH
                } else {
                    strings::FADE_ALONG_CURVE
                };
                self.click_words(step, name);
                return true;
            }
            // The field a double click on a board's box opened has the keys.
            ("type", "levels-field" | "fade-field")
            | ("type", "patch-editor-crosspoint-field" | "patch-editor-main-field") => {
                if self.s.h.ctx.text_edit_focused() {
                    self.typed(step);
                } else {
                    self.skip(step, "no box's field is open");
                }
                return true;
            }
            ("double_click", "levels-matrix" | "fade-matrix" | "patch-editor-matrix") => {
                if let Some(at) = self.box_at(step) {
                    self.s.double_click_at(at.center());
                    self.s.settle();
                    self.note(format!("double-click {id}: the box at {at:?}"));
                }
                return true;
            }
            ("click", "levels-matrix" | "fade-matrix") => {
                if let Some(at) = self.box_at(step) {
                    self.s.click_at(at.center(), Modifiers::NONE);
                    self.s.settle();
                    self.note(format!("click {id}: the box at {at:?}"));
                }
                return true;
            }
            ("scroll", "levels-matrix" | "fade-matrix") => {
                if let Some(at) = self.box_at(step) {
                    self.wheel(step, at.center());
                }
                return true;
            }
            ("scroll", "cue-list") => {
                let rows = self.s.row_names();
                match rows.iter().find(|t| self.row_in_view(t)) {
                    Some(row) => self.wheel(step, self.s.row(row).center()),
                    None => self.skip(step, "no row in view"),
                }
                return true;
            }
            // A column's title pressed: a time column then counts the other way.
            ("drag", "cue-list") if step["header"].is_string() => {
                let rows = self.s.row_names();
                let top = rows
                    .iter()
                    .filter_map(|t| self.s.row_drawn(t))
                    .map(|r| r.top());
                let top = top.fold(f32::MAX, f32::min);
                let title = step["header"].as_str().unwrap_or("");
                let words = self.s.drawn_words().into_iter();
                match words
                    .filter(|(word, at, _)| word == title && at.y < top)
                    .map(|(_, at, _)| at)
                    .next()
                {
                    Some(at) => {
                        self.s.click_at(at, Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click the {title} title"));
                    }
                    None => self.skip(step, "no column of that title"),
                }
                return true;
            }
            // A row dropped on another, at the part of it `to` says.
            ("drag", "cue-list") if step["to_row"].is_string() => {
                let find = |wanted: &str| {
                    let titles = self.s.row_names();
                    let title = titles.iter().find(|t| {
                        let mut parts = t.split(" \u{b7} ");
                        parts.clone().next() == Some(wanted) || parts.any(|p| p == wanted)
                    })?;
                    Some(self.s.row(title))
                };
                let from = find(step["row"].as_str().unwrap_or(""));
                let to = find(step["to_row"].as_str().unwrap_or(""));
                let (Some(from), Some(to)) = (from, to) else {
                    self.skip(step, "no such row");
                    return true;
                };
                let x = step["to"][0].as_f64().unwrap_or(0.5) as f32;
                let y = step["to"][1].as_f64().unwrap_or(0.5) as f32;
                let copies = step["modifiers"][0] == "option";
                let keys = if copies {
                    Modifiers::ALT
                } else {
                    Modifiers::NONE
                };
                let to = to.min + to.size() * vec2(x, y);
                self.s.carry(from.center(), to, keys);
                if let Some(name) = step["held"].as_str() {
                    self.shot(name);
                }
                self.s.let_go(to, keys);
                self.note(format!("drag row {} on {}", step["row"], step["to_row"]));
                return true;
            }
            ("click", _) if id.starts_with("settings-keys-clear-") => {
                let name = words::transport_key(id.trim_start_matches("settings-keys-clear-"));
                let row = self.at_named(&(Role::TextInput, name.to_owned()));
                let clear = row.and_then(|row| {
                    (self.s.h.query_all_by_label(words::CLEAR).map(|n| n.rect()))
                        .filter(|r| r.left() > row.right() && row.y_range().contains(r.center().y))
                        .min_by(|a, b| a.left().total_cmp(&b.left()))
                });
                match clear {
                    Some(at) => {
                        self.s.click_at(at.center(), Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click {id}"));
                    }
                    None => self.skip(step, "no such row drawn"),
                }
                return true;
            }
            ("click", _) if id.starts_with("settings-row-size-") => {
                let size = match id.trim_start_matches("settings-row-size-") {
                    "small" => RowSize::Small,
                    "large" => RowSize::Large,
                    _ => RowSize::Medium,
                };
                // The first of the two rows of sizes: the second is a cart's tiles'.
                let at = (self.s.h)
                    .query_all_by_role_and_label(Role::RadioButton, strings::row_size(size))
                    .map(|n| n.rect())
                    .min_by(|a, b| a.top().total_cmp(&b.top()));
                match at {
                    Some(at) => {
                        self.s.click_at(at.center(), Modifiers::NONE);
                        self.s.settle();
                        self.note(format!("click {id}"));
                    }
                    None => self.skip(step, "not drawn"),
                }
                return true;
            }
            ("remove_stage", name) => {
                self.remove_stage(step, name);
                return true;
            }
            ("device", change) => {
                self.device(step, change);
                return true;
            }
            _ => {}
        }
        // The Mac's effect windows stand beside the editor; here one lies over its rows.
        if id.starts_with("patch-editor-") {
            for which in self.s.window().effect_windows.windows() {
                tool_shots::close(&mut self.s, which);
            }
        }
        let at = match self.named_control(step, id) {
            None => return false,
            Some(Err(())) => return true,
            Some(Ok(at)) => at,
        };
        let point = |part: &Value| {
            let x = part[0].as_f64().unwrap_or(0.5) as f32;
            let y = part[1].as_f64().unwrap_or(0.5) as f32;
            at.min + at.size() * vec2(x, y)
        };
        match action {
            "click" => self.s.click_at(point(&step["at"]), Modifiers::NONE),
            "double_click" => self.s.double_click_at(point(&step["at"])),
            "drag" => self.s.drag(point(&step["from"]), point(&step["to"])),
            "hover" => {
                self.s.h.hover_at(point(&step["at"]));
                for _ in 0..45 {
                    self.s.frame();
                }
            }
            "type" => {
                self.s.click_at(at.center(), Modifiers::NONE);
                self.typed(step);
                return true;
            }
            "open_menu" | "choose" => {
                // The Mac's runner shuts the menu an earlier step left open.
                eframe::egui::Popup::close_all(&self.s.h.ctx);
                self.s.frame();
                self.s.click_at(at.center(), Modifiers::NONE);
                self.s.settle();
                if let Some(sub) = step["submenu"].as_str() {
                    match self.menu_words(sub) {
                        Some(row) => {
                            self.s.h.hover_at(row.center());
                            for _ in 0..10 {
                                self.s.frame();
                            }
                        }
                        None => self.skip(step, "no such submenu"),
                    }
                }
                if action == "choose" {
                    let item = step["item"].as_str().unwrap_or("");
                    match self.menu_words(item) {
                        Some(row) => self.s.click_at(row.center(), Modifiers::NONE),
                        None => {
                            self.s.key(Modifiers::NONE, Key::Escape);
                            self.skip(step, "the menu has no such item");
                        }
                    }
                }
            }
            _ => {
                self.skip(step, "not done to this control here");
                return true;
            }
        }
        self.s.settle();
        // The engine says what the stages show at most ten times a second of its clock.
        if id.starts_with("stage-editor-") || id.starts_with("settings-video-") {
            self.s.advance(0.1);
        }
        self.note(format!("{action} {id}"));
        true
    }

    /// Types over what the field with the keys holds.
    pub fn typed(&mut self, step: &Value) {
        self.s.key_down(Modifiers::COMMAND, Key::A, false);
        let text = step["text"].as_str().unwrap_or("");
        if text.is_empty() {
            self.s.key(Modifiers::NONE, Key::Backspace);
        }
        self.s.type_text(text);
        if step["enter"] != Value::Bool(false) {
            self.s.key(Modifiers::NONE, Key::Enter);
        }
        self.s.settle();
        self.note(format!("type {} {text:?}", step["type"]));
    }

    fn click_words(&mut self, step: &Value, name: &str) {
        let at = (self.s.h.query_all_by_label(name))
            .filter(|n| n.accesskit_node().role() != Role::Label)
            .map(|n| n.rect())
            .filter(|r| self.in_front(*r))
            .last();
        match at {
            Some(at) => {
                self.s.click_at(at.center(), Modifiers::NONE);
                self.s.settle();
                self.note(format!("click {name}"));
            }
            None => self.skip(step, &format!("not drawn: {name}")),
        }
    }

    /// The box of a board nearest to where the Mac's step points: the boards hold the same boxes
    /// at the same places.
    fn box_at(&mut self, step: &Value) -> Option<Rect> {
        // A box half past the window's edge can be told of too, but not clicked.
        let window = self.s.h.ctx.content_rect();
        let boxes: Vec<Rect> = (self.s.h.query_all_by_role(Role::SpinButton))
            .map(|n| n.rect())
            .filter(|r| self.in_front(*r) && window.contains(r.center()) && r.width() < 80.0)
            .collect();
        let whole = boxes.iter().fold(Rect::NOTHING, |all, r| all.union(*r));
        if !whole.is_positive() {
            self.skip(step, "the board is not drawn");
            return None;
        }
        let bars = self
            .s
            .h
            .query_all_by_role(Role::ScrollBar)
            .map(|n| n.rect());
        let bars: Vec<Rect> = bars.filter(|r| self.in_front(*r)).collect();
        let right = (bars.iter())
            .filter(|b| b.height() > b.width() && b.left() >= whole.left())
            .map(|b| b.right())
            .fold(whole.right(), f32::max);
        let bottom = (bars.iter())
            .filter(|b| b.width() > b.height() && b.top() >= whole.top())
            .map(|b| b.bottom())
            .fold(whole.bottom(), f32::max);
        // The Mac's levels board is its boxes alone. Its patch board has the names and levels left of
        // the crosspoints, the faders over them and the empty pane right of them too.
        let board = if step["double_click"] == "patch-editor-matrix" {
            let least = whole.min - vec2(PATCH_NAMES, PATCH_FADERS);
            Rect::from_min_max(least, pos2(least.x + PATCH_WIDTH, bottom))
        } else {
            Rect::from_min_max(whole.min, pos2(right, bottom))
        };
        let part = &step["at"];
        let x = part[0].as_f64().unwrap_or(0.5) as f32;
        let y = part[1].as_f64().unwrap_or(0.5) as f32;
        let want = board.min + board.size() * vec2(x, y);
        let near = |r: &Rect| r.distance_to_pos(want);
        boxes
            .iter()
            .copied()
            .min_by(|a, b| near(a).total_cmp(&near(b)))
    }

    /// A stage's remove button, and the answer to what it asks.
    fn remove_stage(&mut self, step: &Value, name: &str) {
        self.click_words(step, &words::remove_named(name));
        match step["answer"].as_str() {
            Some("delete") => {
                self.click_words(step, strings::action(Action::Delete));
            }
            Some("cancel") => self.click_words(step, strings::CANCEL),
            _ => {}
        }
    }

    /// One of the test engine's outputs lost, found again or made the system's.
    fn device(&mut self, step: &Value, change: &str) {
        let output = step["output"].as_u64().unwrap_or(1) as usize;
        let Some(device) = OUTPUTS.get(output.wrapping_sub(1)) else {
            return self.skip(step, "no such output");
        };
        let device = (*device).to_owned();
        let request = match change {
            "lose" => Request::LoseDevice {
                device: Some(device),
            },
            "restore" => Request::RestoreDevice {
                device: Some(device),
            },
            "default" => Request::SetDefaultDevice { device },
            _ => return self.skip(step, "no such change"),
        };
        if let Err(e) = self.s.request(request) {
            return self.skip(step, &format!("refused: {e:?}"));
        }
        self.s.advance(0.1);
        self.note(format!("device {change} {output}"));
    }
}

fn of_resize(id: &str) -> Option<Named> {
    let fixed = match id {
        "resize-stage-ok" => (Role::Button, strings::OK),
        "resize-stage-cancel" => (Role::Button, words::CANCEL),
        "resize-stage-width" => (Role::TextInput, words::WIDTH_PIXELS),
        "resize-stage-height" => (Role::TextInput, words::HEIGHT_PIXELS),
        "resize-stage-keep-shape" => (Role::CheckBox, words::KEEP_SHAPE),
        "resize-stage-mode" => (Role::ComboBox, words::RESIZE_REGIONS),
        _ => {
            let n: usize = id.strip_prefix("resize-stage-anchor-")?.parse().ok()?;
            return named(Role::Button, words::anchor(n / 3, n % 3));
        }
    };
    named(fixed.0, fixed.1)
}

fn of_route(id: &str) -> Option<Named> {
    let (role, name) = match id {
        "route-editor-ok" => (Role::Button, strings::OK),
        "route-editor-cancel" => (Role::Button, words::CANCEL),
        "route-editor-rear" => (Role::CheckBox, words::REAR),
        "route-editor-rotation" => (Role::ComboBox, words::ROTATION_LABEL),
        "route-editor-scaling" => (Role::ComboBox, words::SCALING_LABEL),
        _ => return None,
    };
    named(role, name)
}

fn of_patch_editor(id: &str) -> Option<Named> {
    let fixed = match id {
        "patch-editor-copy" => (Role::ComboBox, words::COPY_ROUTING),
        "patch-editor-count" => (Role::TextInput, words::OUTPUT_COUNT),
        "patch-editor-unmute" => (Role::Button, words::UNMUTE_ALL),
        _ => {
            let (stem, n) = numbered(id)?;
            let at = n.checked_sub(1)?;
            return match stem {
                "patch-editor-output-field" => named(Role::TextInput, words::output_level(at)),
                "patch-editor-output-name" => named(Role::TextInput, words::output_name(at)),
                "patch-editor-device-mute" | "patch-editor-device-solo" => {
                    let long = if stem.ends_with("mute") {
                        words::MUTE
                    } else {
                        words::SOLO
                    };
                    let output = words::device_output(at as u32);
                    named(Role::Button, format!("{long} {output}"))
                }
                "patch-editor-device-field" => {
                    named(Role::TextInput, words::device_output_level(at as u32))
                }
                _ => None,
            };
        }
    };
    named(fixed.0, fixed.1)
}

fn of_crossfade(id: &str) -> Option<Named> {
    let fixed = match id {
        "playlist-crossfade" => (Role::CheckBox, strings::CROSSFADE),
        "playlist-crossfade-time" => (Role::TextInput, strings::CROSSFADE_TIME),
        "playlist-crossfade-reset" => (Role::Button, strings::CROSSFADE_RESET),
        "playlist-crossfade-out" => (Role::ComboBox, strings::CROSSFADE_OUT),
        "playlist-crossfade-in" => (Role::ComboBox, strings::CROSSFADE_IN),
        // Each curve takes the whole graph.
        "playlist-crossfade-graph" => (Role::Image, strings::CROSSFADE_OUT),
        "playlist-crossfade-point-time" => (Role::TextInput, strings::CROSSFADE_POINT_TIME),
        "playlist-crossfade-point-level" => (Role::TextInput, strings::CROSSFADE_POINT_LEVEL),
        _ => return None,
    };
    named(fixed.0, fixed.1)
}

fn of_fade(id: &str) -> Option<Named> {
    let fixed = match id {
        "fade-curve" => (Role::ComboBox, strings::CURVE_SHAPE),
        "fade-curve-lock" => (Role::Button, strings::CURVE_LOCK),
        "fade-curve-rising" => (Role::Image, strings::CURVE_RISING),
        "fade-curve-falling" => (Role::Image, strings::CURVE_FALLING),
        "fade-audio-domain" => (Role::ComboBox, strings::CURVE_DOMAIN),
        "fade-geometry-mode" => (Role::ComboBox, strings::FADE_MODE),
        "fade-geometry-rotation-type" => (Role::ComboBox, strings::ROTATION_TYPE),
        "fade-geometry-degrees" => (Role::TextInput, strings::TURN_DEGREES),
        "fade-geometry-set-from-target" => (Role::Button, strings::TAKE_GEOMETRY),
        "fade-geometry-stop-target" => (Role::CheckBox, strings::STOP_TARGET),
        "fade-geometry-scale-lock" => (Role::Button, strings::SCALE_LOCK),
        "fade-path-canvas" => (Role::Image, strings::PATH_CANVAS),
        "fade-path-parameters" => (Role::ComboBox, strings::PATH_MOVES),
        "fade-path-x-axis" => (Role::ComboBox, strings::PATH_X_AXIS),
        "fade-path-y-axis" => (Role::ComboBox, strings::PATH_Y_AXIS),
        "fade-path-origin" => (Role::ComboBox, strings::PATH_ORIGIN),
        "fade-path-tool-select" => (Role::Button, strings::PATH_SELECT),
        "fade-path-tool-draw" => (Role::Button, strings::PATH_DRAW),
        "fade-path-tool-circle" => (Role::Button, strings::PATH_CIRCLE),
        "fade-path-help" => (Role::Button, strings::PATH_HELP),
        "fade-path-reset-points" => (Role::Button, strings::PATH_RESET),
        "fade-path-smooth" => (Role::CheckBox, strings::PATH_SMOOTH),
        "fade-path-loop" => (Role::CheckBox, strings::PATH_LOOP),
        "fade-path-width" => (Role::TextInput, strings::PATH_WIDTH),
        "fade-path-height" => (Role::TextInput, strings::PATH_HEIGHT),
        "fade-path-merge" => (Role::TextInput, strings::PATH_MERGE),
        _ => {
            let field = match id {
                "fade-geometry-opacity" => Field::Opacity,
                "fade-geometry-x" => Field::X,
                "fade-geometry-y" => Field::Y,
                "fade-geometry-scale-x" => Field::ScaleX,
                "fade-geometry-scale-y" => Field::ScaleY,
                "fade-geometry-opacity-tick" => return tick(Fade::Opacity),
                "fade-geometry-position-tick" => return tick(Fade::Position),
                "fade-geometry-scale-tick" => return tick(Fade::Scale),
                "fade-geometry-rotation-tick" => return tick(Fade::Rotation),
                _ if id.starts_with("fade-geometry-rotation-") => Field::Turn(axis(id)?),
                _ => return None,
            };
            return named(Role::TextInput, strings::geometry_field(field));
        }
    };
    named(fixed.0, fixed.1)
}

fn tick(which: Fade) -> Option<Named> {
    named(Role::CheckBox, strings::fade_value(which))
}

fn of_geometry(id: &str) -> Option<Named> {
    let field = match id {
        "inspector-geometry-scale-lock" => return named(Role::Button, strings::SCALE_LOCK),
        "inspector-geometry-rotation-reset" => {
            return named(Role::Button, strings::reset_what(Reset::Rotation));
        }
        "inspector-geometry-thumbnail" => return named(Role::Image, strings::STAGE_PREVIEW),
        "inspector-geometry-opacity" => Field::Opacity,
        "inspector-geometry-x" => Field::X,
        "inspector-geometry-y" => Field::Y,
        "inspector-geometry-scale-x" => Field::ScaleX,
        "inspector-geometry-scale-y" => Field::ScaleY,
        "inspector-geometry-anchor-x" => Field::AnchorX,
        "inspector-geometry-crop-left" => Field::Crop(2),
        _ if id.starts_with("inspector-geometry-rotation-") => Field::Turn(axis(id)?),
        _ => return None,
    };
    named(Role::TextInput, strings::geometry_field(field))
}

fn of_inspector(id: &str) -> Option<Named> {
    let (role, name) = match id {
        "inspector-network-message" => (Role::TextInput, strings::MESSAGE),
        "inspector-network-number-type" => (Role::ComboBox, strings::NET_NUMBERS),
        "inspector-network-rate" => (Role::ComboBox, strings::NET_RATE),
        "inspector-network-curve" => (Role::ComboBox, strings::NET_SHAPE),
        "inspector-network-graph" => (Role::Image, strings::NET_GRAPH),
        "inspector-network-from" => (Role::TextInput, strings::NET_FROM),
        "inspector-network-to" => (Role::TextInput, strings::NET_TO),
        "inspector-network-preview" => (Role::Button, strings::PREVIEW),
        "inspector-wall-clock" => (Role::CheckBox, strings::CLOCK_ON),
        "inspector-wall-clock-time" => (Role::TextInput, strings::CLOCK),
        "inspector-wall-clock-format" => (Role::ComboBox, strings::CLOCK_FACE),
        "inspector-wall-clock-days" => (Role::ComboBox, strings::CLOCK_DAYS),
        "inspector-armed" => (Role::CheckBox, strings::ARMED),
        "inspector-second-colour-on" => (Role::Button, strings::SECOND_COLOUR),
        "inspector-continue" => (Role::ComboBox, strings::CONTINUE),
        "inspector-post-wait" => (Role::TextInput, strings::POST_WAIT),
        "inspector-duration" => (Role::TextInput, strings::DURATION),
        "inspector-target-type" => (Role::ComboBox, strings::TARGET_TYPE),
        "inspector-target-patch" => (Role::ComboBox, strings::TARGET_PATCH),
        "inspector-target-clear" => (Role::Button, strings::CLEAR_TARGET),
        "inspector-target-jump" => (Role::Button, strings::SHOW_TARGET),
        "inspector-output-patch" => (Role::ComboBox, strings::OUTPUT_PATCH),
        "inspector-io-stage" => (Role::ComboBox, strings::STAGE),
        "inspector-io-audio-track" => (Role::ComboBox, strings::SOUND_FORMAT),
        "inspector-io-monitor" => (Role::Button, strings::STAGE_MONITOR),
        "inspector-new-target" => (Role::TextInput, strings::NEW_TARGET),
        "inspector-midi-q-number" => (Role::TextInput, strings::MIDI_Q_NUMBER),
        "inspector-midi-trigger-capture" => (Role::Button, strings::MIDI_CAPTURE),
        "inspector-midi-trigger-channel" => (Role::ComboBox, strings::MIDI_TRIGGER_CHANNEL),
        "inspector-midi-msc-command" => (Role::ComboBox, strings::MIDI_COMMAND),
        "inspector-cue-list-name" => (Role::TextInput, strings::timecode::LIST_NAME),
        "inspector-cue-list-number" => (Role::TextInput, strings::timecode::LIST_NUMBER),
        "inspector-cue-list-notes" => (Role::TextInput, strings::timecode::LIST_NOTES),
        "inspector-cue-list-flagged" => (Role::CheckBox, strings::FLAGGED),
        "inspector-cue-list-auto-load" => (Role::CheckBox, strings::AUTO_LOAD),
        "inspector-cue-list-armed" => (Role::CheckBox, strings::ARMED),
        "inspector-cue-list-colour" => (Role::ComboBox, strings::COLOUR),
        "inspector-fade-others" => (Role::CheckBox, strings::FADE_OTHERS),
        "inspector-tab-basics" => (Role::Tab, "Basics"),
        "inspector-tab-triggers" => (Role::Tab, "Triggers"),
        "inspector-hotkey" => (Role::Button, strings::HOTKEY_SET),
        _ => return None,
    };
    named(role, name)
}

fn of_log(id: &str) -> Option<Named> {
    let (role, name) = match id {
        "log-clear" => (Role::Button, strings::LOG_CLEAR),
        "log-cue-tick" => (Role::CheckBox, strings::LOG_CUE_STARTS),
        "log-midi-in-tick" => (Role::CheckBox, strings::LOG_MIDI_IN),
        "log-search" => (Role::SearchInput, strings::LOG_SEARCH),
        _ => return None,
    };
    named(role, name)
}
