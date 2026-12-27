// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu bar: the macOS app's menus, in its order, with its separators, its enabled states and
//! its keys (Ctrl for Command). What the Mac keeps in its app menu goes where Windows keeps it:
//! Exit ends File, Preferences sits above it, About ends Help.

use eframe::egui::{self, Ui};
use openlab_core::{Cue, CueKind};

use super::actions::{self, Action};
use super::controls::{self, Tick};
use super::format::{self, Format};
use super::inspector::{self, basics::cue_file};
use super::missing_files;
use super::settings::Category;
use super::window::View;
use crate::cues;
use crate::paste::Prop;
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
    /// The menu was opened from a field being typed in: the press ended the typing, which the
    /// Mac's does not, so what waits for the end of it still does, and Cut, Copy, Paste and
    /// Select All are the field's.
    typing: bool,
}

impl Items<'_, '_> {
    fn item(&mut self, ui: &mut Ui, action: Action, title: &str, on: bool) {
        self.item_doing(ui, (action, action), title, on);
    }

    /// An item with the keys of one command that carries out another.
    fn item_doing(&mut self, ui: &mut Ui, (action, does): (Action, Action), title: &str, on: bool) {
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
        // A key of the workspace's own that types a character is the field's.
        let types = own.is_some_and(|h| !h.modifiers.command && !h.modifiers.control);
        let on = on && !(self.typing && (types || actions::is_off_typing(action)));
        let item = controls::menu_item(title).keys(keys);
        if ui.add_enabled(on, item).clicked() {
            self.view.act(does);
            ui.close();
        }
    }

    /// An item for something that is shown or not.
    fn ticked(&mut self, ui: &mut Ui, action: Action, title: &str, ticked: bool, on: bool) {
        let keys = actions::chord_text(action, &self.toolbox);
        let mark = if ticked { Tick::On } else { Tick::Off };
        let item = controls::menu_item(title).mark(mark).keys(keys);
        if ui.add_enabled(on, item).clicked() {
            self.view.act(action);
            ui.close();
        }
    }
}

