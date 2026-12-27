// SPDX-License-Identifier: GPL-3.0-or-later

//! The General category's three pages, laid out as the macOS app's: General (the time between GOs
//! and the key-up rule, the panic fade, the cues run at open and close, numbering and loading new
//! cues, the playhead lock), Files (copying media, saving and backups) and Display (the cue list's
//! row size, a cart's tile size, the order of the active cues). Labels and boxes down the left,
//! number boxes in a column of their own with their units beside them, a rule between groups.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use eframe::egui::{Align, Ui};
use openlab_core::{Command, CueId, RowSize, WorkspaceSetting};

use super::{Form, check_width, label_at, label_width, tick_of};
use crate::cues;
use crate::strings::{self, settings as words};
use crate::ui::controls;
use crate::ui::window::{Do, View};

/// The number boxes' column, and the room between columns.
const BOX: f32 = 70.0;
const COLUMN_GAP: f32 = 10.0;
/// A note wraps at this width, as the Mac's do.
const NOTE: f32 = 460.0;
/// The room between the row-size buttons.
const RADIO_GAP: f32 = 12.0;

/// Sends what was clicked or typed on one of the pages.
fn send(view: &mut View<'_>, out: Vec<WorkspaceSetting>) {
    view.out.extend(
        out.into_iter()
            .map(|setting| Do::Settings(Command::SetWorkspaceSetting { setting })),
    );
}

/// A box on a line of its own: whether it was clicked.
fn tick(form: &mut Form, ui: &mut Ui, enabled: bool, on: bool, text: &str) -> bool {
    let line = controls::Size::Regular.line();
    let mut cell = form.cell(ui, 0.0, check_width(ui, text), line);
    if !enabled {
        cell.disable();
    }
    let clicked = controls::check(&mut cell, tick_of(on), text, controls::Size::Regular).clicked();
    form.next(line, 0.0);
    clicked
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let mut out: Vec<WorkspaceSetting> = Vec::new();
    let field_h = controls::Size::Regular.field_height();

    // The first column is as wide as what it holds; the box column is the boxes'; the last as
    // wide as the units.
    let first = [
        label_width(ui, words::GO_INTERVAL),
        label_width(ui, words::PANIC_TIME),
        check_width(ui, words::KEY_UP),
        check_width(ui, words::OPEN_CUE_NUMBER),
        check_width(ui, words::CLOSE_CUE_NUMBER),
        check_width(ui, words::NUMBER_STEP),
        check_width(ui, words::LOAD_AHEAD),
        check_width(ui, words::LOCK_PLAYHEAD),
    ]
    .into_iter()
    .fold(0.0_f32, f32::max);
    let box_x = first + COLUMN_GAP;
    let unit_x = box_x + BOX + COLUMN_GAP;
    let width = unit_x + label_width(ui, words::SECONDS);
    let note_width = NOTE.min(width);

    let mut form = Form::new(ui);
    let colour = view.look.label;

    // A label, a number box and its unit; gives what was typed once typing ends.
    let seconds =
        |form: &mut Form, ui: &mut Ui, view: &mut View<'_>, label: &str, now: f64, max: f64| {
            label_at(form, ui, 0.0, label, colour);
            let mut cell = form.cell(ui, box_x, BOX, field_h);
            let typed = number_box(&mut cell, view, label, now, 0.0..=max);
            label_at(form, ui, unit_x, words::SECONDS, colour);
            form.next(field_h, 0.0);
            typed
        };

    if let Some(value) = seconds(
        &mut form,
        ui,
        view,
        words::GO_INTERVAL,
        settings.min_go_interval,
        10.0,
    ) {
        out.push(WorkspaceSetting::MinGoInterval { value });
    }
    if tick(&mut form, ui, true, settings.go_needs_key_up, words::KEY_UP) {
        out.push(WorkspaceSetting::GoNeedsKeyUp {
            value: !settings.go_needs_key_up,
        });
    }
    form.rule(ui, width);
    if let Some(value) = seconds(
        &mut form,
        ui,
        view,
        words::PANIC_TIME,
        settings.panic_duration,
        60.0,
    ) {
        out.push(WorkspaceSetting::PanicDuration { value });
    }
    form.rule(ui, width);

    start_cues(&mut form, ui, view, &mut out, box_x, note_width);
    form.rule(ui, width);

    {
        let line = controls::Size::Regular.line();
        let mut cell = form.cell(ui, 0.0, check_width(ui, words::NUMBER_STEP), line);
        let on = settings.auto_number_new_cues;
        if controls::check(
            &mut cell,
            tick_of(on),
            words::NUMBER_STEP,
            controls::Size::Regular,
        )
        .clicked()
        {
            out.push(WorkspaceSetting::AutoNumberNewCues { value: !on });
        }
        let mut cell = form.cell(ui, box_x, BOX, field_h);
        cell.add_enabled_ui(on, |ui| {
            let now = settings.auto_number_increment;
            if let Some(value) = number_box(ui, view, words::NUMBER_STEP, now, 0.001..=1000.0) {
                out.push(WorkspaceSetting::AutoNumberIncrement { value });
            }
        });
        form.next(field_h, 0.0);
    }
    if tick(
        &mut form,
        ui,
        true,
        settings.new_cues_auto_load,
        words::LOAD_AHEAD,
    ) {
        out.push(WorkspaceSetting::NewCuesAutoLoad {
            value: !settings.new_cues_auto_load,
        });
    }
    form.rule(ui, width);
    if tick(
        &mut form,
        ui,
        true,
        settings.lock_playhead,
        words::LOCK_PLAYHEAD,
    ) {
        out.push(WorkspaceSetting::LockPlayhead {
            value: !settings.lock_playhead,
        });
    }
    form.right = form.right.max(width);
    form.end(ui);
    send(view, out);
}

