// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI Outputs: the named destinations MIDI cues send to, each one output device of this
//! computer. A patch whose device is not connected keeps its saved device name and says so; a
//! patch a MIDI cue sends through is not removed.

use eframe::egui::{ComboBox, Grid, RichText, Ui, WidgetInfo};
use openlab_core::{Command, CueKind, MidiPatch, MidiPatchId, MidiPatchProperty};

use super::{note, set};
use crate::cues;
use crate::strings::settings as words;
use crate::ui::midi;
use crate::ui::window::View;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    midi::ask_devices(view);
    note(ui, view, words::MIDI_NOTE);
    let patches = view.doc.store.workspace().midi_patches.clone();
    let outputs = view
        .doc
        .store
        .midi_devices
        .as_ref()
        .map(|d| d.outputs.clone());
    if ui.button(words::NEW_MIDI_PATCH).clicked() {
        add(view, &patches, outputs.as_deref().unwrap_or_default());
    }
    if outputs.as_ref().is_some_and(Vec::is_empty) {
        note(ui, view, words::MIDI_NO_OUTPUTS);
    }
    let mut remove = None;
    let mut mv = None;
    Grid::new("midi patches")
        .num_columns(5)
        .striped(true)
        .show(ui, |ui| {
            for title in [words::COL_NAME, words::COL_OUTPUT_DEVICE] {
                ui.label(title);
            }
            ui.end_row();
            for (at, patch) in patches.iter().enumerate() {
                row(ui, view, at, patch, outputs.as_deref());
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(at > 0, eframe::egui::Button::new(words::MOVE_UP))
                        .clicked()
                    {
                        mv = Some((patch.id, at - 1));
                    }
                    if ui
                        .add_enabled(
                            at + 1 < patches.len(),
                            eframe::egui::Button::new(words::MOVE_DOWN),
                        )
                        .clicked()
                    {
                        mv = Some((patch.id, at + 1));
                    }
                });
                if ui.button(words::REMOVE).clicked() {
                    remove = Some(patch.id);
                }
                ui.end_row();
            }
        });
    if let Some((id, index)) = mv {
        set(view, Command::MoveMidiPatch { id, index });
    }
    if let Some(id) = remove {
        remove_patch(view, id);
    }
}

/// A new patch on the first output no patch sends to yet (all taken: the first), named after it.
fn add(view: &mut View<'_>, patches: &[MidiPatch], outputs: &[String]) {
    let device = new_device(outputs, patches);
    let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
    let base = device
        .clone()
        .unwrap_or_else(|| format!("{} {}", words::MIDI_PATCH_NAME, patches.len() + 1));
    let patch = MidiPatch {
        id: MidiPatchId(uuid::Uuid::new_v4()),
        name: words::distinct(&base, &names),
        device,
    };
    let index = patches.len();
    set(view, Command::AddMidiPatch { index, patch });
}

fn new_device(outputs: &[String], patches: &[MidiPatch]) -> Option<String> {
    outputs
        .iter()
        .find(|o| !patches.iter().any(|p| p.device.as_ref() == Some(o)))
        .or(outputs.first())
        .cloned()
}

/// A patch a MIDI cue sends through is kept, and the operator told which cue to move.
fn remove_patch(view: &mut View<'_>, id: MidiPatchId) {
    let store = &view.doc.store;
    let used = store
        .workspace()
        .cues()
        .find(|c| matches!(&c.kind, CueKind::Midi { patch: Some(p), .. } if *p == id));
    if let Some(cue) = used {
        let name = store
            .workspace()
            .midi_patches
            .iter()
            .find(|p| p.id == id)
            .map_or("", |p| p.name.as_str());
        let name = if name.is_empty() {
            words::MIDI_UNTITLED
        } else {
            name
        };
        let title = cues::title(store, cue);
        view.win
            .settings
            .say(words::midi_patch_in_use(name, &title));
        return;
    }
    set(
        view,
        Command::RemoveMidiPatch {
            id,
            even_if_used: false,
        },
    );
}

fn row(ui: &mut Ui, view: &mut View<'_>, at: usize, patch: &MidiPatch, outputs: Option<&[String]>) {
    let id = patch.id;
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        ui,
        state,
        &words::row_field(words::COL_NAME, at),
        &patch.name,
        160.0,
    ) {
        set(
            view,
            Command::SetMidiPatchProperty {
                id,
                property: MidiPatchProperty::Name { value },
            },
        );
    }
    let missing = patch
        .device
        .as_ref()
        .filter(|d| outputs.is_some_and(|o| !o.contains(d)));
    let shown = match (&patch.device, missing) {
        (None, _) => words::MIDI_NO_DEVICE.to_owned(),
        (Some(d), Some(_)) => words::midi_not_connected(d),
        (Some(d), None) => d.clone(),
    };
    let name = words::row_field(words::COL_OUTPUT_DEVICE, at);
    let mut chosen = None;
    let response = ComboBox::from_id_salt(("midi device", at))
        .selected_text(&shown)
        .width(220.0)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(patch.device.is_none(), words::MIDI_NO_DEVICE)
                .clicked()
            {
                chosen = Some(None);
            }
            if let Some(kept) = missing {
                ui.label(words::midi_not_connected(kept));
            }
            for output in outputs.unwrap_or_default() {
                let on = patch.device.as_ref() == Some(output);
                if ui.selectable_label(on, output).clicked() && !on {
                    chosen = Some(Some(output.clone()));
                }
            }
        })
        .response;
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(eframe::egui::Role::ComboBox, true, &name);
        info.current_text_value = Some(shown.clone());
        info
    });
    if let Some(value) = chosen.filter(|v| *v != patch.device) {
        set(
            view,
            Command::SetMidiPatchProperty {
                id,
                property: MidiPatchProperty::Device { value },
            },
        );
    }
    if missing.is_some() {
        ui.label(RichText::new(words::MIDI_BROKEN).color(view.look.red))
            .on_hover_text(words::midi_device_missing(
                patch.device.as_deref().unwrap_or(""),
            ));
    } else {
        ui.label("");
    }
}
