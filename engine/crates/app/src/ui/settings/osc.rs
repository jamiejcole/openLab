// SPDX-License-Identifier: GPL-3.0-or-later

//! OSC Access: whether OSC reaches the workspace, its ports, what a peer may do with and without
//! a passcode, and what the log records of it.

use eframe::egui::{Button, Grid, Ui};
use openlab_core::{Command, OscRights, OscRightsTarget, WorkspaceSetting, is_valid_new_passcode};

use super::{heading, note, set};
use crate::strings::settings as words;
use crate::ui::window::View;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let settings = view.doc.store.workspace().settings.clone();
    let mut on = settings.osc_enabled;
    if ui.checkbox(&mut on, words::OSC_ENABLED).changed() {
        setting(view, WorkspaceSetting::OscEnabled { value: on });
    }
    Grid::new("osc ports").num_columns(2).show(ui, |ui| {
        ui.label(words::OSC_PORT);
        let port = f64::from(settings.osc_port);
        if let Some(value) = super::number(ui, view, words::OSC_PORT, port, 1.0..=65535.0, 70.0) {
            setting(
                view,
                WorkspaceSetting::OscPort {
                    value: value as u16,
                },
            );
            view.win.settings.refresh();
        }
        ui.end_row();
        ui.label(words::OSC_TEXT_PORT);
        let port = f64::from(settings.osc_text_port);
        let name = words::OSC_TEXT_PORT;
        if let Some(value) = super::number(ui, view, name, port, 1.0..=65535.0, 70.0) {
            setting(
                view,
                WorkspaceSetting::OscTextPort {
                    value: value as u16,
                },
            );
        }
        ui.end_row();
    });
    if let Some(state) = &view.win.settings.osc_state {
        let text = words::osc_state(state.port, state.open, state.error.as_deref());
        note(ui, view, &text);
    }

    heading(ui, words::OSC_ACCESS);
    let access = &settings.osc_access;
    let mut remove = None;
    Grid::new("passcodes")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            ui.label(words::PASSCODE);
            for right in [words::RIGHT_VIEW, words::RIGHT_EDIT, words::RIGHT_CONTROL] {
                ui.label(right);
            }
            ui.end_row();
            ui.label(words::NO_PASSCODE);
            rights(
                ui,
                view,
                OscRightsTarget::NoPasscode,
                access.no_passcode,
                "none",
            );
            ui.end_row();
            for row in &access.passcodes {
                ui.monospace(&row.passcode);
                let target = OscRightsTarget::Passcode {
                    passcode: row.passcode.clone(),
                };
                rights(ui, view, target, row.rights, &row.passcode);
                if ui.button(words::REMOVE).clicked() {
                    remove = Some(row.passcode.clone());
                }
                ui.end_row();
            }
        });
    if let Some(passcode) = remove {
        set(view, Command::RemoveOscPasscode { passcode });
    }
    ui.horizontal(|ui| {
        let edit = eframe::egui::TextEdit::singleline(&mut view.win.settings.new_passcode)
            .desired_width(90.0)
            .hint_text(words::NEW_PASSCODE);
        let response = ui.add(edit);
        super::named(
            &response,
            words::NEW_PASSCODE,
            &view.win.settings.new_passcode,
        );
        let passcode = view.win.settings.new_passcode.trim().to_owned();
        let fits = is_valid_new_passcode(&passcode) && access.entry(&passcode).is_none();
        if ui
            .add_enabled(fits, Button::new(words::ADD_PASSCODE))
            .clicked()
        {
            let index = access.passcodes.len();
            let rights = OscRights::ALL;
            set(
                view,
                Command::AddOscPasscode {
                    index,
                    passcode,
                    rights,
                },
            );
            view.win.settings.new_passcode.clear();
        }
    });
    note(ui, view, words::PASSCODE_NOTE);

    heading(ui, words::OSC_LOG);
    let mut value = settings.log_osc_in;
    if ui.checkbox(&mut value, words::LOG_OSC_IN).changed() {
        setting(view, WorkspaceSetting::LogOscIn { value });
    }
    let mut value = settings.log_osc_out;
    if ui.checkbox(&mut value, words::LOG_OSC_OUT).changed() {
        setting(view, WorkspaceSetting::LogOscOut { value });
    }
}

fn setting(view: &mut View<'_>, setting: WorkspaceSetting) {
    set(view, Command::SetWorkspaceSetting { setting });
}

/// The three boxes of a row. Edit and Control need View: ticking one ticks View, unticking View
/// unticks them.
fn rights(ui: &mut Ui, view: &mut View<'_>, target: OscRightsTarget, now: OscRights, row: &str) {
    let mut new = now;
    let names = [words::RIGHT_VIEW, words::RIGHT_EDIT, words::RIGHT_CONTROL];
    for (i, name) in names.into_iter().enumerate() {
        let mut on = match i {
            0 => now.view,
            1 => now.edit,
            _ => now.control,
        };
        let response = ui.checkbox(&mut on, "");
        response.widget_info(|| {
            eframe::egui::WidgetInfo::selected(
                eframe::egui::Role::CheckBox,
                true,
                on,
                format!("{name} {row}"),
            )
        });
        if response.changed() {
            match i {
                0 => {
                    new.view = on;
                    if !on {
                        new.edit = false;
                        new.control = false;
                    }
                }
                1 => {
                    new.edit = on;
                    new.view |= on;
                }
                _ => {
                    new.control = on;
                    new.view |= on;
                }
            }
        }
    }
    if new != now {
        set(
            view,
            Command::SetOscRights {
                target,
                rights: new,
            },
        );
    }
}