/// Copying media, saving and backups, with the backups folder's button at the foot. All of it
/// is about the show computer's disk, so it is ticked there.
pub fn files(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let mut out: Vec<WorkspaceSetting> = Vec::new();
    let first = [
        check_width(ui, words::COPY_MEDIA_ON_ADD),
        check_width(ui, words::AUTOSAVE_THIS),
        check_width(ui, words::BACKUP_COPIES),
        check_width(ui, words::BACKUP_BEFORE_SAVING),
        check_width(ui, words::ROTATE_BACKUPS),
    ]
    .into_iter()
    .fold(0.0_f32, f32::max);
    let note_width = NOTE.min(ui.available_width());
    let width = first.max(note_width);
    let button_width = controls::Button::new(words::REVEAL_BACKUPS).fitting(ui).x;
    let mine = !view.doc.is_remote();
    let bottom = ui.clip_rect().bottom();

    let mut form = Form::new(ui);
    if tick(
        &mut form,
        ui,
        mine,
        settings.copy_media_on_add,
        words::COPY_MEDIA_ON_ADD,
    ) {
        out.push(WorkspaceSetting::CopyMediaOnAdd {
            value: !settings.copy_media_on_add,
        });
    }
    form.note(ui, words::COPY_MEDIA_NOTE, note_width, 0.0);
    form.rule(ui, width);
    if tick(&mut form, ui, mine, settings.autosave, words::AUTOSAVE_THIS) {
        out.push(WorkspaceSetting::Autosave {
            value: !settings.autosave,
        });
    }
    if tick(
        &mut form,
        ui,
        mine,
        settings.backup_automatically,
        words::BACKUP_COPIES,
    ) {
        out.push(WorkspaceSetting::BackupAutomatically {
            value: !settings.backup_automatically,
        });
    }
    form.note(ui, words::BACKUP_COPIES_NOTE, note_width, 4.0);
    form.rule(ui, width);
    if tick(
        &mut form,
        ui,
        mine,
        settings.backup_before_saving,
        words::BACKUP_BEFORE_SAVING,
    ) {
        out.push(WorkspaceSetting::BackupBeforeSaving {
            value: !settings.backup_before_saving,
        });
    }
    form.rule(ui, width);
    if tick(
        &mut form,
        ui,
        mine,
        settings.rotate_backups,
        words::ROTATE_BACKUPS,
    ) {
        out.push(WorkspaceSetting::RotateBackups {
            value: !settings.rotate_backups,
        });
    }
    form.note(ui, words::ROTATE_NOTE, note_width, 4.0);
    // The folder's button stands at the foot of the page.
    let foot = bottom - ui.max_rect().top() - controls::Size::Regular.height() - COLUMN_GAP;
    form.y = form.y.max(foot);
    backups_row(&mut form, ui, view, button_width + COLUMN_GAP);
    form.right = form.right.max(width);
    form.end(ui);
    send(view, out);
}

