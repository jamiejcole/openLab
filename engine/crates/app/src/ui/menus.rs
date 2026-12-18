// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu bar.

use eframe::egui::{self, Ui};

use super::actions::{self, Action};
use super::window::View;
use crate::cues::Field;
use crate::strings;

struct Items<'m, 'v> {
    view: &'m mut View<'v>,
    toolbox: Vec<&'static str>,
}

impl Items<'_, '_> {
    fn item(&mut self, ui: &mut Ui, action: Action) {
        self.named(ui, action, strings::action(action), true);
    }

    fn named(&mut self, ui: &mut Ui, action: Action, name: &str, on: bool) {
        let on = on && !(self.view.doc.show_mode() && actions::is_edit(action));
        let keys = actions::chord_text(action, &self.toolbox);
        let button = egui::Button::new(name).shortcut_text(keys);
        if ui.add_enabled(on, button).clicked() {
            self.view.act(action);
            ui.close();
        }
    }

    /// An item for something that is shown or not, or in force or not.
    fn ticked(&mut self, ui: &mut Ui, action: Action, ticked: bool) {
        let keys = actions::chord_text(action, &self.toolbox);
        let name = strings::action(action);
        let button = egui::Button::selectable(ticked, name).shortcut_text(keys);
        if ui.add(button).clicked() {
            self.view.act(action);
            ui.close();
        }
    }
}

pub fn bar(ui: &mut Ui, view: &mut View<'_>) {
    let toolbox = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    let mut items = Items { view, toolbox };
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button(strings::MENU_FILE, |ui| file(ui, &mut items));
        ui.menu_button(strings::MENU_EDIT, |ui| edit(ui, &mut items));
        ui.menu_button(strings::MENU_CUES, |ui| cue_types(ui, &mut items));
        ui.menu_button(strings::MENU_TRANSPORT, |ui| transport(ui, &mut items));
        ui.menu_button(strings::MENU_VIEW, |ui| shown(ui, &mut items));
        ui.menu_button(strings::settings::MENU_TOOLS, |ui| tools(ui, &mut items));
    });
}

fn file(ui: &mut Ui, items: &mut Items<'_, '_>) {
    items.item(ui, Action::New);
    items.item(ui, Action::NewFromQlab);
    items.item(ui, Action::Open);
    let recent = items.view.recent;
    ui.add_enabled_ui(!recent.is_empty(), |ui| {
        ui.menu_button(strings::OPEN_RECENT, |ui| {
            for (i, path) in recent.iter().enumerate() {
                let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                if ui.button(name).on_hover_text(path).clicked() {
                    items.view.act(Action::OpenRecent(i));
                    ui.close();
                }
            }
            ui.separator();
            items.item(ui, Action::ClearRecent);
        });
    });
    items.item(ui, Action::Recover);
    ui.separator();
    items.item(ui, Action::Save);
    items.item(ui, Action::SaveAs);
    ui.separator();
    items.item(ui, Action::Settings);
    items.item(ui, Action::Preferences);
    ui.separator();
    items.item(ui, Action::Close);
    items.item(ui, Action::Quit);
}

fn edit(ui: &mut Ui, items: &mut Items<'_, '_>) {
    let document = &items.view.doc.store.document;
    let (undo, redo) = (
        strings::undo(Action::Undo, document.undo_name),
        strings::undo(Action::Redo, document.redo_name),
    );
    let (can_undo, can_redo) = (document.can_undo, document.can_redo);
    items.named(ui, Action::Undo, &undo, can_undo);
    items.named(ui, Action::Redo, &redo, can_redo);
    ui.separator();
    for action in [
        Action::Cut,
        Action::Copy,
        Action::Paste,
        Action::PasteProperties,
        Action::Delete,
    ] {
        items.item(ui, action);
    }
    ui.separator();
    items.item(ui, Action::SelectAll);
    items.item(ui, Action::SelectCue);
    ui.separator();
    items.item(ui, Action::Find);
    items.item(ui, Action::FindNext);
    items.item(ui, Action::FindPrevious);
    ui.separator();
    items.item(ui, Action::MoveUp);
    items.item(ui, Action::MoveDown);
    items.item(ui, Action::Renumber);
    items.item(ui, Action::DeleteNumbers);
}

fn cue_types(ui: &mut Ui, items: &mut Items<'_, '_>) {
    for kind in items.toolbox.clone() {
        items.item(ui, Action::Add(kind));
    }
    ui.separator();
    for field in [Field::Number, Field::Name, Field::Target] {
        let name = format!("{} {}", strings::MENU_EDIT, strings::field(field));
        items.named(ui, Action::Edit(field), &name, true);
    }
}

fn transport(ui: &mut Ui, items: &mut Items<'_, '_>) {
    items.item(ui, Action::Go);
    items.item(ui, Action::Panic);
    ui.separator();
    for action in [
        Action::PauseAll,
        Action::ResumeAll,
        Action::StopAll,
        Action::ResetAll,
    ] {
        items.item(ui, action);
    }
    ui.separator();
    for action in [
        Action::StartSelected,
        Action::PreviewSelected,
        Action::PauseResumeSelected,
        Action::PanicSelected,
        Action::StopSelected,
        Action::LoadSelected,
        Action::LoadToTime,
        Action::ResetSelected,
    ] {
        items.item(ui, action);
    }
    ui.separator();
    items.item(ui, Action::PlayheadNext);
    items.item(ui, Action::PlayheadPrevious);
    items.item(ui, Action::JumpToTargets);
}

fn tools(ui: &mut Ui, items: &mut Items<'_, '_>) {
    items.item(ui, Action::FindMissing);
    items.item(ui, Action::CopyMedia);
    ui.separator();
    let overrides = items.view.win.settings.overrides_open;
    items.ticked(ui, Action::Overrides, overrides);
    ui.separator();
    items.item(ui, Action::About);
}

fn shown(ui: &mut Ui, items: &mut Items<'_, '_>) {
    let layout = items.view.win.layout.clone();
    let show_mode = items.view.doc.show_mode();
    items.ticked(ui, Action::ToggleInspector, layout.inspector);
    items.ticked(ui, Action::ToggleToolbar, layout.toolbar);
    items.ticked(ui, Action::ToggleMasthead, layout.masthead);
    items.ticked(ui, Action::ToggleToolbox, layout.toolbox);
    items.ticked(ui, Action::ToggleSidebar, layout.sidebar);
    ui.separator();
    items.item(ui, Action::ShowLists);
    items.item(ui, Action::ShowActive);
    items.item(ui, Action::Warnings);
    items.item(ui, Action::Log);
    ui.separator();
    items.item(ui, Action::OpenGroups);
    items.item(ui, Action::CloseGroups);
    items.item(ui, Action::NextTab);
    items.item(ui, Action::PreviousTab);
    ui.separator();
    items.ticked(ui, Action::EditMode, !show_mode);
    items.ticked(ui, Action::ShowMode, show_mode);
}
