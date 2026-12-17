// SPDX-License-Identifier: GPL-3.0-or-later

//! General settings: GO, panic, the list, new cues, the cues run at open and close, and saving.

use eframe::egui::{DragValue, Grid, Ui};
use openlab_core::{Command, CueId, RowSize, WorkspaceSetting};

use super::{heading, note};
use crate::cues;
use crate::strings::{self, settings as words};
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let out = &mut Vec::new();
    let set = |out: &mut Vec<Do>, setting: WorkspaceSetting| {
        out.push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    };
    Grid::new("general").num_columns(2).show(ui, |ui| {
        ui.label(strings::SET_MIN_GO);
        let mut value = settings.min_go_interval;
        if ui.add(seconds(&mut value, 10.0)).changed() {
            set(out, WorkspaceSetting::MinGoInterval { value });
        }
        ui.end_row();
        ui.label(strings::SET_PANIC);
        let mut value = settings.panic_duration;
        if ui.add(seconds(&mut value, 60.0)).changed() {
            set(out, WorkspaceSetting::PanicDuration { value });
        }
        ui.end_row();
        ui.label(strings::SET_ROWS);
        ui.horizontal(|ui| {
            for value in [RowSize::Small, RowSize::Medium, RowSize::Large] {
                let on = settings.cue_list_row_size == value;
                if ui.radio(on, strings::row_size(value)).clicked() && !on {
                    set(out, WorkspaceSetting::CueListRowSize { value });
                }
            }
        });
        ui.end_row();
    });
    let tick = |ui: &mut Ui,
                out: &mut Vec<Do>,
                value: bool,
                text: &str,
                make: fn(bool) -> WorkspaceSetting| {
        let mut value = value;
        if ui.checkbox(&mut value, text).changed() {
            set(out, make(value));
        }
    };
    tick(
        ui,
        out,
        settings.lock_playhead,
        strings::SET_LOCK,
        |value| WorkspaceSetting::LockPlayhead { value },
    );
    tick(
        ui,
        out,
        settings.go_needs_key_up,
        strings::SET_KEY_UP,
        |value| WorkspaceSetting::GoNeedsKeyUp { value },
    );
    tick(
        ui,
        out,
        settings.active_cues_newest_top,
        words::ACTIVE_TOP,
        |value| WorkspaceSetting::ActiveCuesNewestTop { value },
    );

    heading(ui, words::NEW_CUES);
    ui.horizontal(|ui| {
        tick(
            ui,
            out,
            settings.auto_number_new_cues,
            words::AUTO_NUMBER,
            |value| WorkspaceSetting::AutoNumberNewCues { value },
        );
        let mut value = settings.auto_number_increment;
        let drag = DragValue::new(&mut value)
            .range(0.001..=1000.0)
            .speed(0.1)
            .max_decimals(3)
            .update_while_editing(false);
        if ui.add(drag).changed() {
            set(out, WorkspaceSetting::AutoNumberIncrement { value });
        }
    });
    tick(
        ui,
        out,
        settings.new_cues_auto_load,
        words::AUTO_LOAD,
        |value| WorkspaceSetting::NewCuesAutoLoad { value },
    );
    tick(
        ui,
        out,
        settings.copy_media_on_add,
        words::COPY_MEDIA,
        |value| WorkspaceSetting::CopyMediaOnAdd { value },
    );

    heading(ui, words::OPEN_CLOSE);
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
    let mut problem = None;
    Grid::new("open close").num_columns(2).show(ui, |ui| {
        for (opening, on, cue) in rows {
            let make = move |on: bool, cue: Option<CueId>| {
                if opening {
                    WorkspaceSetting::OpenCue { on, cue }
                } else {
                    WorkspaceSetting::CloseCue { on, cue }
                }
            };
            let mut ticked = on;
            let name = if opening {
                words::OPEN_CUE
            } else {
                words::CLOSE_CUE
            };
            if ui
                .add_enabled(
                    cue.is_some(),
                    eframe::egui::Checkbox::new(&mut ticked, name),
                )
                .changed()
            {
                set(out, make(ticked, cue));
            }
            let shown = title(cue);
            if let Some(typed) = super::text(ui, &mut view.win.settings, name, &shown, 90.0) {
                match typed.trim() {
                    "" => set(out, make(false, None)),
                    typed => match cues::find(store, typed) {
                        Some(found) => set(out, make(true, Some(found))),
                        None => problem = Some(strings::NO_SUCH_CUE),
                    },
                }
            }
            ui.end_row();
        }
    });
    note(ui, view, words::OPEN_CLOSE_NOTE);

    heading(ui, words::SAVING);
    tick(ui, out, settings.autosave, words::AUTOSAVE, |value| {
        WorkspaceSetting::Autosave { value }
    });
    tick(
        ui,
        out,
        settings.backup_automatically,
        words::BACKUP_AUTO,
        |value| WorkspaceSetting::BackupAutomatically { value },
    );
    tick(
        ui,
        out,
        settings.backup_before_saving,
        words::BACKUP_BEFORE,
        |value| WorkspaceSetting::BackupBeforeSaving { value },
    );
    tick(ui, out, settings.rotate_backups, words::ROTATE, |value| {
        WorkspaceSetting::RotateBackups { value }
    });
    if let Some(problem) = problem {
        view.win.settings.problem = Some(problem.to_owned());
    }
    view.out.append(out);
}

fn seconds(value: &mut f64, max: f64) -> DragValue<'_> {
    DragValue::new(value)
        .range(0.0..=max)
        .speed(0.05)
        .max_decimals(2)
        .suffix(" s")
        .update_while_editing(false)
}