pub fn bar(ui: &mut Ui, view: &mut View<'_>) {
    let toolbox = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    let edit = !view.doc.edit_locked();
    let chosen = view.win.selection.lead().is_some();
    let typing = super::typing::was_typing(ui.ctx());
    let mut items = Items {
        view,
        typing,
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
    controls::submenu(ui, words::OPEN_RECENT, |ui| {
        for (i, path) in recent.iter().enumerate() {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            if ui
                .add(controls::menu_item(name))
                .on_hover_text(path)
                .clicked()
            {
                items.view.act(Action::OpenRecent(i));
                ui.close();
            }
        }
        if recent.is_empty() {
            ui.add_enabled(false, controls::menu_item(words::NO_RECENT));
        }
        controls::menu_separator(ui);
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
    controls::menu_separator(ui);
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
    controls::menu_separator(ui);
    controls::submenu(ui, words::SHOW_FILES, |ui| {
        items.item(ui, Action::CopyMedia, words::COPY_MEDIA, edit && ours);
        controls::menu_separator(ui);
        items.item(
            ui,
            Action::ShowWorkspace,
            words::SHOW_WORKSPACE,
            saved && ours,
        );
    });
    controls::submenu(ui, words::TEMPLATES, |ui| templates(ui, items));
    let settings = |ui: &mut Ui| {
        items.item(ui, Action::Settings, words::SETTINGS_WINDOW, true);
        controls::menu_separator(ui);
        for category in Category::ALL {
            controls::submenu(ui, category.name(), |ui| {
                for page in category.pages() {
                    items.item(ui, Action::SettingsPage(page), page.name(), true);
                }
            });
        }
    };
    ui.add_enabled_ui(ours, |ui| {
        controls::submenu(ui, words::WORKSPACE_SETTINGS, settings)
    });
    controls::menu_separator(ui);
    items.item(ui, Action::Preferences, words::PREFERENCES, true);
    controls::menu_separator(ui);
    items.item(ui, Action::Quit, words::EXIT, true);
}

/// The templates, blank first, the default marked and an unusable file greyed; then the window
/// that manages them. The list is read again each time it opens.
fn templates(ui: &mut Ui, items: &mut Items<'_, '_>) {
    let ready = items.view.win.templates.ready;
    controls::submenu(ui, words::TEMPLATES_NEW, |ui| {
        let (pass, id) = (ui.ctx().cumulative_pass_nr(), ui.scope_id().with("listed"));
        let last = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<u64>(id), pass));
        if last.saturating_add(1) < pass {
            items.view.act(Action::ListTemplates);
        }
        let all = items.view.win.templates.items.clone();
        // A row under the pointer is blue, the list's scroll bar is not.
        let plain = ui.ctx().global_style().visuals.widgets.clone();
        ui.visuals_mut().widgets = plain;
        egui::ScrollArea::vertical()
            .max_height(MOST_LISTED)
            .show(ui, |ui| {
                controls::menu_rows(ui);
                for (at, item) in all.iter().enumerate() {
                    if at == 1 {
                        controls::menu_separator(ui);
                    }
                    let title = controls::middle_cut(
                        ui.painter(),
                        &item.marked(),
                        WIDEST_LISTED,
                        &egui::TextStyle::Button.resolve(ui.style()),
                    );
                    let response = ui.add_enabled(ready && item.valid, controls::menu_item(title));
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
    controls::menu_separator(ui);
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
    controls::menu_separator(ui);
    let typing = items.typing;
    // The field's while it is typed in, once the engine has what was typed: opened again it starts
    // from that. Off where the field is gone, as a cue list's cell is: never the cue's instead.
    let typed = super::typing::left_for_menu(ui.ctx()).is_some() && items.view.answered;
    let text = |cues: Action, field: Action| (cues, if typing { field } else { cues });
    let on = edit && if typing { typed } else { chosen };
    items.item_doing(ui, text(Action::Cut, Action::CutText), words::CUT, on);
    // Copying takes nothing from a show that may only be watched.
    let copies = !items.view.doc.show_mode() && if typing { typed } else { chosen };
    items.item_doing(
        ui,
        text(Action::Copy, Action::CopyText),
        words::COPY,
        copies,
    );
    items.item_doing(
        ui,
        text(Action::Paste, Action::PasteText),
        words::PASTE,
        edit && (typed || !typing),
    );
    items.item(
        ui,
        Action::PasteProperties,
        words::PASTE_PROPERTIES,
        edit && chosen && items.view.copied.is_some(),
    );
    items.item(
        ui,
        Action::PasteMatchStyle,
        words::PASTE_MATCH_STYLE,
        edit && typed,
    );
    items.item(ui, Action::Delete, words::DELETE, edit && chosen);
    items.item_doing(
        ui,
        text(Action::SelectAll, Action::SelectText),
        words::SELECT_ALL,
        typed || !typing,
    );
    controls::menu_separator(ui);
    controls::submenu(ui, words::FIND, |ui| {
        let finds = !items.view.doc.show_mode();
        items.item(ui, Action::Find, words::FIND_FIND, finds);
        items.item(ui, Action::FindNext, words::FIND_NEXT, finds);
        items.item(ui, Action::FindPrevious, words::FIND_PREVIOUS, finds);
    });
    format_menu(ui, items);
}

/// Edit > Format, on for styled words that were being typed in as the menu was opened.
fn format_menu(ui: &mut Ui, items: &mut Items<'_, '_>) {
    let left = super::typing::left_for_menu(ui.ctx()).filter(|_| items.edit);
    let of = left.and_then(|field| items.view.win.inspector.format_of(ui.ctx(), field));
    let mut item = |ui: &mut Ui, format: Format| {
        let on = of.is_some_and(|(of, any)| format::is_on(ui.ctx(), format, of, any));
        items.item(ui, Action::Format(format), strings::format_item(format), on);
    };
    controls::submenu(ui, strings::format::FORMAT, |ui| {
        controls::submenu(ui, strings::format::FONT, |ui| {
            const GROUPS: [&[Format]; 4] = [
                &[
                    Format::ShowFonts,
                    Format::Bold,
                    Format::Italic,
                    Format::Underline,
                ],
                &[Format::Bigger, Format::Smaller],
                &[Format::ShowColours],
                &[Format::CopyStyle, Format::PasteStyle],
            ];
            for (at, group) in GROUPS.into_iter().enumerate() {
                if at > 0 {
                    controls::menu_separator(ui);
                }
                for format in group {
                    item(ui, *format);
                }
            }
        });
        controls::submenu(ui, strings::format::TEXT, |ui| {
            for align in [Format::AlignLeft, Format::AlignCentre, Format::AlignRight] {
                item(ui, align);
            }
        });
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
            controls::menu_separator(ui);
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
    let store = &doc.store;
    let one = items.view.win.selection.one();
    // There for a Playlist group only; one of fewer than two cues has no order to change.
    if let Some((_, cues)) = one.and_then(|id| cues::playlist(store, id)) {
        let on = edit && cues > 1;
        items.item(ui, Action::ShuffleGroup, words::SHUFFLE_GROUP, on);
    }
    controls::menu_separator(ui);
    // One file at a time.
    let file = one.and_then(|id| cue_file(doc, id));
    // There for a cue that plays a file only.
    if one
        .and_then(|id| store.cue(id))
        .is_some_and(|c| c.kind.has_media())
    {
        let opens = !doc.show_mode() && file.as_ref().is_some_and(|f| f.opens);
        items.item(ui, Action::OpenTarget, words::OPEN_TARGET, opens);
    }
    items.item(
        ui,
        Action::RevealTarget,
        strings::ROW_REVEAL_FILE,
        file.is_some(),
    );
    items.item(
        ui,
        Action::FindMissing,
        words::FIND_MISSING,
        edit && !doc.is_remote() && missing_files::any(store),
    );
    let selected = items.view.win.selected(doc);
    let selected: Vec<&Cue> = selected.iter().filter_map(|id| store.cue(*id)).collect();
    let template = selected.first().map_or_else(
        || words::EDIT_TEMPLATE.to_owned(),
        |c| words::edit_template(c.kind.type_name()),
    );
    let ours = edit && chosen && !doc.is_remote();
    items.item(ui, Action::EditTemplate, &template, ours);
    for (action, title, prop) in [
        (Action::PasteLevels, words::PASTE_LEVELS, Prop::Levels),
        (
            Action::PasteFadeShape,
            words::PASTE_FADE_SHAPE,
            Prop::BuiltInFades,
        ),
    ] {
        let takes = |from: &Cue| selected.iter().any(|c| prop.applies(store, from, c));
        let on = edit && items.view.copied.is_some_and(takes);
        items.item(ui, action, title, on);
    }
    controls::menu_separator(ui);
    let on = inspector::takes_levels(items.view);
    items.item(ui, Action::TakeLevels, words::TAKE_LEVELS, on);
    let on = inspector::takes_geometry(items.view);
    items.item(ui, Action::TakeGeometry, words::TAKE_GEOMETRY, on);
    // Not an edit: Show Mode keeps it.
    let fades = (selected.iter()).any(|cue| matches!(cue.kind, CueKind::Fade { .. }));
    items.item(ui, Action::RevertFade, words::REVERT_FADE, fades && runs);
    controls::menu_separator(ui);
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
    let grey = items.view.win.related.on;
    items.ticked(
        ui,
        Action::HighlightRelated,
        words::HIGHLIGHT_RELATED,
        grey,
        !doc.show_mode(),
    );
    controls::menu_separator(ui);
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
    controls::menu_separator(ui);
    // This computer's desktops, whatever show is in front: in Show Mode and with no engine too.
    let (black, back) = items.view.desktops;
    for (action, on) in [
        (Action::BlackOutDesktops, black),
        (Action::RestoreDesktops, back),
    ] {
        items.item(ui, action, strings::action(action), on);
    }
}

/// The least height of a window that has room for the View menu with a guest's extra row.
const VIEW_ROOM: f32 = 590.0;

fn shown(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    // The longest menu: closer rows where the window is too low for it.
    if ui.ctx().content_rect().height() < VIEW_ROOM {
        let spacing = ui.spacing_mut();
        spacing.interact_size.y = 19.5;
        spacing.button_padding.y = 1.0;
    }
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
    controls::menu_separator(ui);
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
    controls::menu_separator(ui);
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
    controls::menu_separator(ui);
    items.item(
        ui,
        Action::MovePlayheadToCue,
        words::MOVE_PLAYHEAD_TO_CUE,
        runs,
    );
    items.item(ui, Action::PlayheadNext, words::PLAYHEAD_NEXT, runs);
    items.item(ui, Action::PlayheadPrevious, words::PLAYHEAD_PREVIOUS, runs);
    // In a show of ours it is the show's own setting; that holds here too until told otherwise.
    if !ours {
        let name = strings::action(Action::FollowSelection);
        items.ticked(
            ui,
            Action::FollowSelection,
            name,
            doc.follows_selection(),
            runs,
        );
    }
    items.item(ui, Action::NextSequence, words::NEXT_SEQUENCE, runs);
    items.item(ui, Action::PreviousSequence, words::PREVIOUS_SEQUENCE, runs);
    controls::menu_separator(ui);
    items.item(ui, Action::MoveDown, words::MOVE_DOWN, edit && chosen);
    items.item(ui, Action::MoveUp, words::MOVE_UP, edit && chosen);
    controls::menu_separator(ui);
    items.item(ui, Action::EditMode, words::EDIT_MODE, !plain && ours);
    items.item(ui, Action::ShowMode, words::SHOW_MODE, plain && ours);
}

fn window(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let overrides = items.view.win.settings.overrides_open;
    let ours = !items.view.doc.is_remote();
    items.item(ui, Action::Minimize, words::MINIMIZE, true);
    items.item(ui, Action::Zoom, words::ZOOM, true);
    controls::menu_separator(ui);
    items.item(ui, Action::Launcher, words::LAUNCHER, true);
    controls::menu_separator(ui);
    items.item(ui, Action::Log, words::STATUS, true);
    items.ticked(ui, Action::Overrides, words::OVERRIDES, overrides, ours);
    controls::menu_separator(ui);
    items.item(ui, Action::TimecodeStatus, words::TIMECODE_STATUS, true);
    controls::menu_separator(ui);
    items.item(ui, Action::BringAllToFront, words::BRING_ALL, true);
}

fn help(ui: &mut Ui, items: &mut Items<'_, '_>) {
    controls::menu_rows(ui);
    let item = |items: &mut Items<'_, '_>, ui: &mut Ui, action| {
        items.item(ui, action, strings::action(action), true);
    };
    item(items, ui, Action::Help);
    controls::menu_separator(ui);
    item(items, ui, Action::CrashReports);
    controls::menu_separator(ui);
    item(items, ui, Action::Licences);
    controls::menu_separator(ui);
    let look = Action::LookForUpdate;
    let on = !items.view.win.update.show_on;
    items.item(ui, look, strings::action(look), on);
    items.item(ui, Action::About, words::ABOUT, true);
}
