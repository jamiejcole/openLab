// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace settings to and from a file (docs/file-format.md, section 4.9), as the macOS app's:
//! Export writes every group, with where patches play and routes are shown on this computer;
//! Import takes them from a file, another open workspace or the app's defaults, offers the groups
//! it holds and brings the ticked ones in as one undo step, then where its patches play and its
//! routes are shown. The file is read and written off the window's thread, so a slow disk never
//! holds up GO.

mod file;
mod plan;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

use eframe::egui::{
    self, Color32, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use openlab_core::protocol::{Request, ResultData};
use openlab_core::{Command, DisplayChoice, PatchMapping};
use serde_json::Value;

pub use self::file::{EXTENSION, File, Group};
use self::plan::Plan;
use crate::client::{Doc, DocKey};
use crate::strings::{self, settings as words};
use crate::ui::controls::{self, Button};
use crate::ui::files::{self, Wanted};
use crate::ui::stand_back::Asks;
use crate::ui::window::{Do, View};
use crate::ui::{App, Purpose};

/// An import being chosen: the file, the groups ticked, and the row the keys act on.
pub struct Import {
    pub file: File,
    /// Where it was read from: the file's name, a workspace's, or the app's defaults.
    pub source: String,
    pub ticked: HashSet<Group>,
    pub row: usize,
}

impl Import {
    fn new(file: File, source: String) -> Self {
        Self {
            file,
            source,
            // Nothing is ticked at first, so a group is replaced only when chosen.
            ticked: HashSet::new(),
            row: 0,
        }
    }
}

/// A file being read or written beside the window.
pub enum Job {
    Reading(mpsc::Receiver<Result<File, &'static str>>, String),
    Writing(mpsc::Receiver<Result<(), String>>),
}

pub fn buttons(ui: &mut Ui, view: &mut View<'_>) {
    // A settings file holds devices, displays and passcodes: in another computer's show it is
    // for that computer.
    let ours = !view.doc.is_remote();
    let button = |ui: &mut Ui, title| {
        ui.add_enabled_ui(ours, |ui| Button::new(title).show(ui))
            .inner
    };
    let import = button(ui, words::IMPORT);
    if view.doc.show_mode() {
        if import.clicked() {
            view.win.settings.say(words::IMPORT_SHOW_MODE.to_owned());
        }
    } else {
        egui::Popup::menu(&import).gap(2.0).show(|ui| {
            controls::menu_rows(ui);
            sources(ui, view);
        });
    }
    import.on_hover_text(words::IMPORT_TIP);
    let export = button(ui, words::EXPORT);
    if export.clicked() {
        // Allowed in Show Mode: it changes nothing.
        view.out.push(Do::With(Box::new(export_from)));
    }
    export.on_hover_text(words::EXPORT_TIP);
}

/// What Import brings settings in from: a file, each other open workspace, the app's defaults.
fn sources(ui: &mut Ui, view: &mut View<'_>) {
    let item = |ui: &mut Ui, text: String| {
        let response = ui.add(controls::menu_item(text));
        if response.clicked() {
            ui.close();
        }
        response.clicked()
    };
    if item(ui, words::FROM_FILE.to_owned()) {
        view.out.push(Do::Pick(
            Wanted::Settings { save: None },
            Box::new(read_beside),
        ));
    }
    controls::menu_separator(ui);
    let others = view.win.settings.others.clone();
    if others.is_empty() {
        ui.add_enabled(false, controls::menu_item(words::FROM_NONE));
    }
    for (other, name) in others {
        let font = controls::font(controls::Size::Regular);
        let shown = controls::middle_cut(ui.painter(), &name, SOURCE_WIDTH, &font);
        if item(ui, words::from_workspace(&shown)) {
            let from = move |app: &mut App, key| offer_workspace(app, key, other);
            view.out.push(Do::With(Box::new(from)));
        }
    }
    controls::menu_separator(ui);
    if item(ui, words::FROM_DEFAULTS.to_owned()) {
        let source = words::DEFAULTS_NAME.to_owned();
        let import = Import::new(File::defaults(), source);
        view.out
            .push(Do::With(Box::new(move |app, key| offer(app, key, import))));
    }
}

/// The widest a workspace's name is in the menu.
const SOURCE_WIDTH: f32 = 320.0;

/// Says something at the settings window's foot, or in the footer once that window is closed.
fn say(app: &mut App, key: DocKey, text: String) {
    match app.window_mut(key) {
        Some(window) if window.settings_open => window.settings.say(text),
        _ => {
            if let Some(doc) = app.client.doc_mut(key) {
                doc.notice(text);
            }
        }
    }
}

/// Whether the workspace is in Show Mode, which takes no import, and then says so.
fn refused(app: &mut App, key: DocKey) -> bool {
    let show_mode = app.client.doc(key).is_none_or(Doc::show_mode);
    if show_mode {
        say(app, key, words::IMPORT_SHOW_MODE.to_owned());
    }
    show_mode
}

fn offer(app: &mut App, key: DocKey, import: Import) {
    if refused(app, key) {
        return;
    }
    if let Some(window) = app.window_mut(key) {
        window.settings.import = Some(import);
    }
}

/// Offers what another open workspace holds, with where its patches play on this computer.
fn offer_workspace(app: &mut App, key: DocKey, other: DocKey) {
    if refused(app, key) || app.client.doc(other).is_none() {
        return;
    }
    let call = app.client.request(other, Request::ListPatchMappings);
    app.then(call, move |app, answer| {
        let mappings = match answer.map(|body| body.data) {
            Ok(Some(ResultData::PatchMappings { patches })) => patches,
            Ok(_) => Vec::new(),
            Err(why) => return say(app, key, strings::failure(&why)),
        };
        // Closed since it was asked for: there is nothing to offer.
        let Some(doc) = app.client.doc(other) else {
            return;
        };
        let source = words::quoted(doc.name());
        let value = file::of(doc.store.workspace(), &mappings, &BTreeMap::new());
        match file::take(&value) {
            Ok(file) => offer(app, key, Import::new(file, source)),
            Err(why) => say(app, key, why.to_owned()),
        }
    });
}

fn read_beside(app: &mut App, key: DocKey, path: PathBuf) {
    if refused(app, key) {
        return;
    }
    let (send, receive) = mpsc::channel();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let source = words::quoted(&name);
    // A thread that cannot be started drops the sender, which says the file could not be read.
    let _ = std::thread::Builder::new()
        .name("settings file".into())
        .spawn(move || {
            let _ = send.send(read_file(&path));
        });
    if let Some(window) = app.window_mut(key) {
        window.settings.job = Some(Job::Reading(receive, source));
    }
}

fn read_file(path: &Path) -> Result<File, &'static str> {
    let size = std::fs::metadata(path)
        .map_err(|_| words::FILE_UNREADABLE)?
        .len();
    if size > file::MAX_BYTES {
        return Err(words::FILE_TOO_LARGE);
    }
    let bytes = std::fs::read(path).map_err(|_| words::FILE_UNREADABLE)?;
    file::read(&bytes)
}

/// Reads where the patches play and the routes are shown now, whatever page is shown, then asks
/// where to write the file. A file without them would lose them in silence, so none is written
/// when they cannot be read.
fn export_from(app: &mut App, key: DocKey) {
    let call = app.client.request(key, Request::ListPatchMappings);
    app.then(call, move |app, answer| {
        let mappings = match answer.map(|body| body.data) {
            Ok(Some(ResultData::PatchMappings { patches })) => patches,
            Ok(_) => Vec::new(),
            Err(why) => return say(app, key, words::not_written(&strings::failure(&why))),
        };
        let call = app.client.request(key, Request::ListRouteDisplays);
        app.then(call, move |app, answer| {
            let displays: BTreeMap<String, DisplayChoice> = match answer.map(|body| body.data) {
                Ok(Some(ResultData::RouteDisplays { routes, .. })) => (routes.into_iter())
                    .filter_map(|e| Some((e.route.0.to_string(), e.mapping?)))
                    .collect(),
                Ok(_) => BTreeMap::new(),
                Err(why) => return say(app, key, words::not_written(&strings::failure(&why))),
            };
            let Some(doc) = app.client.doc(key) else {
                return;
            };
            let file = file::of(doc.store.workspace(), &mappings, &displays);
            let name = format!("{}.{EXTENSION}", words::export_name(doc.name()));
            let wanted = Wanted::Settings { save: Some(name) };
            let then = move |app: &mut App, path| write_beside(app, key, file, path);
            app.pick(wanted, Purpose::Then(Box::new(then)));
        });
    });
}

fn write_beside(app: &mut App, key: DocKey, file: Value, path: PathBuf) {
    let (send, receive) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("settings file".into())
        .spawn(move || {
            let written = files::write_whole(&path, |part| {
                std::fs::write(part, serde_json::to_vec_pretty(&file)?)
            });
            let _ = send.send(written.map_err(|e| e.to_string()));
        });
    if let Some(window) = app.window_mut(key) {
        window.settings.job = Some(Job::Writing(receive));
    }
}

/// Takes in a settings file read or written beside the window. One read once the window is closed
/// offers nothing; one that could not be written is said wherever it is seen.
pub fn poll(ctx: &egui::Context, view: &mut View<'_>) {
    use mpsc::TryRecvError::{Disconnected, Empty};
    let open = view.win.settings_open;
    let state = &mut view.win.settings;
    let said = match state.job.take() {
        None => return,
        Some(Job::Reading(receive, source)) => match receive.try_recv() {
            _ if !open => return,
            Ok(Ok(_)) if view.doc.show_mode() => words::IMPORT_SHOW_MODE.to_owned(),
            Ok(Ok(file)) => {
                state.import = Some(Import::new(file, source));
                return;
            }
            Ok(Err(why)) => why.to_owned(),
            Err(Empty) => {
                state.job = Some(Job::Reading(receive, source));
                return ctx.request_repaint_after(POLL);
            }
            Err(Disconnected) => words::FILE_UNREADABLE.to_owned(),
        },
        Some(Job::Writing(receive)) => match receive.try_recv() {
            Ok(Ok(())) => {
                state.clear_line();
                return;
            }
            Ok(Err(why)) => words::not_written(&why),
            Err(Empty) => {
                state.job = Some(Job::Writing(receive));
                return ctx.request_repaint_after(POLL);
            }
            Err(Disconnected) => words::not_written("-"),
        },
    };
    if open {
        state.say(said);
    } else {
        view.out.push(Do::Say(said));
    }
}

const POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Brings the ticked groups in as one undo step. Refused, nothing changes: where its patches play
/// and its routes are shown is set only once it is taken.
fn apply(app: &mut App, key: DocKey, file: &File, ticked: &HashSet<Group>) {
    if refused(app, key) {
        return;
    }
    let Some(doc) = app.client.doc(key) else {
        return;
    };
    let mut plan = Plan::new(doc.store.workspace(), file, ticked);
    if let Some(window) = app.window_mut(key) {
        window.settings.clear_line();
    }
    let commands = std::mem::take(&mut plan.commands);
    if commands.is_empty() {
        return place(app, key, plan);
    }
    let step = Command::Transaction { commands };
    let call = app.client.settings_call(key, step, None);
    app.then(call, move |app, answer| match answer {
        Ok(_) => place(app, key, plan),
        Err(why) => say(app, key, strings::failure(&why)),
    });
}

/// What the requests after an import have answered so far.
struct Placing {
    left: usize,
    refusals: Vec<String>,
    displays: Vec<DisplayChoice>,
    mappings: Vec<PatchMapping>,
    notes: Vec<String>,
}

/// Sets where the imported patches play and the routes are shown on this computer: as the file
/// says, never on another device or display.
fn place(app: &mut App, key: DocKey, plan: Plan) {
    let displays = plan.displays.into_iter().map(|(route, choice)| {
        let kept = choice.clone();
        let request = Request::StoreRouteDisplay { route, choice };
        (request, Some(kept), None)
    });
    let mappings = plan.mappings.into_iter().map(|(patch, mapping)| {
        let kept = mapping.clone();
        let request = Request::StorePatchMapping { patch, mapping };
        (request, None, Some(kept))
    });
    let requests: Vec<_> = displays.chain(mappings).collect();
    let placing = Placing {
        left: requests.len(),
        refusals: Vec::new(),
        displays: Vec::new(),
        mappings: Vec::new(),
        notes: plan.notes,
    };
    if requests.is_empty() {
        return placed(app, key, &placing);
    }
    let placing = Rc::new(RefCell::new(placing));
    for (request, display, mapping) in requests {
        let placing = placing.clone();
        let call = app.client.request(key, request);
        app.then(call, move |app, answer| {
            let mut now = placing.borrow_mut();
            now.left = now.left.saturating_sub(1);
            match answer {
                Ok(_) => {
                    now.displays.extend(display);
                    now.mappings.extend(mapping);
                }
                Err(why) => {
                    let why = strings::failure(&why);
                    if !now.refusals.contains(&why) {
                        now.refusals.push(why);
                    }
                }
            }
            let done = now.left == 0;
            drop(now);
            if done {
                look_for_displays(app, key, placing);
            }
        });
    }
}

/// Counts the routes shown on a display this computer lacks now, then the patches' devices.
fn look_for_displays(app: &mut App, key: DocKey, placing: Rc<RefCell<Placing>>) {
    if placing.borrow().displays.is_empty() {
        return look_for_devices(app, key, placing);
    }
    let call = app.client.request(key, Request::ListDisplays);
    app.then(call, move |app, answer| {
        if let Ok(Some(ResultData::Displays { displays, .. })) = answer.map(|body| body.data) {
            let here = |c: &DisplayChoice| displays.iter().any(|d| d.id == c.display);
            let mut now = placing.borrow_mut();
            let gone = now.displays.iter().filter(|c| !here(c)).count();
            if gone > 0 {
                now.notes.push(words::displays_away(gone));
            }
        }
        look_for_devices(app, key, placing);
    });
}

fn look_for_devices(app: &mut App, key: DocKey, placing: Rc<RefCell<Placing>>) {
    if placing.borrow().mappings.is_empty() {
        return placed(app, key, &placing.borrow());
    }
    let call = app.client.request(key, Request::ListDevices);
    app.then(call, move |app, answer| {
        if let Ok(Some(ResultData::Devices { devices, .. })) = answer.map(|body| body.data) {
            let here = |m: &PatchMapping| m.system || devices.iter().any(|d| d.name == m.device);
            let mut now = placing.borrow_mut();
            let gone = now.mappings.iter().filter(|m| !here(m)).count();
            if gone > 0 {
                now.notes.push(words::devices_away(gone));
            }
        }
        placed(app, key, &placing.borrow());
    });
}

/// The import is done: what it kept or could not place is said, and the page reads again.
fn placed(app: &mut App, key: DocKey, placing: &Placing) {
    if let Some(window) = app.window_mut(key) {
        window.settings.refresh();
    }
    let lines: Vec<&str> = (placing.refusals.iter())
        .chain(&placing.notes)
        .map(String::as_str)
        .collect();
    if !lines.is_empty() {
        say(app, key, lines.join(" "));
    }
}

/// The sheet's keys, as the Mac's list takes them: Up and Down move the row, Space ticks it, A
/// ticks all and N none; Return imports what is ticked and Esc cancels. Import, or cancel, asked for.
fn sheet_keys(ui: &Ui, import: &mut Import, groups: &[Group]) -> (bool, bool) {
    let (mut go, mut cancel) = (false, false);
    // Nothing behind the sheet has the keys, nor takes them by Tab.
    ui.memory_mut(|m| {
        m.move_focus(egui::FocusDirection::None);
        if let Some(focused) = m.focused() {
            m.surrender_focus(focused);
        }
    });
    let events = ui.input(|i| i.events.clone());
    for event in events {
        let egui::Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        if modifiers.command || modifiers.ctrl || modifiers.alt {
            continue;
        }
        match key {
            egui::Key::ArrowUp => import.row = import.row.saturating_sub(1),
            egui::Key::ArrowDown => {
                import.row = (import.row + 1).min(groups.len().saturating_sub(1));
            }
            egui::Key::Space => {
                if let Some(group) = groups.get(import.row) {
                    toggle(import, *group);
                }
            }
            egui::Key::A => import.ticked = groups.iter().copied().collect(),
            egui::Key::N => import.ticked.clear(),
            egui::Key::Enter if !repeat => go = true,
            egui::Key::Escape => cancel = true,
            _ => {}
        }
    }
    (go && !import.ticked.is_empty(), cancel)
}

fn toggle(import: &mut Import, group: Group) {
    if !import.ticked.remove(&group) {
        import.ticked.insert(group);
    }
}

/// Words drawn on the sheet, read out as a label.
fn said(ui: &Ui, rect: Rect, text: &str) {
    let id = ui.make_persistent_id(("import sheet words", text));
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// The Import sheet over the settings window, as the macOS app's: what the file holds, a box
/// each with what it includes, what was left out of the file, Cancel and Import. Nothing is
/// ticked at first. While it is up the window behind it takes no clicks.
pub fn sheet(ui: &mut Ui, view: &mut View<'_>, whole: Rect) {
    // Under the sheet: a click anywhere else in the window does nothing.
    crate::ui::spoken::blocker(ui, Asks::Import, whole);
    let look = view.look;
    let Some(mut import) = view.win.settings.import.take() else {
        return;
    };
    let groups: Vec<Group> = Group::ALL
        .into_iter()
        .filter(|g| import.file.has(*g))
        .collect();
    let row_before = import.row;
    let (mut go, mut cancel) = sheet_keys(ui, &mut import, &groups);
    let warnings = import.file.warnings.clone();
    let width = SHEET_WIDTH;
    let inner = width - 2.0 * SHEET_INSET;
    let painter = ui.painter().clone();
    let font = |size: controls::Size| controls::font(size);
    let prompt = painter.layout(
        words::import_prompt(&import.source),
        crate::ui::theme::semibold(controls::Size::Regular.font()),
        look.label,
        inner,
    );
    let hint = painter.layout(
        words::IMPORT_KEYS.to_owned(),
        font(controls::Size::Small),
        look.label_dim,
        inner,
    );
    let warn = (!warnings.is_empty()).then(|| {
        let mut job = egui::text::LayoutJob::simple(
            format!("{}\n{}", words::LEFT_OUT, warnings.join("\n")),
            font(controls::Size::Small),
            look.orange,
            inner,
        );
        job.wrap.max_rows = 6;
        painter.layout_job(job)
    });
    let rows = groups.len().clamp(1, 5) as f32;
    let table_h = rows * SHEET_ROW + 4.0;
    let mut height = SHEET_INSET
        + prompt.size().y
        + SHEET_GAP
        + hint.size().y
        + SHEET_GAP
        + table_h
        + SHEET_GAP
        + controls::Size::Regular.height()
        + SHEET_INSET;
    if let Some(warn) = &warn {
        height += warn.size().y + SHEET_GAP;
    }
    let rect = Rect::from_min_size(
        pos2(whole.center().x - width / 2.0, whole.top()),
        vec2(width, height),
    );
    // A sheet: the window's own colour a step lighter, rounded at its foot, a shadow under it.
    let shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if look.dark { 140 } else { 60 }),
    };
    painter.add(shadow.as_shape(rect, controls::rounded(10.0)));
    let fill = if look.dark {
        Color32::from_gray(40)
    } else {
        Color32::from_gray(246)
    };
    painter.rect(
        rect,
        controls::rounded(10.0),
        fill,
        Stroke::new(1.0, look.line),
        StrokeKind::Inside,
    );
    let mut y = rect.top() + SHEET_INSET;
    let left = rect.left() + SHEET_INSET;
    let prompt_text = words::import_prompt(&import.source);
    said(
        ui,
        Rect::from_min_size(pos2(left, y), prompt.size()),
        &prompt_text,
    );
    painter.galley(pos2(left, y), prompt.clone(), look.label);
    y += prompt.size().y + SHEET_GAP;
    said(
        ui,
        Rect::from_min_size(pos2(left, y), hint.size()),
        words::IMPORT_KEYS,
    );
    painter.galley(pos2(left, y), hint.clone(), look.label_dim);
    y += hint.size().y + SHEET_GAP;
    let table = Rect::from_min_size(pos2(left, y), vec2(inner, table_h));
    painter.rect_stroke(table, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let mut list = super::part(ui, table.shrink(2.0), whole);
    ScrollArea::vertical()
        .id_salt("import groups")
        .auto_shrink(false)
        .show(&mut list, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for (i, group) in groups.iter().enumerate() {
                let size = vec2(ui.available_width(), SHEET_ROW);
                let (row, pressed) = ui.allocate_exact_size(size, Sense::click());
                if pressed.clicked() {
                    import.row = i;
                }
                if import.row == i && row_before != i {
                    ui.scroll_to_rect(row, None);
                }
                // One ground for every row, as the Mac's list, and the chosen one's over it.
                let fill = controls::row_fill(&look, 0, import.row == i, true);
                ui.painter().rect_filled(row, 0, fill);
                let tick = if import.ticked.contains(group) {
                    controls::Tick::On
                } else {
                    controls::Tick::Off
                };
                let note = words::includes(*group);
                let top = if note.is_some() {
                    row.top() + 6.0
                } else {
                    row.center().y - 8.0
                };
                let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                    pos2(row.left() + 4.0, top),
                    pos2(row.right() - 4.0, row.bottom()),
                )));
                let name = words::group(*group);
                let size = controls::Size::Regular;
                if controls::check(&mut cell, tick, name, size).clicked() {
                    import.row = i;
                    toggle(&mut import, *group);
                }
                if let Some(note) = note {
                    let room = row.width() - 8.0;
                    let small = controls::Size::Small;
                    let galley = controls::truncated(ui, note, small, room, look.label_dim);
                    ui.painter()
                        .galley(pos2(row.left() + 4.0, top + 18.0), galley, look.label_dim);
                }
            }
        });
    y += table_h + SHEET_GAP;
    if let Some(warn) = warn {
        let h = warn.size().y;
        let lines = Rect::from_min_size(pos2(left, y), warn.size());
        said(ui, lines, &warnings.join("\n"));
        painter.galley(pos2(left, y), warn, look.orange);
        y += h + SHEET_GAP;
    }
    let mut buttons = super::part(
        ui,
        Rect::from_min_size(pos2(left, y), vec2(inner, controls::Size::Regular.height())),
        whole,
    );
    buttons.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        go |= ui
            .add_enabled_ui(!import.ticked.is_empty(), |ui| {
                Button::new(words::IMPORT_GO).default_button(true).show(ui)
            })
            .inner
            .clicked();
        cancel |= Button::new(words::CANCEL).show(ui).clicked();
    });
    if cancel {
        return;
    }
    if go {
        let Import { file, ticked, .. } = import;
        let then = move |app: &mut App, key| apply(app, key, &file, &ticked);
        view.out.push(Do::With(Box::new(then)));
        return;
    }
    view.win.settings.import = Some(import);
}

/// The sheet's size and spacing: the macOS app's.
const SHEET_WIDTH: f32 = 420.0;
const SHEET_INSET: f32 = 16.0;
const SHEET_GAP: f32 = 10.0;
const SHEET_ROW: f32 = 46.0;