/// How the workspace is drawn: the cue list's row size and a cart's tile size, each a row of
/// the three sizes, and which end of Active Cues the newest is at.
pub fn display(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let mut out: Vec<WorkspaceSetting> = Vec::new();
    let line = controls::Size::Regular.line();
    let box_x =
        label_width(ui, words::ROW_SIZE).max(label_width(ui, words::CART_TILE_SIZE)) + COLUMN_GAP;
    let sizes = [RowSize::Small, RowSize::Medium, RowSize::Large];
    let radios: f32 = sizes
        .iter()
        .map(|s| check_width(ui, strings::row_size(*s)))
        .sum::<f32>()
        + RADIO_GAP * 2.0;
    let width = (box_x + radios).max(check_width(ui, words::NEWEST_ON_TOP));

    let mut form = Form::new(ui);
    let colour = view.look.label;
    for (label, now, setting) in [
        (
            words::ROW_SIZE,
            settings.cue_list_row_size,
            (|value| WorkspaceSetting::CueListRowSize { value }) as fn(RowSize) -> WorkspaceSetting,
        ),
        (words::CART_TILE_SIZE, settings.cart_tile_size, |value| {
            WorkspaceSetting::CartTileSize { value }
        }),
    ] {
        label_at(&mut form, ui, 0.0, label, colour);
        let mut x = box_x;
        for value in sizes {
            let name = strings::row_size(value);
            let w = check_width(ui, name);
            let mut cell = form.cell(ui, x, w, line);
            let on = now == value;
            let response = controls::radio(&mut cell, on, name);
            if response.clicked() && !on {
                out.push(setting(value));
            }
            x += w + RADIO_GAP;
        }
        form.next(line, 0.0);
        form.rule(ui, width);
    }
    if tick(
        &mut form,
        ui,
        true,
        settings.active_cues_newest_top,
        words::NEWEST_ON_TOP,
    ) {
        out.push(WorkspaceSetting::ActiveCuesNewestTop {
            value: !settings.active_cues_newest_top,
        });
    }
    form.right = form.right.max(width);
    form.end(ui);
    send(view, out);
}

/// The backups folder beside a saved show file, as the engine names it: `<name> backups`.
fn backups_folder(show: &Path) -> Option<PathBuf> {
    let stem = show.file_stem()?;
    let mut name = OsString::from(stem);
    name.push(" backups");
    Some(show.parent()?.join(name))
}

/// Starts reading the size of the show's backups folder, once the show has been saved.
pub(super) fn read_backups_size(view: &mut View<'_>) {
    let state = &mut view.win.settings;
    state.backups_reading = None;
    let Some(folder) = view
        .doc
        .store
        .document
        .path
        .as_deref()
        .filter(|_| !view.doc.is_remote())
        .and_then(|p| backups_folder(Path::new(p)))
    else {
        state.backups_size = None;
        return;
    };
    let (send, receive) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("backups size".into())
        .spawn(move || {
            // The page may be gone by the time the size is known: nobody to tell is fine.
            let _ = send.send(folder_size(&folder, FOLDER_DEPTH));
        });
    if started.is_ok() {
        state.backups_reading = Some(receive);
    }
}

/// How deep a backups folder is read: the engine writes it flat, so anything deeper is not its.
const FOLDER_DEPTH: u32 = 4;

/// Bytes of the files in `folder` and its folders `depth` deep, not following links, skipping
/// hidden names; 0 for a folder that is not there or cannot be read.
fn folder_size(folder: &Path, depth: u32) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            let bytes = entry.metadata().map_or(0, |m| m.len());
            total = total.saturating_add(bytes);
        } else if kind.is_dir() && depth > 0 {
            total = total.saturating_add(folder_size(&entry.path(), depth - 1));
        }
    }
    total
}

