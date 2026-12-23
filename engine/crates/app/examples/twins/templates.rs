// SPDX-License-Identifier: GPL-3.0-or-later
//! The workspace templates' steps: a scenario names the templates a window lists ("Name!" is a
//! file that cannot be used), and here they are files of the run's own engine, so the pictures
//! are of the real listing.

use std::path::Path;

use eframe::egui::{Modifiers, Role, vec2};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use openlab_app::strings::{self, menu, templates as words};
use openlab_core::{CueListId, NetworkPatchId, PatchId, Workspace, WorkspaceId};
use serde_json::Value;

use super::common::{Look, Screen};
use super::{Run, tool_shots};

/// Writes the templates a step names into the folder of the engine about to start in `dir`, and
/// the default one into its settings.
pub fn write(dir: &Path, step: &Value) {
    let folder = dir.join("openLab/Templates");
    std::fs::create_dir_all(&folder).unwrap();
    let id = uuid::Uuid::from_u128(1);
    let show = Workspace::new_empty(
        WorkspaceId(id),
        CueListId(id),
        PatchId(id),
        NetworkPatchId(id),
    );
    let show = openlab_core::save_show(&show).unwrap();
    let named = step["templates"].as_array().cloned().unwrap_or_default();
    for name in named.iter().filter_map(Value::as_str) {
        let (name, text) = match name.strip_suffix('!') {
            Some(name) => (name, "not a show"),
            None => (name, show.as_str()),
        };
        std::fs::write(folder.join(format!("{name}.openlab")), text).unwrap();
    }
    if let Some(default) = step["default"].as_str() {
        let settings = serde_json::json!({ "settings_version": 1, "default_template": default });
        std::fs::write(dir.join("openLab/settings.json"), settings.to_string()).unwrap();
    }
}

/// The launcher's Templates tab.
pub fn show_tab(s: &mut Screen) {
    let at =
        s.h.query_all_by_label(words::LAUNCHER_TAB)
            .find(|n| n.accesskit_node().role() == Role::Tab)
            .map(|n| n.rect().center());
    if let Some(at) = at {
        s.click_at(at, Modifiers::NONE);
        s.settle();
    }
}

impl Run<'_> {
    /// `focus` on a template window: the app starts again with the templates the step names and
    /// a new workspace, and the window is opened over it by its command.
    pub fn focus_templates(&mut self, step: &Value, what: &str) {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), step);
        let (size, theme, scale) = self.look;
        let look = Look {
            size,
            theme,
            pictures: true,
            scale,
        };
        tool_shots::forget();
        self.s = Screen::with(look, dir);
        self.s.click(strings::LAUNCH_NEW);
        self.s
            .until("the workspace", |s| !s.h.state().windows().is_empty());
        self.s.settle();
        let first = step["templates"][0].as_str().unwrap_or("Name").to_owned();
        match what {
            "template-new" => self.s.menu(menu::FILE, menu::NEW_FROM_TEMPLATE),
            "template-save" => self.s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE),
            _ => (self.s).menu_path(&[menu::FILE, menu::TEMPLATES, menu::MANAGE_TEMPLATES]),
        }
        self.s.settle();
        if what == "template-rename" {
            self.press_named(&first);
            self.press_named(words::RENAME);
        }
        self.focus = what.into();
        self.note(format!("focus {what} (the app started again)"));
        if let (Some(w), Some(h)) = (step["size"][0].as_f64(), step["size"][1].as_f64())
            && let Some(which) = tool_shots::which(&self.s, what)
        {
            let got = tool_shots::size(&mut self.s, which, vec2(w as f32, h as f32));
            self.note(format!("resize {what} to {w}x{h}: {got:?}"));
        }
    }

    /// `confirm` of a template's deletion or replacement: asked by the window it is asked in, and
    /// drawn over the workspace window as the Mac's runner draws an alert.
    pub fn confirm_template(&mut self, step: &Value, replace: bool) {
        let name = step["name"].as_str().unwrap_or("Name").to_owned();
        let listed = serde_json::json!({ "templates": [name.clone()] });
        let (window, button) = if replace {
            ("template-save", strings::SAVE)
        } else {
            let delete = strings::action(openlab_app::ui::actions::Action::Delete);
            ("template-manage", delete)
        };
        self.focus_templates(&listed, window);
        self.press_named(&name);
        self.press_named(button);
        self.focus = "workspace".into();
    }

    /// A press on a template window's control, named as the Mac's steps name it.
    pub fn template_control(&mut self, step: &Value, id: &str) {
        let delete = strings::action(openlab_app::ui::actions::Action::Delete);
        let name = match id {
            "template-select" => words::SELECT,
            "template-cancel" => strings::CANCEL,
            "template-set-default" => words::SET_DEFAULT,
            "template-delete" | "template-delete-ok" => delete,
            "template-rename" | "template-rename-ok" => words::RENAME,
            "template-done" => words::DONE,
            "template-save" => strings::SAVE,
            "settings-manage-templates" => words::PAGE_MANAGE,
            "template-replace-ok" => words::REPLACE,
            _ => {
                let at = id
                    .strip_prefix("template-tile-")
                    .and_then(|n| n.parse().ok());
                let items = self.s.h.state().template_items();
                let Some(item) = at.and_then(|at: usize| items.get(at)) else {
                    return self.skip(step, "no such template");
                };
                self.press_named(&item.marked());
                return self.note(format!("click {id} ({})", item.title()));
            }
        };
        self.press_named(name);
        self.note(format!("click {id} ({name})"));
    }

    /// Presses the button of this name drawn last: the one on top.
    fn press_named(&mut self, name: &str) {
        let all = self.s.h.query_all_by_role_and_label(Role::Button, name);
        if let Some(at) = all.last().map(|n| n.rect().center()) {
            self.s.click_at(at, Modifiers::NONE);
            self.s.settle();
        }
    }
}
