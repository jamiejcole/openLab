// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue Templates: what a new cue of each type starts with. A type without a template of its own
//! starts as openLab makes it; customising one makes its template from that, and the fields here
//! edit it. Cues already made are not changed.

use eframe::egui::{Button, ComboBox, Grid, Ui};
use openlab_core::{Command, ContinueMode, Cue, CueColor, CueKind, CueProperty};

use super::{note, set};
use crate::cues;
use crate::strings::{self, settings as words};
use crate::ui::actions;
use crate::ui::window::View;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    note(ui, view, words::TEMPLATES_NOTE);
    let workspace = view.doc.store.workspace();
    let kinds = actions::toolbox(&workspace.settings.toolbox_order);
    let chosen = view.win.settings.template.unwrap_or("audio");
    ui.horizontal_top(|ui| {
        // Two columns, so every type is in sight beside the form.
        Grid::new("template kinds").num_columns(2).show(ui, |ui| {
            for (at, kind) in kinds.iter().enumerate() {
                let custom = workspace.settings.cue_templates.contains_key(*kind);
                let name = if custom {
                    format!("{} *", strings::kind(kind))
                } else {
                    strings::kind(kind).to_owned()
                };
                if ui.selectable_label(*kind == chosen, name).clicked() {
                    view.win.settings.template = Some(kind);
                }
                if at % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        ui.separator();
        ui.vertical(|ui| form(ui, view, chosen));
    });
}

fn form(ui: &mut Ui, view: &mut View<'_>, kind: &'static str) {
    let doc = view.doc;
    let workspace = doc.store.workspace();
    let Some(template) = workspace.settings.cue_templates.get(kind) else {
        ui.label(words::TEMPLATE_BUILT_IN);
        if ui.button(words::CUSTOMISE).clicked() {
            let network = workspace.network_patches.first().map(|p| p.id);
            if let Some(mut cue) = cues::new_cue(kind, workspace, network) {
                cue.number = None;
                cue.triggers.hotkey = None;
                cue.triggers.hotkey_enabled = false;
                set(
                    view,
                    Command::SetCueTemplate {
                        kind: kind.to_owned(),
                        template: Some(Box::new(cue)),
                    },
                );
            }
        }
        return;
    };
    let mut edits = Vec::new();
    Grid::new(("template", kind)).num_columns(2).show(ui, |ui| {
        ui.label(words::T_NAME);
        let state = &mut view.win.settings;
        if let Some(value) = super::text(ui, state, words::T_NAME, &template.name, 200.0) {
            edits.push(CueProperty::Name { value });
        }
        ui.end_row();
        ui.label(words::T_PRE_WAIT);
        if let Some(value) = super::number(
            ui,
            view,
            words::T_PRE_WAIT,
            template.pre_wait,
            0.0..=86_400.0,
            60.0,
        ) {
            edits.push(CueProperty::PreWait { value });
        }
        ui.end_row();
        if let Some(duration) = duration(template) {
            ui.label(words::T_DURATION);
            if let Some(value) =
                super::number(ui, view, words::T_DURATION, duration, 0.0..=86_400.0, 60.0)
            {
                edits.push(CueProperty::Duration { value });
            }
            ui.end_row();
        }
        ui.label(words::T_POST_WAIT);
        if let Some(value) = super::number(
            ui,
            view,
            words::T_POST_WAIT,
            template.post_wait,
            0.0..=86_400.0,
            60.0,
        ) {
            edits.push(CueProperty::PostWait { value });
        }
        ui.end_row();
        ui.label(strings::CONTINUE);
        let mut mode = template.continue_mode;
        ComboBox::from_id_salt(("template continue", kind))
            .selected_text(strings::continue_mode(mode))
            .show_ui(ui, |ui| {
                for value in [
                    ContinueMode::DoNotContinue,
                    ContinueMode::AutoContinue,
                    ContinueMode::AutoFollow,
                ] {
                    ui.selectable_value(&mut mode, value, strings::continue_mode(value));
                }
            });
        if mode != template.continue_mode {
            edits.push(CueProperty::ContinueMode { value: mode });
        }
        ui.end_row();
        ui.label(words::T_COLOUR);
        let mut colour = template.color;
        ComboBox::from_id_salt(("template colour", kind))
            .selected_text(strings::colour(colour))
            .show_ui(ui, |ui| {
                for value in CueColor::ALL {
                    ui.selectable_value(&mut colour, value, strings::colour(value));
                }
            });
        if colour != template.color {
            edits.push(CueProperty::Color { value: colour });
        }
        ui.end_row();
    });
    for (now, name, make) in [
        (
            template.armed,
            words::T_ARMED,
            armed as fn(bool) -> CueProperty,
        ),
        (template.flagged, words::T_FLAGGED, flagged),
        (template.auto_load, words::T_AUTO_LOAD, auto_load),
    ] {
        let mut value = now;
        if ui.checkbox(&mut value, name).changed() {
            edits.push(make(value));
        }
    }
    ui.label(words::T_NOTES);
    let state = &mut view.win.settings;
    if let Some(value) = super::text(ui, state, words::T_NOTES, &template.notes, 300.0) {
        edits.push(CueProperty::Notes {
            value,
            runs: Vec::new(),
        });
    }
    for property in edits {
        set(
            view,
            Command::SetCueTemplateProperty {
                kind: kind.to_owned(),
                property,
            },
        );
    }
    ui.add_space(8.0);
    if ui.add(Button::new(words::TEMPLATE_RESET)).clicked() {
        set(
            view,
            Command::SetCueTemplate {
                kind: kind.to_owned(),
                template: None,
            },
        );
    }
}

fn armed(value: bool) -> CueProperty {
    CueProperty::Armed { value }
}

fn flagged(value: bool) -> CueProperty {
    CueProperty::Flagged { value }
}

fn auto_load(value: bool) -> CueProperty {
    CueProperty::AutoLoad { value }
}

/// The length a template of this type has of its own, if any.
fn duration(cue: &Cue) -> Option<f64> {
    match &cue.kind {
        CueKind::Fade { duration, .. } | CueKind::Wait { duration } => Some(*duration),
        _ => None,
    }
}