/// The button that shows the backups folder (or the show file, before there is one), and the
/// folder's size in the box column; nothing to show until the show has been saved once.
fn backups_row(form: &mut Form, ui: &mut Ui, view: &mut View<'_>, box_x: f32) {
    let state = &mut view.win.settings;
    if let Some(reading) = &state.backups_reading {
        match reading.try_recv() {
            Ok(size) => {
                state.backups_size = Some(size);
                state.backups_reading = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => state.backups_reading = None,
        }
    }
    // Another computer's folder cannot be shown here.
    let show = (view.doc.store.document.path.clone()).filter(|_| !view.doc.is_remote());
    let height = controls::Size::Regular.height();
    let button = controls::Button::new(words::REVEAL_BACKUPS);
    let w = button.fitting(ui).x;
    let mut cell = form.cell(ui, 0.0, w, height);
    let clicked = cell
        .add_enabled_ui(show.is_some(), |ui| button.show(ui))
        .inner
        .clicked();
    if let Some(show) = show.as_deref() {
        let size = words::backups_size(view.win.settings.backups_size.unwrap_or(0));
        let line = controls::Size::Regular.line();
        let top = form.y;
        form.y += (height - line) / 2.0;
        label_at(form, ui, box_x, &size, view.look.label_dim);
        form.y = top;
        if clicked {
            let show = Path::new(show);
            let folder = backups_folder(show).filter(|f| f.is_dir());
            if let Err(error) = reveal(folder.as_deref().unwrap_or(show), folder.is_some()) {
                view.win.settings.problem = Some(words::reveal_failed(&error.to_string()));
            }
        }
    }
    form.next(height, 0.0);
}

/// Shows `path` in this computer's file browser: a folder opened, a file selected in its own.
pub(crate) fn reveal(path: &Path, folder: bool) -> std::io::Result<()> {
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        if folder {
            c.arg(path);
        } else {
            let mut select = OsString::from("/select,");
            select.push(path);
            c.arg(select);
        }
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        if !folder {
            c.arg("-R");
        }
        c.arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if folder {
            path
        } else {
            path.parent().unwrap_or(path)
        });
        c
    };
    command.spawn().map(drop)
}

/// Opens `file` in the app this computer has for it.
pub(crate) fn open_in_its_app(file: &Path) -> std::io::Result<()> {
    if !file.is_file() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut command = std::process::Command::new(program);
    command.arg(file).spawn().map(drop)
}

/// A number box, its number at the right: `None` until typing ends with a number in `range`.
fn number_box(
    ui: &mut Ui,
    view: &mut View<'_>,
    name: &str,
    shown: f64,
    range: std::ops::RangeInclusive<f64>,
) -> Option<f64> {
    let typed = super::field(
        ui,
        &mut view.win.settings,
        name,
        &super::trim(shown),
        BOX,
        Align::Max,
    )?;
    match typed.trim().parse::<f64>() {
        Ok(value) if value.is_finite() && range.contains(&value) => Some(value),
        _ => {
            view.win.settings.problem = Some(words::out_of_range(*range.start(), *range.end()));
            None
        }
    }
}

