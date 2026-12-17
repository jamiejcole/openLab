// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio Outputs: the workspace's volume limits and the output patches, each with the device it plays on on this computer and an editor of its
//! routing.

use eframe::egui::{Button, ComboBox, Grid, Ui};
use openlab_core::protocol::{DeviceEntry, Request, WireResolution};
use openlab_core::{
    Command, OutputPatch, PatchId, PatchMapping, PatchOutput, PatchProperty, WorkspaceSetting,
};

use super::{heading, note, set, tell};
use crate::strings::settings as words;
use crate::ui::window::View;

/// Where a patch plays, as the device menu offers it.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Nothing,
    System,
    Device(String),
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let workspace = view.doc.store.workspace();
    let settings = &workspace.settings;
    heading(ui, words::LIMITS);
    Grid::new("limits").num_columns(2).show(ui, |ui| {
        ui.label(words::LIMIT_MAX);
        let max = settings.output_max_db;
        if let Some(value) = super::number(ui, view, words::LIMIT_MAX, max, -30.0..=12.0, 60.0) {
            setting(view, WorkspaceSetting::OutputMaxDb { value });
        }
        ui.end_row();
        ui.label(words::LIMIT_MIN);
        let min = settings.output_min_db;
        if let Some(value) = super::number(ui, view, words::LIMIT_MIN, min, -180.0..=-40.0, 60.0) {
            setting(view, WorkspaceSetting::OutputMinDb { value });
        }
        ui.end_row();
    });
    note(ui, view, words::LIMITS_NOTE);

    heading(ui, words::PATCHES);
    note(ui, view, words::PATCHES_NOTE);
    let patches = workspace.patches.clone();
    let mut remove = None;
    Grid::new("patches")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            ui.label(words::COL_NAME);
            ui.label(words::COL_DEVICE);
            ui.label(words::COL_OUTPUTS);
            ui.end_row();
            for (at, patch) in patches.iter().enumerate() {
                let name = words::row_field(words::COL_NAME, at);
                let state = &mut view.win.settings;
                if let Some(value) = super::text(ui, state, &name, &patch.name, 130.0) {
                    let property = PatchProperty::Name { value };
                    set(
                        view,
                        Command::SetPatchProperty {
                            id: patch.id,
                            property,
                        },
                    );
                }
                device(ui, view, at, patch);
                ui.label(patch.outputs.len().to_string());
                ui.horizontal(|ui| {
                    if ui.button(words::EDIT).clicked() {
                        view.win.settings.patch = Some(patch.id);
                        super::mappings(view);
                    }
                    if ui
                        .add_enabled(patches.len() > 1, Button::new(words::REMOVE))
                        .clicked()
                    {
                        remove = Some(patch.id);
                    }
                });
                ui.end_row();
                if let Some(problem) = problem(view, patch.id) {
                    ui.label("");
                    ui.colored_label(view.look.orange, problem);
                    ui.end_row();
                }
            }
        });
    if let Some(id) = remove {
        set(
            view,
            Command::RemovePatch {
                id,
                even_if_used: false,
            },
        );
        view.win.settings.refresh();
    }
    if ui.button(words::NEW_PATCH).clicked() {
        let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
        let patch = new_patch(words::free_name(words::PATCH_NAME, &names));
        set(
            view,
            Command::AddPatch {
                index: patches.len(),
                patch,
            },
        );
        view.win.settings.refresh();
    }
}

fn setting(view: &mut View<'_>, setting: WorkspaceSetting) {
    set(view, Command::SetWorkspaceSetting { setting });
}

/// A stereo patch at 0 dB, as a new workspace's.
pub fn new_patch(name: String) -> OutputPatch {
    let output = PatchOutput {
        name: String::new(),
        level_db: 0.0,
        mute: false,
        polarity_inverted: false,
    };
    OutputPatch {
        id: PatchId(uuid::Uuid::new_v4()),
        name,
        master_db: 0.0,
        outputs: vec![output.clone(), output],
        crosspoints: Vec::new(),
        device_outputs: Vec::new(),
    }
}

fn device(ui: &mut Ui, view: &mut View<'_>, at: usize, patch: &OutputPatch) {
    let devices = view.win.settings.devices.clone().unwrap_or_default();
    let mapping = view
        .win
        .settings
        .mappings
        .as_ref()
        .and_then(|m| m.iter().find(|e| e.patch == patch.id))
        .and_then(|e| e.mapping.clone());
    let now = match &mapping {
        None => Choice::Nothing,
        Some(m) if m.system => Choice::System,
        Some(m) if m.device.is_empty() => Choice::Nothing,
        Some(m) => Choice::Device(m.device.clone()),
    };
    let mut chosen = now.clone();
    ComboBox::from_id_salt(("patch device", at))
        .selected_text(choice_text(&now))
        .width(200.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen, Choice::Nothing, words::NO_DEVICE);
            ui.selectable_value(&mut chosen, Choice::System, words::SYSTEM_OUTPUT);
            for device in &devices {
                let choice = Choice::Device(device.name.clone());
                ui.selectable_value(&mut chosen, choice, &device.name);
            }
        });
    if chosen != now {
        let mapping = mapping_for(&chosen, patch, &devices);
        tell(
            view,
            Request::SetPatchMapping {
                patch: patch.id,
                mapping,
            },
        );
    }
}

fn choice_text(choice: &Choice) -> &str {
    match choice {
        Choice::Nothing => words::NO_DEVICE,
        Choice::System => words::SYSTEM_OUTPUT,
        Choice::Device(name) => name,
    }
}

/// The patch's outputs on the device's first channels, as many as both have.
fn mapping_for(
    choice: &Choice,
    patch: &OutputPatch,
    devices: &[DeviceEntry],
) -> Option<PatchMapping> {
    let count = |channels: u32| {
        let n = (patch.outputs.len() as u32).min(channels).max(1);
        (0..n).collect::<Vec<u32>>()
    };
    match choice {
        Choice::Nothing => None,
        Choice::System => {
            let channels = devices
                .iter()
                .find(|d| d.is_default)
                .map_or(2, |d| d.output_channels);
            Some(PatchMapping::system_output(count(channels)))
        }
        Choice::Device(name) => {
            let channels = devices
                .iter()
                .find(|d| d.name == *name)
                .map_or(2, |d| d.output_channels);
            Some(PatchMapping {
                device: name.clone(),
                channels: count(channels),
                system: false,
            })
        }
    }
}

/// Why the patch cannot play now, or nothing.
fn problem(view: &View<'_>, patch: PatchId) -> Option<String> {
    let entry = view
        .win
        .settings
        .mappings
        .as_ref()?
        .iter()
        .find(|e| e.patch == patch)?;
    match entry.resolution.as_ref()? {
        WireResolution::Mapped { .. } => None,
        other => Some(words::resolution(other)),
    }
}
