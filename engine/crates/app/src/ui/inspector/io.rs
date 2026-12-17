// SPDX-License-Identifier: GPL-3.0-or-later

//! I/O: the file a cue plays and the patch it plays to.

use eframe::egui::{ComboBox, Ui};
use openlab_core::{CueKind, CueProperty};

use super::{Chosen, basics, label};
use crate::ui::window::View;
use crate::{cues, strings};

const LABELS: f32 = 90.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let CueKind::Audio { patch, .. } = &cue.kind else {
        return;
    };
    let store = &view.doc.store;
    ui.horizontal(|ui| basics::file(ui, view, chosen, LABELS));
    if let Some(format) = store
        .durations
        .get(&cue.id)
        .and_then(|d| d.audio_file.as_ref())
    {
        ui.horizontal(|ui| {
            label(ui, LABELS, strings::FORMAT);
            ui.label(strings::sound_format(
                &format.codec,
                format.channels,
                format.sample_rate,
            ));
        });
    }
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);
    let patches = &store.workspace().patches;
    let now = patches.iter().find(|p| p.id == *patch);
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::OUTPUT_PATCH);
        let mut chosen = *patch;
        ComboBox::from_id_salt("patch")
            .width(260.0)
            .selected_text(now.map_or(strings::PATCH_GONE, |p| p.name.as_str()))
            .show_ui(ui, |ui| {
                for p in patches {
                    ui.selectable_value(&mut chosen, p.id, &p.name);
                }
            });
        if chosen != *patch
            && let Ok(value) = serde_json::to_value(chosen)
        {
            view.edit(cues::set(
                cue.id,
                CueProperty::KindFields {
                    value: serde_json::Map::from_iter([("patch".to_owned(), value)]),
                },
            ));
        }
    });
    if let Some(patch) = now {
        ui.horizontal(|ui| {
            label(ui, LABELS, "");
            ui.label(strings::patch_outputs(patch.outputs.len()));
        });
    }
}