/// The two rows that start a cue when the workspace opens and closes: a box, and the cue's number
/// (or name) in a box beside it, with a note under the first.
fn start_cues(
    form: &mut Form,
    ui: &mut Ui,
    view: &mut View<'_>,
    out: &mut Vec<WorkspaceSetting>,
    box_x: f32,
    note_width: f32,
) {
    let settings = view.doc.store.workspace().settings.clone();
    let doc = view.doc;
    let store = &doc.store;
    let title = |cue: Option<CueId>| {
        cue.and_then(|id| store.cue(id))
            .and_then(|c| c.number.clone())
            .unwrap_or_default()
    };
    let rows = [
        (true, settings.open_cue_on, settings.open_cue),
        (false, settings.close_cue_on, settings.close_cue),
    ];
    let line = controls::Size::Regular.line();
    let field_h = controls::Size::Regular.field_height();
    let mut problem = None;
    for (row, (opening, on, cue)) in rows.into_iter().enumerate() {
        let make = move |on: bool, cue: Option<CueId>| {
            if opening {
                WorkspaceSetting::OpenCue { on, cue }
            } else {
                WorkspaceSetting::CloseCue { on, cue }
            }
        };
        let name = if opening {
            words::OPEN_CUE_NUMBER
        } else {
            words::CLOSE_CUE_NUMBER
        };
        // As the Mac's: the box is always there to tick. Ticked with a cue kept from before,
        // that cue runs again; with none, the field takes the keys and waits for a number. The
        // field is open only while the box is ticked; unticking keeps the cue.
        let waiting = view.win.settings.start_waiting == Some(row);
        let ticked = on || waiting;
        let mut cell = form.cell(ui, 0.0, check_width(ui, name), line);
        let clicked =
            controls::check(&mut cell, tick_of(ticked), name, controls::Size::Regular).clicked();
        if clicked {
            let state = &mut view.win.settings;
            if ticked {
                state.start_waiting = None;
                if on {
                    out.push(make(false, cue));
                }
            } else if cue.is_some() {
                out.push(make(true, cue));
            } else {
                state.start_waiting = Some(row);
                state.start_focus = Some(row);
            }
        }
        let shown = title(cue);
        // A tick just given opens the field in this same drawing, so it can take the keys.
        let open = on || view.win.settings.start_waiting == Some(row);
        let mut cell = form.cell(ui, box_x, BOX, field_h);
        // The click that ticked the box would take the keys back from the field: they are
        // given on the next drawing.
        let focusing = !clicked && view.win.settings.start_focus == Some(row);
        if focusing {
            view.win.settings.start_focus = None;
        }
        let (typed, held) = cell
            .add_enabled_ui(open, |ui| {
                let id = ui.make_persistent_id(name);
                if focusing {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                let typed = super::field(ui, &mut view.win.settings, name, &shown, BOX, Align::Max);
                (typed, ui.memory(|m| m.has_focus(id)))
            })
            .inner;
        if let Some(typed) = typed {
            view.win.settings.start_waiting = None;
            match typed.trim() {
                "" if on => out.push(make(false, None)),
                "" => problem = Some(words::START_CUE_EMPTY.to_owned()),
                typed => match cues::by_number(store.workspace(), typed).map(|c| c.id) {
                    Some(found) => out.push(make(true, Some(found))),
                    None => problem = Some(words::no_cue_with_number(typed)),
                },
            }
        } else if waiting && !clicked && !focusing && !held {
            // The keys left the field with nothing given: the tick is not kept.
            view.win.settings.start_waiting = None;
            problem = Some(words::START_CUE_EMPTY.to_owned());
        }
        form.next(field_h, 0.0);
        if opening {
            form.note(ui, words::OPEN_CLOSE_NOTE, note_width, 4.0);
        }
        // A ticked cue that is gone, or that its field has no number to show for.
        let wrong = match cue {
            Some(id) if on && store.cue(id).is_none() => words::START_CUE_GONE,
            Some(_) if on && shown.is_empty() => words::START_CUE_UNNUMBERED,
            _ => continue,
        };
        form.y -= 3.0;
        let font = controls::font(controls::Size::Small);
        let h = form.words(ui, 0.0, note_width, wrong, font, view.look.red);
        form.next(h, 0.0);
    }
    if problem.is_some() {
        view.win.settings.problem = problem;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backups_folder_is_named_for_the_show() {
        let show = Path::new("shows").join("Hamlet.openlab");
        let folder = backups_folder(&show);
        assert_eq!(folder, Some(Path::new("shows").join("Hamlet backups")));
        assert_eq!(backups_folder(Path::new("")), None);
    }

    #[test]
    fn a_size_is_said_in_a_file_browsers_units() {
        let said: Vec<String> = [0, 1, 999, 12_400, 1_940_000, 2_254_000_000]
            .into_iter()
            .map(words::byte_count)
            .collect();
        assert_eq!(
            said,
            [
                "0 bytes",
                "1 byte",
                "999 bytes",
                "12 KB",
                "1.9 MB",
                "2.25 GB"
            ]
        );
    }

    /// The size counts files in the folder and below it, not hidden ones, and a folder that is
    /// not there is 0.
    #[test]
    fn the_backups_size_counts_the_files_under_the_folder() {
        let dir = std::env::temp_dir().join(format!("openlab-backups-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("a.openlab"), [0u8; 100]).unwrap();
        std::fs::write(dir.join("inner").join("b.openlab"), [0u8; 20]).unwrap();
        std::fs::write(dir.join(".hidden"), [0u8; 7]).unwrap();
        assert_eq!(folder_size(&dir, FOLDER_DEPTH), 120);
        assert_eq!(folder_size(&dir, 0), 100);
        assert_eq!(folder_size(&dir.join("missing"), FOLDER_DEPTH), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
