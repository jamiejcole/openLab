// SPDX-License-Identifier: GPL-3.0-or-later

//! OSC Controls: an OSC address of the operator's own for each workspace action, typed or taken
//! from the next message that arrives (Capture). The engine checks the address and refuses one
//! another action has; the refusal is said and the old address stays.

use eframe::egui::{Button, Grid, Ui};
use openlab_core::{Command, OscControlAction, WorkspaceSetting, osc_address_problem};

use super::{note, set};
use crate::strings::settings as words;
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    take_captured(view);
    note(ui, view, words::OSC_CONTROLS_INTRO);
    let controls = view.doc.store.workspace().settings.osc_controls.clone();
    Grid::new("osc controls")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            for action in OscControlAction::ALL {
                ui.label(action.words());
                let shown = controls.get(action).unwrap_or_default();
                let waiting = view.win.settings.osc_capture == Some(action);
                if waiting {
                    ui.label(words::WAITING_OSC);
                } else if let Some(typed) =
                    super::text(ui, &mut view.win.settings, action.words(), shown, 220.0)
                {
                    let address = typed.trim();
                    if address.is_empty() {
                        put(view, action, None);
                    } else if let Some(problem) = osc_address_problem(address) {
                        view.win.settings.problem = Some(words::osc_address(problem));
                    } else {
                        put(view, action, Some(address.to_owned()));
                    }
                }
                let capture = Button::selectable(waiting, words::CAPTURE);
                if ui.add(capture).clicked() {
                    view.win.settings.osc_capture = (!waiting).then_some(action);
                    view.out.push(Do::OscCapture(!waiting));
                }
                if ui
                    .add_enabled(!shown.is_empty(), Button::new(words::CLEAR))
                    .clicked()
                {
                    put(view, action, None);
                }
                ui.end_row();
            }
        });
    let access = &view.doc.store.workspace().settings;
    if !access.osc_enabled {
        note(ui, view, words::OSC_OFF);
    }
}

fn put(view: &mut View<'_>, action: OscControlAction, address: Option<String>) {
    let setting = WorkspaceSetting::OscControl { action, address };
    set(view, Command::SetWorkspaceSetting { setting });
}

/// The address the engine caught for the action waiting for one.
fn take_captured(view: &mut View<'_>) {
    let Some(action) = view.win.settings.osc_capture else {
        return;
    };
    if let Some(address) = view.doc.store.osc_captured.clone() {
        view.win.settings.osc_capture = None;
        view.out.push(Do::OscCapture(false));
        put(view, action, Some(address));
    }
}
