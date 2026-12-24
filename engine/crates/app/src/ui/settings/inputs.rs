// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio Inputs, as the macOS app's page (QLab 5 manual pp. 105-108): the workspace's audio
//! input patches, a row each with its name typed in place, the input device it reads (none, the
//! system's input, or a device of this computer with its inputs; a device not connected kept by
//! name and marked so) and a button that removes it. Over them New Input Patch and, while openLab
//! may not read audio inputs, why, with a button to the system's privacy settings. Show Mode
//! locks the patches; the privacy button changes nothing here and works then too.

use eframe::egui::{Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_core::{
    Command, CueKind, InputDevice, InputDeviceEntry, InputPatch, InputPatchId, InputPatchProperty,
    MicrophoneAccess,
};

use super::{Form, set};
use crate::cues;
use crate::strings::settings as words;
use crate::ui::audio_inputs as inputs;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons;
use crate::ui::theme::semibold;
use crate::ui::window::View;

/// The page's measures, the Mac's: the gap between its parts and in its top line, the list's
/// inset, its rows' gap and columns, and where the access line wraps.
const STACK_GAP: f32 = 12.0;
const LIST_INSET: f32 = 8.0;
const ROW_GAP: f32 = 6.0;
const COLUMN_GAP: f32 = 6.0;
const NAME: f32 = 180.0;
const DEVICE: f32 = 280.0;
const REMOVE: f32 = 20.0;
const NOTE_WIDTH: f32 = 360.0;
const HEADER_FONT: f32 = 12.0;
/// The list is never shorter than this.
const LIST_LEAST: f32 = 200.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    inputs::ask_devices(view);
    let look = view.look;
    let free = !view.doc.show_mode();
    let patches = view.doc.store.workspace().input_patches.clone();
    let listed = view.doc.store.input_devices.clone();
    let devices = listed.as_ref().map(|d| d.devices.as_slice());
    let width = ui.available_width();
    let page = ui.max_rect();
    let mut form = Form::new(ui);

    // New Input Patch, why audio inputs cannot be read, and the privacy button.
    let add_button = Button::new(words::NEW_INPUT_PATCH);
    let add_size = add_button.fitting(ui);
    let access = match listed.as_ref().map(|d| d.access) {
        Some(MicrophoneAccess::Denied) => Some(words::INPUTS_ACCESS_DENIED),
        Some(MicrophoneAccess::Undetermined) => Some(words::INPUTS_ACCESS_UNDETERMINED),
        Some(MicrophoneAccess::Granted) | None => None,
    };
    let denied = listed
        .as_ref()
        .is_some_and(|d| d.access == MicrophoneAccess::Denied);
    // The note gives way to the button beside it in a narrow window.
    let privacy = Button::new(words::INPUTS_PRIVACY);
    let privacy_size = privacy.fitting(ui);
    let beside = add_size.x
        + STACK_GAP
        + if denied {
            STACK_GAP + privacy_size.x
        } else {
            0.0
        };
    let note_w = NOTE_WIDTH.min(width - beside).max(0.0);
    let note_h = access.map_or(0.0, |text| {
        super::text_height(ui, text, note_w, controls::font(Size::Small))
    });
    let top_h = add_size.y.max(note_h);
    form.y = (top_h - add_size.y) / 2.0;
    let mut cell = form.cell(ui, 0.0, add_size.x, add_size.y);
    if cell
        .add_enabled_ui(free, |ui| add_button.show(ui))
        .inner
        .clicked()
    {
        add(view, &patches);
    }
    let mut x = add_size.x + STACK_GAP;
    if let Some(text) = access {
        form.y = (top_h - note_h) / 2.0;
        form.words(
            ui,
            x,
            note_w,
            text,
            controls::font(Size::Small),
            look.label_dim,
        );
        x += note_w + STACK_GAP;
    }
    if denied {
        form.y = (top_h - privacy_size.y) / 2.0;
        let mut cell = form.cell(ui, x, privacy_size.x, privacy_size.y);
        if privacy.show(&mut cell).clicked() {
            inputs::open_privacy_settings();
        }
    }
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
    ScrollArea::vertical()
        .id_salt("input patches")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(LIST_INSET - 1.0);
            let mut y = room.top();
            let x_name = room.left();
            let x_device = x_name + NAME + COLUMN_GAP;
            let x_remove = x_device + DEVICE + COLUMN_GAP;
            let header = (HEADER_FONT * 1.19).ceil();
            for (x, text) in [
                (x_name, words::COL_NAME),
                (x_device, words::COL_INPUT_DEVICE),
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
            for (at, patch) in patches.iter().enumerate() {
                let ui = &mut controls::keyed(ui, patch.id.0);
                let top = y + at as f32 * (row_h + ROW_GAP);
                let mut cell = super::part(
                    ui,
                    Rect::from_min_size(pos2(x_name, top), vec2(NAME + COLUMN_GAP + DEVICE, row_h)),
                    ui.clip_rect(),
                );
                cell.add_enabled_ui(free, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                        row(ui, view, at, patch, devices);
                    });
                });
                let remove_rect = Rect::from_center_size(
                    pos2(x_remove + REMOVE / 2.0, top + row_h / 2.0),
                    vec2(REMOVE, REMOVE),
                );
                let mut cell = super::part(ui, remove_rect, ui.clip_rect());
                let clicked = cell
                    .add_enabled_ui(free, |ui| {
                        icons::remove(
                            ui,
                            vec2(REMOVE, REMOVE),
                            &format!("{} {}", words::REMOVE_INPUT_PATCH, patch.name),
                        )
                    })
                    .inner
                    .clicked();
                if clicked {
                    remove = Some(patch.id);
                }
            }
            let end = y + patches.len() as f32 * (row_h + ROW_GAP) + LIST_INSET;
            ui.allocate_rect(
                Rect::from_min_max(room.min, pos2(room.right(), end)),
                Sense::hover(),
            );
        });
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
    if let Some(id) = remove.filter(|_| free) {
        remove_patch(view, id);
    }
}

