// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu bar: the macOS app's menus, in its order, with its separators, its enabled states and
//! its keys (Ctrl for Command). What the Mac keeps in its app menu goes where Windows keeps it:
//! Exit ends File, Preferences sits above it, About ends Help.

use eframe::egui::{self, Ui};

use super::actions::{self, Action};
use super::controls;
use super::settings::Category;
use super::window::View;
use crate::strings;
use crate::strings::collab;
use crate::strings::menu as words;

/// What the items need to know: whether the workspace can be edited and whether cues are chosen.
struct Items<'m, 'v> {
    view: &'m mut View<'v>,
    toolbox: Vec<&'static str>,
    /// Show Mode locks the editing items.
    edit: bool,
    chosen: bool,
}

impl Items<'_, '_> {
    fn item(&mut self, ui: &mut Ui, action: Action, title: &str, on: bool) {
        // The audition items' keys are the workspace's own.
        let hotkeys = &self.view.doc.store.workspace().settings.hotkeys;
        let own = match action {
            Action::AuditionGo => hotkeys.audition_go.as_ref(),
            Action::AuditionPreview => hotkeys.audition_preview.as_ref(),
            _ => None,
        };
        let keys = own.map_or_else(
            || actions::chord_text(action, &self.toolbox),
            strings::hotkey,
        );
        let button = egui::Button::new(title).shortcut_text(keys);
        if ui.add_enabled(on, button).clicked() {
            self.view.act(action);
            ui.close();
        }
    }

    /// An item for something that is shown or not.
    fn ticked(&mut self, ui: &mut Ui, action: Action, title: &str, ticked: bool, on: bool) {
        let keys = actions::chord_text(action, &self.toolbox);
        let button = egui::Button::selectable(ticked, title).shortcut_text(keys);
        if ui.add_enabled(on, button).clicked() {
            self.view.act(action);
            ui.close();
        }
    }
}

pub fn bar(ui: &mut Ui, view: &mut View<'_>) {
    let toolbox = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    let edit = !view.doc.edit_locked();
    let chosen = view.win.selection.lead().is_some();
    let mut items = Items {
        view,
        toolbox,
        edit,
        chosen,
    };
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button(words::FILE, |ui| file(ui, &mut items));
        ui.menu_button(words::EDIT, |ui| edit_menu(ui, &mut items));
        ui.menu_button(words::CUES, |ui| cues(ui, &mut items));
        ui.menu_button(words::TOOLS, |ui| tools(ui, &mut items));
        ui.menu_button(words::VIEW, |ui| shown(ui, &mut items));
        ui.menu_button(words::WINDOW, |ui| window(ui, &mut items));
        ui.menu_button(words::HELP, |ui| help(ui, &mut items));
    });
}

