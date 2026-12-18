// SPDX-License-Identifier: GPL-3.0-or-later

//! The patch editor: a patch's cue outputs (how many and their names), its routing (the main
//! level; each cue output's level, mute, polarity and meter; the level it reaches each device
//! output at) and its device outputs (level, mute and solo). Every value is the engine's; an
//! edit goes to it, which puts a level within the workspace's limits.

use eframe::egui::{self, Grid, RichText, ScrollArea, Sense, Ui, vec2};
use openlab_core::{
    Command, MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS, OutputPatch, PatchId, PatchProperty, SILENCE_DB,
};

use super::{note, set};
use crate::strings::settings as words;
use crate::ui::theme::Look;
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::View;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Routing,
    CueOutputs,
    DeviceOutputs,
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let Some(id) = view.win.settings.patch else {
        return;
    };
    let doc = view.doc;
    let Some(patch) = doc.store.workspace().patches.iter().find(|p| p.id == id) else {
        view.win.settings.patch = None;
        return;
    };
    let mut open = true;
    let title = words::patch_editor_title(&patch.name);
    let which = Which::part(Tool::PatchEditor, id.0.as_u128());
    tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        ui.label(RichText::new(&patch.name).strong());
        ui.horizontal(|ui| {
            for (tab, name) in [
                (Tab::Routing, words::TAB_ROUTING),
                (Tab::CueOutputs, words::TAB_CUE_OUTPUTS),
                (Tab::DeviceOutputs, words::TAB_DEVICE_OUTPUTS),
            ] {
                let on = view.win.settings.patch_tab == tab;
                if ui.selectable_label(on, name).clicked() {
                    view.win.settings.patch_tab = tab;
                }
            }
        });
        ui.separator();
        ScrollArea::both()
            .auto_shrink(false)
            .show(ui, |ui| match view.win.settings.patch_tab {
                Tab::Routing => routing(ui, view, patch),
                Tab::CueOutputs => cue_outputs(ui, view, patch),
                Tab::DeviceOutputs => device_outputs(ui, view, patch),
            });
    });
    if !open {
        view.win.settings.patch = None;
    }
}

fn put(view: &mut View<'_>, id: PatchId, property: PatchProperty) {
    set(view, Command::SetPatchProperty { id, property });
}

/// How many device outputs the matrix shows: the device's, else as many as the patch has.
fn device_outputs_count(view: &View<'_>, patch: &OutputPatch) -> u32 {
    let mapping = mapping(view, patch.id);
    let devices = view.win.settings.devices.as_deref().unwrap_or_default();
    let device = mapping.as_ref().and_then(|m| {
        if m.system {
            devices.iter().find(|d| d.is_default)
        } else {
            devices.iter().find(|d| d.name == m.device)
        }
    });
    let from_device = device.map(|d| d.output_channels);
    let from_patch = patch.outputs.len() as u32;
    let listed = patch
        .crosspoints
        .iter()
        .map(|c| c.device_output + 1)
        .max()
        .unwrap_or(0);
    from_device
        .unwrap_or(from_patch.max(listed))
        .clamp(1, MAX_DEVICE_OUTPUTS)
}

fn mapping(view: &View<'_>, patch: PatchId) -> Option<openlab_core::PatchMapping> {
    view.win
        .settings
        .mappings
        .as_ref()?
        .iter()
        .find(|e| e.patch == patch)?
        .mapping
        .clone()
}

fn level_range(view: &View<'_>) -> std::ops::RangeInclusive<f64> {
    let settings = &view.doc.store.workspace().settings;
    SILENCE_DB.min(settings.output_min_db)..=settings.output_max_db
}

fn routing(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let id = patch.id;
    let columns = device_outputs_count(view, patch);
    let mapped = mapping(view, id).map(|m| m.channels).unwrap_or_default();
    let peaks = view
        .doc
        .store
        .meters
        .outputs
        .iter()
        .find(|m| m.patch == id)
        .map(|m| m.cue_outputs.clone())
        .unwrap_or_default();
    let range = level_range(view);
    ui.horizontal(|ui| {
        ui.label(words::MAIN_LEVEL);
        let name = words::MAIN_LEVEL;
        if let Some(value) = super::number(ui, view, name, patch.master_db, range.clone(), 50.0) {
            put(view, id, PatchProperty::MasterDb { value });
        }
    });
    Grid::new(("matrix", id.0))
        .num_columns(5 + columns as usize)
        .striped(true)
        .show(ui, |ui| {
            ui.label(words::COL_CUE_OUTPUT);
            ui.label(words::COL_LEVEL);
            ui.label("");
            ui.label(words::MUTE);
            ui.label(words::INVERT);
            for d in 0..columns {
                ui.label(RichText::new((d + 1).to_string()).small());
            }
            ui.end_row();
            for (o, output) in patch.outputs.iter().enumerate() {
                let title = if output.name.is_empty() {
                    (o + 1).to_string()
                } else {
                    format!("{} {}", o + 1, output.name)
                };
                ui.label(title);
                let name = words::output_level(o);
                if let Some(value) =
                    super::number(ui, view, &name, output.level_db, range.clone(), 50.0)
                {
                    put(view, id, PatchProperty::OutputLevel { output: o, value });
                }
                meter(ui, view.look, peaks.get(o).copied());
                let mut mute = output.mute;
                if ui.checkbox(&mut mute, "").changed() {
                    put(
                        view,
                        id,
                        PatchProperty::OutputMute {
                            output: o,
                            value: mute,
                        },
                    );
                }
                let mut inverted = output.polarity_inverted;
                if ui.checkbox(&mut inverted, "").changed() {
                    put(
                        view,
                        id,
                        PatchProperty::OutputPolarity {
                            output: o,
                            value: inverted,
                        },
                    );
                }
                for d in 0..columns {
                    crosspoint(ui, view, patch, &mapped, o as u32, d);
                }
                ui.end_row();
            }
        });
    note(ui, view, words::MATRIX_NOTE);
}