/// A new patch on the system's input (QLab's first patch reads it too), named distinctly.
fn add(view: &mut View<'_>, patches: &[InputPatch]) {
    let mut patch = inputs::new_patch(InputDevice::None, patches);
    // Which input another computer reads is chosen there.
    if !view.doc.is_remote() {
        patch.device = InputDevice::System;
    }
    let index = patches.len();
    set(view, Command::AddInputPatch { index, patch });
}

/// A patch a Mic cue reads is kept (the engine refuses it too), as an output patch a cue plays
/// through is; the operator is told which cue to move.
fn remove_patch(view: &mut View<'_>, id: InputPatchId) {
    let store = &view.doc.store;
    let used = store
        .workspace()
        .cues()
        .find(|c| matches!(&c.kind, CueKind::Mic { input_patch: Some(p), .. } if *p == id));
    if let Some(cue) = used {
        let name = store
            .workspace()
            .input_patches
            .iter()
            .find(|p| p.id == id)
            .map_or("", |p| p.name.as_str());
        let name = if name.is_empty() {
            words::UNTITLED_PATCH
        } else {
            name
        };
        let title = cues::title(store, cue);
        view.win
            .settings
            .say(words::input_patch_in_use(name, &title));
        return;
    }
    set(
        view,
        Command::RemoveInputPatch {
            id,
            even_if_used: false,
        },
    );
}

/// A row's name field and device pop-up: no device, the system's input, then this computer's
/// inputs with their counts, then a device the patch names that is not connected, kept by name.
fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    at: usize,
    patch: &InputPatch,
    devices: Option<&[InputDeviceEntry]>,
) {
    let id = patch.id;
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        ui,
        state,
        &words::row_field(words::COL_NAME, at),
        &patch.name,
        NAME,
    ) {
        let value = value.trim().to_owned();
        if value != patch.name {
            set(
                view,
                Command::SetInputPatchProperty {
                    id,
                    property: InputPatchProperty::Name { value },
                },
            );
        }
    }
    let mut choices = vec![InputDevice::None, InputDevice::System];
    choices.extend(
        devices
            .unwrap_or_default()
            .iter()
            .map(|d| InputDevice::Named {
                name: d.name.clone(),
            }),
    );
    if !choices.contains(&patch.device) {
        choices.push(patch.device.clone());
    }
    let title = |choice: &InputDevice| match choice {
        InputDevice::Named { name } => devices
            .unwrap_or_default()
            .iter()
            .find(|d| d.name == *name)
            .map_or_else(
                || inputs::title(choice, devices),
                |d| words::input_device(name, d.channels),
            ),
        _ => inputs::title(choice, devices),
    };
    let shown = title(&patch.device);
    let name = words::row_field(words::COL_INPUT_DEVICE, at);
    let mut chosen = None;
    super::off_elsewhere(ui, view);
    let (response, _) = controls::popup(ui, &shown, Some(DEVICE), Size::Regular, false, |ui| {
        for choice in &choices {
            let on = *choice == patch.device;
            if controls::menu_choice(ui, on, title(choice)).clicked() && !on {
                chosen = Some(choice.clone());
            }
        }
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, &name);
        info.current_text_value = Some(shown.clone());
        info
    });
    if let Some(value) = chosen {
        set(
            view,
            Command::SetInputPatchProperty {
                id,
                property: InputPatchProperty::Device { value },
            },
        );
    }
}
