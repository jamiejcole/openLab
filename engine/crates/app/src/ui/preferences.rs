// SPDX-License-Identifier: GPL-3.0-or-later

//! Preferences of this computer, for every workspace: how long a workspace is left alone before
//! it is autosaved, how much the show log records, how close repeated OSC messages are dropped,
//! the device whose clock the show runs on and each output device's buffer size. The engine keeps
//! them in its machine settings; what is shown is what it answered.

use eframe::egui::{self, ComboBox, Grid, Ui};
use openlab_core::protocol::{Request, ResultData};

use super::settings::{self, Machine};
use super::tool_window::{self, Tool, Which};
use super::window::View;
use crate::strings::settings as words;

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings.preferences_open {
        view.win.settings.machine = None;
        return;
    }
    if view.win.settings.machine.is_none() {
        view.win.settings.machine = Some(Machine::default());
        ask(view);
    }
    let mut open = true;
    let which = Which::of(Tool::Preferences);
    tool_window::show(
        ctx,
        view,
        which,
        words::PREFERENCES,
        &mut open,
        |ui, view| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| contents(ui, view));
        },
    );
    view.win.settings.preferences_open = open;
}

fn ask(view: &mut View<'_>) {
    settings::ask(view, Request::Preferences, store);
    settings::devices(view);
}

fn store(state: &mut settings::State, data: ResultData) {
    if let ResultData::Preferences {
        autosave_interval,
        log_level,
        duplicate_osc_ms,
    } = data
        && let Some(machine) = state.machine.as_mut()
    {
        machine.values = Some((autosave_interval, log_level, duplicate_osc_ms));
    }
}

fn contents(ui: &mut Ui, view: &mut View<'_>) {
    if let Some(problem) = &view.win.settings.problem {
        ui.colored_label(view.look.red, problem);
    }
    let values = view.win.settings.machine.as_ref().and_then(|m| m.values);
    settings::heading(ui, words::PREFS_GENERAL);
    match values {
        None => {
            ui.label(words::ASKING);
        }
        Some((autosave, log_level, duplicate)) => {
            let mut change = (None, None, None);
            Grid::new("preferences").num_columns(2).show(ui, |ui| {
                ui.label(words::AUTOSAVE_AFTER);
                let now = f64::from(autosave);
                let name = words::AUTOSAVE_AFTER;
                if let Some(v) = settings::number(ui, view, name, now, 5.0..=600.0, 60.0) {
                    change.0 = Some(v as u32);
                }
                ui.end_row();
                ui.label(words::LOG_LEVEL);
                let mut level = log_level;
                ComboBox::from_id_salt("log level")
                    .selected_text(words::log_level(level))
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for value in 0..=3 {
                            ui.selectable_value(&mut level, value, words::log_level(value));
                        }
                    });
                if level != log_level {
                    change.1 = Some(level);
                }
                ui.end_row();
                ui.label(words::DUPLICATE_OSC);
                let now = f64::from(duplicate);
                let name = words::DUPLICATE_OSC;
                if let Some(v) = settings::number(ui, view, name, now, 0.0..=1000.0, 60.0) {
                    change.2 = Some(v as u32);
                }
                ui.end_row();
            });
            settings::note(ui, view, words::AUTOSAVE_NOTE);
            if change != (None, None, None) {
                let request = Request::SetPreferences {
                    autosave_interval: change.0,
                    log_level: change.1,
                    duplicate_osc_ms: change.2,
                };
                settings::ask(view, request, store);
            }
        }
    }

    settings::heading(ui, words::PREFS_AUDIO);
    let Some(devices) = view.win.settings.devices.clone() else {
        ui.label(words::ASKING);
        return;
    };
    if devices.is_empty() {
        ui.label(words::NO_OUTPUT_DEVICES);
        return;
    }
    let primary = devices.iter().find(|d| d.primary).map(|d| d.name.clone());
    let mut chosen = primary.clone();
    ui.horizontal(|ui| {
        ui.label(words::CLOCK_DEVICE);
        ComboBox::from_id_salt("clock device")
            .selected_text(primary.as_deref().unwrap_or(words::SYSTEM_DEFAULT))
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut chosen, None, words::SYSTEM_DEFAULT);
                for device in &devices {
                    ui.selectable_value(&mut chosen, Some(device.name.clone()), &device.name);
                }
            });
    });
    settings::note(ui, view, words::CLOCK_NOTE);
    if chosen != primary {
        settings::tell(view, Request::SetOutputDevice { device: chosen });
        view.win.settings.problem = Some(words::RESTART_FOR_CLOCK.to_owned());
    }
    Grid::new("buffers")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            ui.label(words::COL_DEVICE);
            ui.label(words::COL_OUTPUTS);
            ui.label(words::BUFFER);
            ui.end_row();
            for device in &devices {
                ui.label(&device.name);
                ui.label(device.output_channels.to_string());
                let name = words::buffer_of(&device.name);
                let now = f64::from(device.buffer_frames);
                if let Some(v) = settings::number(ui, view, &name, now, 16.0..=1024.0, 60.0) {
                    settings::tell(
                        view,
                        Request::SetBufferSize {
                            device: device.name.clone(),
                            frames: v as u32,
                        },
                    );
                    settings::devices(view);
                }
                ui.end_row();
            }
        });
    settings::note(ui, view, words::BUFFER_NOTE);
}
