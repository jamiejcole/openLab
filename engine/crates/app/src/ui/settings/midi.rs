// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI Outputs: the named destinations MIDI cues send to, each one output device of this
//! computer. A patch whose device is not connected keeps its saved device name and says so; a
//! patch a MIDI cue sends through is not removed.

use crate::ui::theme::semibold;
use eframe::egui::{Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_core::{Command, CueKind, MidiPatch, MidiPatchId, MidiPatchProperty};

use super::{Form, set};
use crate::cues;
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons::{self, Icon};
use crate::ui::midi;
use crate::ui::window::View;

/// The page's measures: the gap between its parts and in its top line, the list's inset, its
/// rows' gap and columns, and where the note wraps.
const STACK_GAP: f32 = 12.0;
const LIST_INSET: f32 = 8.0;
const ROW_GAP: f32 = 6.0;
const COLUMN_GAP: f32 = 6.0;
const GRIP: f32 = 14.0;
const NAME: f32 = 150.0;
const DEVICE: f32 = 220.0;
const MARK: f32 = 16.0;
const REMOVE: f32 = 20.0;
const NOTE_WIDTH: f32 = 320.0;
const HEADER_FONT: f32 = 12.0;
/// The list is never shorter than this.
const LIST_LEAST: f32 = 200.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    midi::ask_devices(view);
    let look = view.look;
    let patches = view.doc.store.workspace().midi_patches.clone();
    let outputs = view
        .doc
        .store
        .midi_devices
        .as_ref()
        .map(|d| d.outputs.clone());
    // A refusal is about the patches as they were: one changed since (an undo, a rename) makes it
    // stale.
    if view.win.settings.midi_shown != patches {
        view.win.settings.midi_shown.clone_from(&patches);
        view.win.settings.edited();
    }
    let width = ui.available_width();
    let page = ui.max_rect();
    let mut form = Form::new(ui);

    // Add Patch, and the note beside it.
    let add_button = Button::new(words::NEW_MIDI_PATCH);
    let add_size = add_button.fitting(ui);
    let note_h = super::text_height(
        ui,
        words::MIDI_NOTE,
        NOTE_WIDTH,
        controls::font(Size::Small),
    );
    let top_h = add_size.y.max(note_h);
    form.y = (top_h - add_size.y) / 2.0;
    let mut cell = form.cell(ui, 0.0, add_size.x, add_size.y);
    if add_button.show(&mut cell).clicked() || super::new_pressed(ui) {
        add(view, &patches, outputs.as_deref().unwrap_or_default());
    }
    form.y = (top_h - note_h) / 2.0;
    let note_x = add_size.x + STACK_GAP;
    form.words(
        ui,
        note_x,
        NOTE_WIDTH,
        words::MIDI_NOTE,
        controls::font(Size::Small),
        look.label_dim,
    );
    form.y = top_h + STACK_GAP;

    // The list: a bordered box down to the page's foot.
    let list_top = page.top() + form.y;
    let bottom = ui.clip_rect().bottom().max(list_top + LIST_LEAST);
    let list = Rect::from_min_max(
        pos2(page.left(), list_top),
        pos2(page.left() + width, bottom),
    );
    super::list_border(ui, list);
    let mut inner = super::part(ui, list.shrink(1.0), list.shrink(1.0));
    let mut remove = None;
    let mut moved = None;
    ScrollArea::vertical()
        .id_salt("midi patches")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(LIST_INSET - 1.0);
            let mut y = room.top();
            let x_name = room.left() + GRIP + COLUMN_GAP;
            let x_device = x_name + NAME + COLUMN_GAP;
            let x_mark = x_device + DEVICE + COLUMN_GAP;
            let x_remove = x_mark + MARK + COLUMN_GAP;
            let header = (HEADER_FONT * 1.19).ceil();
            for (x, text) in [
                (x_name, words::COL_NAME),
                (x_device, words::COL_OUTPUT_DEVICE),
            ] {
                let mut cell = super::part(
                    ui,
                    Rect::from_min_size(pos2(x, y), vec2(DEVICE, header)),
                    ui.clip_rect(),
                );
                controls::label(&mut cell, text, semibold(HEADER_FONT), look.label, None);
            }
            y += header + ROW_GAP;
            let row_h = Size::Regular.field_height();
            let rows: Vec<Rect> = (0..patches.len())
                .map(|i| {
                    let top = y + i as f32 * (row_h + ROW_GAP);
                    Rect::from_min_max(pos2(room.left(), top), pos2(x_remove + REMOVE, top + row_h))
                })
                .collect();
            for (at, (patch, rect)) in patches.iter().zip(&rows).enumerate() {
                let ui = &mut controls::keyed(ui, patch.id.0);
                let grip_rect = Rect::from_min_size(rect.min, vec2(GRIP, row_h));
                let grip = super::grip(
                    ui,
                    grip_rect,
                    ui.make_persistent_id(("midi grip", patch.id.0)),
                    words::MIDI_GRIP,
                );
                if let Some(gap) = super::dropped_gap(ui, &grip, &rows, super::Along::Down) {
                    moved = Some((at, gap, ui.input(|i| i.modifiers.alt)));
                }
                grip.on_hover_text(words::MIDI_GRIP);
                let mut cell = super::part(
                    ui,
                    Rect::from_min_size(
                        pos2(x_name, rect.top()),
                        vec2(NAME + COLUMN_GAP + DEVICE, row_h),
                    ),
                    ui.clip_rect(),
                );
                cell.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                    row(ui, view, at, patch, outputs.as_deref());
                });
                let missing = patch
                    .device
                    .as_ref()
                    .is_some_and(|d| outputs.as_ref().is_some_and(|o| !o.contains(d)));
                if missing {
                    let mark = Rect::from_center_size(
                        pos2(x_mark + MARK / 2.0, rect.center().y),
                        vec2(16.0, 16.0),
                    );
                    let icon = Icon::Drawing("status-warning");
                    icons::draw(ui.painter(), mark, icon, look.red);
                    let said = ui.interact(
                        mark,
                        ui.make_persistent_id(("midi missing", patch.id.0)),
                        Sense::hover(),
                    );
                    said.widget_info(|| WidgetInfo::labeled(Role::Image, true, words::MIDI_BROKEN));
                    said.on_hover_text(words::midi_device_missing(
                        patch.device.as_deref().unwrap_or(""),
                    ));
                }
                let remove_rect = Rect::from_center_size(
                    pos2(x_remove + REMOVE / 2.0, rect.center().y),
                    vec2(REMOVE, REMOVE),
                );
                let mut cell = super::part(ui, remove_rect, ui.clip_rect());
                if icons::remove(&mut cell, vec2(REMOVE, REMOVE), words::REMOVE).clicked() {
                    remove = Some(patch.id);
                }
            }
            let end = rows.last().map_or(y, |r| r.bottom()) + LIST_INSET;
            ui.allocate_rect(
                Rect::from_min_max(room.min, pos2(room.right(), end)),
                Sense::hover(),
            );
        });
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
    if let Some((from, gap, copy)) = moved
        && let Some(patch) = patches.get(from)
    {
        let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
        // The gap is one place fewer once the row is taken out.
        let index = if gap > from { gap - 1 } else { gap };
        if copy {
            let patch = MidiPatch {
                id: MidiPatchId(uuid::Uuid::new_v4()),
                name: words::distinct(&words::midi_copy(&patch.name), &names),
                device: patch.device.clone(),
            };
            set(view, Command::AddMidiPatch { index: gap, patch });
        } else if index != from {
            set(
                view,
                Command::MoveMidiPatch {
                    id: patch.id,
                    index,
                },
            );
        }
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
        NAME,
    )
    .map(|name| name.trim().to_owned())
    // Typed as Show Mode came on from another computer: dropped, as the page is locked.
    .filter(|name| *name != patch.name && !view.doc.show_mode())
    {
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
    super::off_elsewhere(ui, view);
    let enabled = ui.is_enabled();
    let (response, _) = controls::popup(ui, &shown, Some(DEVICE), Size::Regular, false, |ui| {
        if controls::menu_choice(ui, patch.device.is_none(), words::MIDI_NO_DEVICE).clicked() {
            chosen = Some(None);
        }
        for output in outputs.unwrap_or_default() {
            let on = patch.device.as_ref() == Some(output);
            if controls::menu_choice(ui, on, output).clicked() && !on {
                chosen = Some(Some(output.clone()));
            }
        }
        if let Some(kept) = missing {
            controls::menu_choice(ui, true, words::midi_not_connected(kept));
        }
    });
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(eframe::egui::Role::ComboBox, enabled, &name);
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
}
