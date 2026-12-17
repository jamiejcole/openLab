// SPDX-License-Identifier: GPL-3.0-or-later

//! General settings: GO, panic and the list.

use eframe::egui::{DragValue, Grid, Ui};
use openlab_core::{Command, RowSize, WorkspaceSetting};

use crate::strings;
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let settings = &view.doc.store.workspace().settings;
    let mut set = |setting: WorkspaceSetting| {
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    };
    Grid::new("general").num_columns(2).show(ui, |ui| {
        ui.label(strings::SET_MIN_GO);
        let mut value = settings.min_go_interval;
        if ui.add(seconds(&mut value, 10.0)).changed() {
            set(WorkspaceSetting::MinGoInterval { value });
        }
        ui.end_row();
        ui.label(strings::SET_PANIC);
        let mut value = settings.panic_duration;
        if ui.add(seconds(&mut value, 60.0)).changed() {
            set(WorkspaceSetting::PanicDuration { value });
        }
        ui.end_row();
        ui.label(strings::SET_ROWS);
        ui.horizontal(|ui| {
            for value in [RowSize::Small, RowSize::Medium, RowSize::Large] {
                let on = settings.cue_list_row_size == value;
                if ui.radio(on, strings::row_size(value)).clicked() && !on {
                    set(WorkspaceSetting::CueListRowSize { value });
                }
            }
        });
        ui.end_row();
    });
    let mut value = settings.lock_playhead;
    if ui.checkbox(&mut value, strings::SET_LOCK).changed() {
        set(WorkspaceSetting::LockPlayhead { value });
    }
    let mut value = settings.go_needs_key_up;
    if ui.checkbox(&mut value, strings::SET_KEY_UP).changed() {
        set(WorkspaceSetting::GoNeedsKeyUp { value });
    }
}

fn seconds(value: &mut f64, max: f64) -> DragValue<'_> {
    DragValue::new(value)
        .range(0.0..=max)
        .speed(0.05)
        .max_decimals(2)
        .suffix(" s")
        .update_while_editing(false)
}