/// One box of the matrix: the level cue output `o` reaches device output `d` at, or `-` when it
/// does not. Typing `-` or nothing takes it off.
fn crosspoint(
    ui: &mut Ui,
    view: &mut View<'_>,
    patch: &OutputPatch,
    mapped: &[u32],
    o: u32,
    d: u32,
) {
    let listed = patch.crosspoint(o, d);
    let level = match listed {
        Some(db) if db <= SILENCE_DB => None,
        Some(db) => Some(db),
        None => (mapped.get(o as usize) == Some(&d)).then_some(0.0),
    };
    let shown = level.map_or_else(|| "-".to_owned(), super::trim);
    let name = words::crosspoint(o, d);
    let Some(typed) = super::text(ui, &mut view.win.settings, &name, &shown, 34.0) else {
        return;
    };
    let typed = typed.trim();
    let value = if typed.is_empty() || typed == "-" {
        Some(SILENCE_DB)
    } else {
        match typed.parse::<f64>() {
            Ok(db) if db.is_finite() && level_range(view).contains(&db) => Some(db),
            _ => {
                let range = level_range(view);
                view.win.settings.problem = Some(words::out_of_range(*range.start(), *range.end()));
                return;
            }
        }
    };
    put(
        view,
        patch.id,
        PatchProperty::Crosspoint {
            output: o,
            device_output: d,
            value,
        },
    );
}

fn cue_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let id = patch.id;
    ui.horizontal(|ui| {
        ui.label(words::OUTPUT_COUNT);
        let count = patch.outputs.len() as f64;
        let max = f64::from(MAX_CUE_OUTPUTS);
        if let Some(value) = super::number(ui, view, words::OUTPUT_COUNT, count, 1.0..=max, 40.0) {
            put(
                view,
                id,
                PatchProperty::ChannelCount {
                    value: value as usize,
                },
            );
            view.win.settings.refresh();
        }
    });
    Grid::new(("names", id.0)).num_columns(2).show(ui, |ui| {
        for (o, output) in patch.outputs.iter().enumerate() {
            ui.label(words::cue_output(o));
            let name = words::output_name(o);
            if let Some(value) = super::text(ui, &mut view.win.settings, &name, &output.name, 160.0)
            {
                put(
                    view,
                    id,
                    PatchProperty::OutputName {
                        output: o,
                        value: value.trim().to_owned(),
                    },
                );
            }
            ui.end_row();
        }
    });
    note(ui, view, words::CUE_OUTPUTS_NOTE);
}

fn device_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let id = patch.id;
    let columns = device_outputs_count(view, patch);
    let range = level_range(view);
    Grid::new(("device outputs", id.0))
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            ui.label(words::COL_DEVICE_OUTPUT);
            ui.label(words::COL_LEVEL);
            ui.label(words::MUTE);
            ui.label(words::SOLO);
            ui.end_row();
            for d in 0..columns {
                let now = patch.device_output(d);
                ui.label(words::device_output(d));
                let name = words::device_output_level(d);
                if let Some(value) =
                    super::number(ui, view, &name, now.level_db, range.clone(), 50.0)
                {
                    put(
                        view,
                        id,
                        PatchProperty::DeviceOutputLevel {
                            device_output: d,
                            value,
                        },
                    );
                }
                let mut mute = now.mute;
                if ui.checkbox(&mut mute, "").changed() {
                    put(
                        view,
                        id,
                        PatchProperty::DeviceOutputMute {
                            device_output: d,
                            value: mute,
                        },
                    );
                }
                let mut solo = now.solo;
                if ui.checkbox(&mut solo, "").changed() {
                    put(
                        view,
                        id,
                        PatchProperty::DeviceOutputSolo {
                            device_output: d,
                            value: solo,
                        },
                    );
                }
                ui.end_row();
            }
        });
}

/// A level meter: a bar for a linear peak, from -60 dB to full scale. Nothing is drawn while no
/// sound goes through it.
pub fn meter(ui: &mut Ui, look: Look, peak: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(60.0, 10.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, look.well);
    let Some(peak) = peak.filter(|p| p.is_finite() && *p > 0.0) else {
        return;
    };
    let db = 20.0 * peak.log10();
    let part = crate::ui::matrix::meter_fill(db);
    let colour = crate::ui::matrix::meter_colour(&look, db);
    let mut bar = rect;
    bar.set_width(rect.width() * part);
    painter.rect_filled(bar, 2.0, colour);
}