fn file(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let (saved, dirty) = {
        let document = &items.view.doc.store.document;
        (document.path.is_some(), document.dirty)
    };
    let (bound, edit) = (items.view.bound, items.edit);
    items.item(ui, Action::New, words::NEW, true);
    let ours = !items.view.doc.is_remote();
    let showing = items.view.doc.show_mode();
    let ready = items.view.win.templates.ready;
    items.item(ui, Action::ChooseTemplate, words::NEW_FROM_TEMPLATE, ready);
    items.item(ui, Action::NewFromQlab, words::NEW_FROM_QLAB, !showing);
    items.item(ui, Action::Open, words::OPEN, true);
    let recent = items.view.recent;
    ui.menu_button(words::OPEN_RECENT, |ui| {
        controls::menu_rows(ui);
        for (i, path) in recent.iter().enumerate() {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            if ui.button(name).on_hover_text(path).clicked() {
                items.view.act(Action::OpenRecent(i));
                ui.close();
            }
        }
        if recent.is_empty() {
            ui.add_enabled(false, egui::Button::new(words::NO_RECENT));
        }
        ui.add(egui::Separator::default().spacing(9.0));
        items.item(
            ui,
            Action::ClearRecent,
            words::CLEAR_RECENT,
            !recent.is_empty(),
        );
    });
    let connect = items.view.connect;
    items.item(ui, Action::Connect, collab::CONNECT_MENU, connect);
    items.item(ui, Action::Recover, words::RECOVER, bound);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Close, words::CLOSE, true);
    items.item(ui, Action::CloseAll, words::CLOSE_ALL, true);
    items.item(
        ui,
        Action::Save,
        words::SAVE,
        (dirty || !saved) && (ours || edit),
    );
    items.item(ui, Action::SaveAs, words::SAVE_AS, ours);
    items.item(
        ui,
        Action::SaveAsTemplate,
        words::SAVE_AS_TEMPLATE,
        ready && edit && ours,
    );
    ui.add(egui::Separator::default().spacing(9.0));
    ui.menu_button(words::SHOW_FILES, |ui| {
        controls::menu_rows(ui);
        items.item(ui, Action::CopyMedia, words::COPY_MEDIA, edit && ours);
    });
    ui.menu_button(words::TEMPLATES, |ui| templates(ui, items));
    let settings = |ui: &mut Ui| {
        controls::menu_rows(ui);
        items.item(ui, Action::Settings, words::SETTINGS_WINDOW, true);
        ui.add(egui::Separator::default().spacing(9.0));
        for category in Category::ALL {
            ui.menu_button(category.name(), |ui| {
                controls::menu_rows(ui);
                for page in category.pages() {
                    items.item(ui, Action::SettingsPage(page), page.name(), true);
                }
            });
        }
    };
    ui.add_enabled_ui(ours, |ui| {
        ui.menu_button(words::WORKSPACE_SETTINGS, settings)
    });
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Preferences, words::PREFERENCES, true);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Quit, words::EXIT, true);
}

/// The templates, blank first, the default marked and an unusable file greyed; then the window
/// that manages them. The list is read again each time it opens.
fn templates(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let ready = items.view.win.templates.ready;
    ui.menu_button(words::TEMPLATES_NEW, |ui| {
        controls::menu_rows(ui);
        let (pass, id) = (ui.ctx().cumulative_pass_nr(), ui.scope_id().with("listed"));
        let last = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<u64>(id), pass));
        if last.saturating_add(1) < pass {
            items.view.act(Action::ListTemplates);
        }
        let all = items.view.win.templates.items.clone();
        egui::ScrollArea::vertical()
            .max_height(MOST_LISTED)
            .show(ui, |ui| {
                controls::menu_rows(ui);
                for (at, item) in all.iter().enumerate() {
                    if at == 1 {
                        ui.add(egui::Separator::default().spacing(9.0));
                    }
                    let title = controls::middle_cut(
                        ui.painter(),
                        &item.marked(),
                        WIDEST_LISTED,
                        &egui::TextStyle::Button.resolve(ui.style()),
                    );
                    let response = ui.add_enabled(ready && item.valid, egui::Button::new(title));
                    let name = item.marked();
                    let on = response.enabled();
                    response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, &name));
                    if response.on_hover_text(&name).clicked() {
                        items.view.act(Action::FromTemplate(at));
                        ui.close();
                    }
                }
            });
    });
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::ManageTemplates, words::MANAGE_TEMPLATES, ready);
}

/// How high the list of templates grows before it scrolls, and how wide a name is drawn.
const MOST_LISTED: f32 = 420.0;
const WIDEST_LISTED: f32 = 320.0;

fn edit_menu(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let document = &items.view.doc.store.document;
    let (undo, redo) = (
        strings::undo(Action::Undo, document.undo_name),
        strings::undo(Action::Redo, document.redo_name),
    );
    let (can_undo, can_redo) = (document.can_undo, document.can_redo);
    let (edit, chosen) = (items.edit, items.chosen);
    items.item(ui, Action::Undo, &undo, edit && can_undo);
    items.item(ui, Action::Redo, &redo, edit && can_redo);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Cut, words::CUT, edit && chosen);
    // Copying takes nothing from a show that may only be watched.
    let copies = !items.view.doc.show_mode() && chosen;
    items.item(ui, Action::Copy, words::COPY, copies);
    items.item(ui, Action::Paste, words::PASTE, edit);
    items.item(
        ui,
        Action::PasteProperties,
        words::PASTE_PROPERTIES,
        edit && chosen,
    );
    items.item(ui, Action::Delete, words::DELETE, edit && chosen);
    items.item(ui, Action::SelectAll, words::SELECT_ALL, true);
    ui.add(egui::Separator::default().spacing(9.0));
    ui.menu_button(words::FIND, |ui| {
        controls::menu_rows(ui);
        let finds = !items.view.doc.show_mode();
        items.item(ui, Action::Find, words::FIND_FIND, finds);
        items.item(ui, Action::FindNext, words::FIND_NEXT, finds);
        items.item(ui, Action::FindPrevious, words::FIND_PREVIOUS, finds);
    });
}

