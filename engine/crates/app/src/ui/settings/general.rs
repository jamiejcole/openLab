// SPDX-License-Identifier: GPL-3.0-or-later

//! The General page, laid out as the macOS app's grid: the time between GOs and the key-up rule,
//! the panic fade, the cues run at open and close, saving and backups, numbering and loading new
//! cues, the playhead lock, copying media, and the cue list's row size. Labels and boxes down the
//! left, number boxes in a column of their own with their units beside them, a rule between groups.

use eframe::egui::{Align, Ui};
use openlab_core::{Command, CueId, RowSize, WorkspaceSetting};

use super::{Form, check_width, label_at, label_width};
use crate::cues;
use crate::strings::{self, settings as words};
use crate::ui::controls::{self, Tick};
use crate::ui::window::{Do, View};

/// The number boxes' column, and the room between columns.
const BOX: f32 = 70.0;
const COLUMN_GAP: f32 = 10.0;
/// A note wraps at this width, as the Mac's do.
const NOTE: f32 = 460.0;
/// The room between the row-size buttons.
const RADIO_GAP: f32 = 12.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let mut out: Vec<WorkspaceSetting> = Vec::new();
    let line = controls::Size::Regular.line();
    let field_h = controls::Size::Regular.field_height();

    // The first column is as wide as what it holds; the box column is the boxes'; the last as
    // wide as the units or what spans the two (the row sizes).
    let first = [
        label_width(ui, words::GO_INTERVAL),
        label_width(ui, words::PANIC_TIME),
        label_width(ui, words::ROW_SIZE),
        check_width(ui, words::KEY_UP),
        check_width(ui, words::OPEN_CUE_NUMBER),
        check_width(ui, words::CLOSE_CUE_NUMBER),
        check_width(ui, words::AUTOSAVE_THIS),
        check_width(ui, words::BACKUP_COPIES),
        check_width(ui, words::BACKUP_BEFORE_SAVING),
        check_width(ui, words::ROTATE_BACKUPS),
        check_width(ui, words::NUMBER_STEP),
        check_width(ui, words::LOAD_AHEAD),
        check_width(ui, words::LOCK_PLAYHEAD),
        check_width(ui, words::COPY_MEDIA_ON_ADD),
        check_width(ui, words::NEWEST_ON_TOP),
    ]
    .into_iter()
    .fold(0.0_f32, f32::max);
    let sizes = [RowSize::Small, RowSize::Medium, RowSize::Large];
    let radios: f32 = sizes
        .iter()
        .map(|s| check_width(ui, strings::row_size(*s)))
        .sum::<f32>()
        + RADIO_GAP * 2.0;
    let box_x = first + COLUMN_GAP;
    let unit_x = box_x + BOX + COLUMN_GAP;
    let last = label_width(ui, words::SECONDS).max(radios - BOX - COLUMN_GAP);
    let width = unit_x + last;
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
    let tick = |form: &mut Form, ui: &mut Ui, on: bool, text: &str| -> bool {
        let mut cell = form.cell(ui, 0.0, check_width(ui, text), line);
        let clicked =
            controls::check(&mut cell, tick_of(on), text, controls::Size::Regular).clicked();
        form.next(line, 0.0);
        clicked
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
    if tick(&mut form, ui, settings.go_needs_key_up, words::KEY_UP) {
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

    if tick(&mut form, ui, settings.autosave, words::AUTOSAVE_THIS) {
        out.push(WorkspaceSetting::Autosave {
            value: !settings.autosave,
        });
    }
    form.rule(ui, width);
    if tick(
        &mut form,
        ui,
        settings.backup_automatically,
        words::BACKUP_COPIES,
    ) {
        out.push(WorkspaceSetting::BackupAutomatically {
            value: !settings.backup_automatically,
        });
    }
    form.note(ui, words::BACKUP_COPIES_NOTE, note_width, 4.0);
    if tick(
        &mut form,
        ui,
        settings.backup_before_saving,
        words::BACKUP_BEFORE_SAVING,
    ) {
        out.push(WorkspaceSetting::BackupBeforeSaving {
            value: !settings.backup_before_saving,
        });
    }
    if tick(
        &mut form,
        ui,
        settings.rotate_backups,
        words::ROTATE_BACKUPS,
    ) {
        out.push(WorkspaceSetting::RotateBackups {
            value: !settings.rotate_backups,
        });
    }
    form.note(ui, words::ROTATE_NOTE, note_width, 4.0);
    form.rule(ui, width);

    {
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
        settings.new_cues_auto_load,
        words::LOAD_AHEAD,
    ) {
        out.push(WorkspaceSetting::NewCuesAutoLoad {
            value: !settings.new_cues_auto_load,
        });
    }
    form.rule(ui, width);
    if tick(&mut form, ui, settings.lock_playhead, words::LOCK_PLAYHEAD) {
        out.push(WorkspaceSetting::LockPlayhead {
            value: !settings.lock_playhead,
        });
    }
    if tick(
        &mut form,
        ui,
        settings.copy_media_on_add,
        words::COPY_MEDIA_ON_ADD,
    ) {
        out.push(WorkspaceSetting::CopyMediaOnAdd {
            value: !settings.copy_media_on_add,
        });
    }
    form.note(ui, words::COPY_MEDIA_NOTE, note_width, 0.0);
    form.rule(ui, width);

    label_at(&mut form, ui, 0.0, words::ROW_SIZE, colour);
    let mut x = box_x;
    for value in sizes {
        let name = strings::row_size(value);
        let w = check_width(ui, name);
        let mut cell = form.cell(ui, x, w, line);
        let on = settings.cue_list_row_size == value;
        if controls::radio(&mut cell, on, name).clicked() && !on {
            out.push(WorkspaceSetting::CueListRowSize { value });
        }
        x += w + RADIO_GAP;
    }
    form.next(line, 0.0);
    if tick(
        &mut form,
        ui,
        settings.active_cues_newest_top,
        words::NEWEST_ON_TOP,
    ) {
        out.push(WorkspaceSetting::ActiveCuesNewestTop {
            value: !settings.active_cues_newest_top,
        });
    }
    form.right = form.right.max(width);
    form.end(ui);
    view.out.extend(
        out.into_iter()
            .map(|setting| Do::Settings(Command::SetWorkspaceSetting { setting })),
    );
}

fn tick_of(on: bool) -> Tick {
    if on { Tick::On } else { Tick::Off }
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
            .map(|c| c.number.clone().unwrap_or_else(|| cues::title(store, c)))
            .unwrap_or_default()
    };
    let rows = [
        (true, settings.open_cue_on, settings.open_cue),
        (false, settings.close_cue_on, settings.close_cue),
    ];
    let line = controls::Size::Regular.line();
    let field_h = controls::Size::Regular.field_height();
    let mut problem = None;
    for (opening, on, cue) in rows {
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
        let mut cell = form.cell(ui, 0.0, check_width(ui, name), line);
        // The box can be ticked once a cue is named.
        cell.add_enabled_ui(cue.is_some(), |ui| {
            if controls::check(ui, tick_of(on), name, controls::Size::Regular).clicked() {
                out.push(make(!on, cue));
            }
        });
        let shown = title(cue);
        let mut cell = form.cell(ui, box_x, BOX, field_h);
        if let Some(typed) = super::field(
            &mut cell,
            &mut view.win.settings,
            name,
            &shown,
            BOX,
            Align::Max,
        ) {
            match typed.trim() {
                "" => out.push(make(false, None)),
                typed => match cues::find(store, typed) {
                    Some(found) => out.push(make(true, Some(found))),
                    None => problem = Some(strings::NO_SUCH_CUE),
                },
            }
        }
        form.next(field_h, 0.0);
        if opening {
            form.note(ui, words::OPEN_CLOSE_NOTE, note_width, 4.0);
        }
    }
    if let Some(problem) = problem {
        view.win.settings.problem = Some(problem.to_owned());
    }
}