/// The cue types in the workspace's toolbox order, a separator where the default groups change.
fn cues(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    const GROUPS: [&[&str]; 4] = [
        &["group", "audio", "mic", "video", "text"],
        &["fade"],
        &[
            "network", "midi", "timecode", "start", "stop", "pause", "load", "reset", "devamp",
            "go_to", "target", "arm", "disarm",
        ],
        &["wait", "memo"],
    ];
    let group = |kind: &str| GROUPS.iter().position(|g| g.contains(&kind)).unwrap_or(0);
    let edit = items.edit;
    let mut before = None;
    for kind in items.toolbox.clone() {
        if before.is_some_and(|b| group(b) != group(kind)) {
            ui.add(egui::Separator::default().spacing(9.0));
        }
        before = Some(kind);
        items.item(ui, Action::Add(kind), &words::new_cue(kind), edit);
    }
}

fn tools(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let (edit, chosen) = (items.edit, items.chosen);
    let targeted = items
        .view
        .win
        .selection
        .lead()
        .and_then(|cue| items.view.doc.store.cue(cue))
        .is_some_and(|cue| cue.kind.cue_target().is_some());
    let doc = items.view.doc;
    let runs = doc.control_refusal().is_none();
    let loads = !doc.show_mode() && runs;
    items.item(ui, Action::LoadToTime, words::LOAD_TO_TIME, loads);
    items.item(ui, Action::Renumber, words::RENUMBER, edit && chosen);
    items.item(
        ui,
        Action::DeleteNumbers,
        words::DELETE_NUMBERS,
        edit && chosen,
    );
    items.item(ui, Action::JumpToTargets, words::JUMP_TO_TARGETS, targeted);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(
        ui,
        Action::FindMissing,
        words::FIND_MISSING,
        edit && !doc.is_remote(),
    );
    ui.add(egui::Separator::default().spacing(9.0));
    // Not an edit: Show Mode keeps it.
    let fades = (items.view.win.selected(doc).iter())
        .filter_map(|id| doc.store.cue(*id))
        .any(|cue| matches!(cue.kind, openlab_core::CueKind::Fade { .. }));
    items.item(ui, Action::RevertFade, words::REVERT_FADE, fades && runs);
    ui.add(egui::Separator::default().spacing(9.0));
    let (live, bound) = (
        items.view.doc.store.document.live_fade_preview,
        items.view.bound && !doc.is_remote(),
    );
    items.ticked(
        ui,
        Action::LiveFadePreview,
        words::LIVE_FADE_PREVIEW,
        live,
        bound,
    );
    ui.add(egui::Separator::default().spacing(9.0));
    // In Show Mode too: the button, the footer and Warnings say when it is on. Another computer's
    // show can be auditioned where it may be run; whether its GO always does is that computer's.
    let plays = items.view.bound && runs;
    items.item(
        ui,
        Action::AuditionGo,
        strings::action(Action::AuditionGo),
        plays,
    );
    items.item(
        ui,
        Action::AuditionPreview,
        strings::action(Action::AuditionPreview),
        plays && chosen,
    );
    let always = items.view.doc.store.always_audition();
    items.ticked(
        ui,
        Action::AlwaysAudition,
        words::ALWAYS_AUDITION,
        always,
        bound,
    );
    ui.add(egui::Separator::default().spacing(9.0));
    // This computer's desktops, whatever show is in front: in Show Mode and with no engine too.
    let (black, back) = items.view.desktops;
    for (action, on) in [
        (Action::BlackOutDesktops, black),
        (Action::RestoreDesktops, back),
    ] {
        items.item(ui, action, strings::action(action), on);
    }
}

fn shown(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let layout = items.view.win.layout.clone();
    let (edit, chosen) = (items.edit, items.chosen);
    let doc = items.view.doc;
    // Show Mode is a look of the window as well as a lock.
    let plain = !doc.show_mode();
    let runs = doc.control_refusal().is_none();
    let ours = !doc.is_remote();
    let full = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
    let screen = if full {
        words::EXIT_FULL_SCREEN
    } else {
        words::ENTER_FULL_SCREEN
    };
    items.item(ui, Action::FullScreen, screen, true);
    ui.add(egui::Separator::default().spacing(9.0));
    // Show Mode has taken the toolbar, the inspector and the toolbox away: their items wait.
    items.ticked(
        ui,
        Action::ToggleInspector,
        words::INSPECTOR,
        layout.inspector,
        plain,
    );
    items.ticked(
        ui,
        Action::ToggleToolbar,
        words::CUE_TOOLBAR,
        layout.toolbar,
        plain,
    );
    items.ticked(
        ui,
        Action::ToggleMasthead,
        words::GO_AREA,
        layout.masthead,
        true,
    );
    items.ticked(
        ui,
        Action::ToggleToolbox,
        words::TOOLBOX,
        layout.toolbox,
        plain,
    );
    items.ticked(
        ui,
        Action::ToggleSidebar,
        words::SIDEBAR,
        layout.sidebar,
        true,
    );
    items.item(ui, Action::SwitchSidebar, words::SIDEBAR_TAB, true);
    items.item(ui, Action::Warnings, words::WARNINGS, true);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::SelectCue, words::SELECT_CUE, true);
    items.item(ui, Action::SelectNext, words::SELECT_NEXT, true);
    items.item(ui, Action::SelectPrevious, words::SELECT_PREVIOUS, true);
    items.item(ui, Action::NextTab, words::NEXT_TAB, layout.inspector);
    items.item(
        ui,
        Action::PreviousTab,
        words::PREVIOUS_TAB,
        layout.inspector,
    );
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(
        ui,
        Action::MovePlayheadToCue,
        words::MOVE_PLAYHEAD_TO_CUE,
        runs,
    );
    items.item(ui, Action::PlayheadNext, words::PLAYHEAD_NEXT, runs);
    items.item(ui, Action::PlayheadPrevious, words::PLAYHEAD_PREVIOUS, runs);
    // In a show of ours it is the show's own setting.
    if !ours {
        let name = strings::action(Action::FollowSelection);
        items.ticked(ui, Action::FollowSelection, name, doc.follows_here, runs);
    }
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::MoveDown, words::MOVE_DOWN, edit && chosen);
    items.item(ui, Action::MoveUp, words::MOVE_UP, edit && chosen);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::EditMode, words::EDIT_MODE, !plain && ours);
    items.item(ui, Action::ShowMode, words::SHOW_MODE, plain && ours);
}

fn window(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let overrides = items.view.win.settings.overrides_open;
    let ours = !items.view.doc.is_remote();
    items.item(ui, Action::Minimize, words::MINIMIZE, true);
    items.item(ui, Action::Zoom, words::ZOOM, true);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Launcher, words::LAUNCHER, true);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::Log, words::STATUS, true);
    items.ticked(ui, Action::Overrides, words::OVERRIDES, overrides, ours);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::TimecodeStatus, words::TIMECODE_STATUS, true);
    ui.add(egui::Separator::default().spacing(9.0));
    items.item(ui, Action::BringAllToFront, words::BRING_ALL, true);
}

fn help(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let item = |items: &mut Items<'_, '_>, ui: &mut Ui, action| {
        items.item(ui, action, strings::action(action), true);
    };
    item(items, ui, Action::Help);
    ui.add(egui::Separator::default().spacing(9.0));
    item(items, ui, Action::CrashReports);
    ui.add(egui::Separator::default().spacing(9.0));
    item(items, ui, Action::Licences);
    ui.add(egui::Separator::default().spacing(9.0));
    let look = Action::LookForUpdate;
    let on = !items.view.win.update.show_on;
    items.item(ui, look, strings::action(look), on);
    items.item(ui, Action::About, words::ABOUT, true);
}
