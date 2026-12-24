// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio Outputs: the workspace's volume limits and the output patches, each with the device it plays on on this computer and an editor of its
//! routing.

use crate::ui::theme::semibold;
use eframe::egui::{Align, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use openlab_core::protocol::{DeviceEntry, Request, WireResolution};
use openlab_core::{
    Command, OutputPatch, PatchId, PatchMapping, PatchOutput, PatchProperty, WorkspaceSetting,
};

use super::{Form, set, tell};
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons;
use crate::ui::window::View;

/// Where a patch plays, as the device menu offers it.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Nothing,
    System,
    Device(String),
}

/// The page's measures: the gap between its parts, the list's inset and its rows' and
/// columns' gaps, the fixed columns, the room a scroll bar keeps, and the limits' column.
const STACK_GAP: f32 = 12.0;
const LIST_INSET: f32 = 8.0;
const ROW_GAP: f32 = 6.0;
const COLUMN_GAP: f32 = 8.0;
const GRIP: f32 = 14.0;
const NAME: f32 = 130.0;
const EDIT: f32 = 56.0;
const REMOVE: f32 = 22.0;
const SCROLLER: f32 = 17.0;
const DEVICE_LEAST: f32 = 100.0;
const LIMITS: f32 = 140.0;
const LIMIT_LABEL: f32 = 34.0;
const LIMIT_FIELD: f32 = 48.0;
const LIMIT_GAP: f32 = 6.0;
const HEADER_FONT: f32 = 12.0;
const LIST_LEAST: f32 = 120.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let workspace = view.doc.store.workspace();
    let (max, min) = (
        workspace.settings.output_max_db,
        workspace.settings.output_min_db,
    );
    let patches = workspace.patches.clone();
    let page = ui.max_rect();
    let width = ui.available_width();
    let mut form = Form::new(ui);

    // New Patch and the note beside it.
    let add = Button::new(words::NEW_PATCH);
    let add_size = add.fitting(ui);
    let mut cell = form.cell(ui, 0.0, add_size.x, add_size.y);
    if add.show(&mut cell).clicked() {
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
    let small = controls::font(Size::Small);
    let note_x = add_size.x + STACK_GAP;
    let note_w = (width - note_x).max(0.0);
    let note_h = super::text_height(ui, words::PATCHES_NOTE, note_w, small.clone());
    form.y = (add_size.y - note_h) / 2.0;
    form.words(
        ui,
        note_x,
        note_w,
        words::PATCHES_NOTE,
        small.clone(),
        look.label_dim,
    );
    form.y = add_size.y + STACK_GAP;

    // The list, the line after it, and the limits.
    let top = page.top() + form.y;
    let bottom = ui.clip_rect().bottom().max(top + LIST_LEAST);
    let limits_x = width - LIMITS;
    let list = Rect::from_min_max(
        pos2(page.left(), top),
        pos2(page.left() + limits_x - 2.0 * STACK_GAP - 1.0, bottom),
    );
    super::list_border(ui, list);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(list.right() + STACK_GAP, top), vec2(1.0, bottom - top)),
        0,
        look.line,
    );
    patch_list(ui, view, list, &patches);
    form.y = top - page.top();
    limits(ui, view, &mut form, limits_x, max, min);
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
}

/// The patches in a bordered list: each one's grip, name, device, Edit and remove button, and
/// why it cannot play under it.
fn patch_list(ui: &mut Ui, view: &mut View<'_>, list: Rect, patches: &[OutputPatch]) {
    let look = view.look;
    let mut inner = super::part(ui, list.shrink(1.0), list.shrink(1.0));
    let mut remove = None;
    let mut moved = None;
    if patches.is_empty() {
        super::empty_over(ui, look, list, 48.0, words::AUDIO_EMPTY);
    }
    ScrollArea::vertical()
        .id_salt("audio patches")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(LIST_INSET - 1.0);
            let device_w =
                (list.width() - (16.0 + GRIP + NAME + EDIT + REMOVE + 4.0 * COLUMN_GAP) - SCROLLER)
                    .max(DEVICE_LEAST);
            let x_name = room.left() + GRIP + COLUMN_GAP;
            let x_device = x_name + NAME + COLUMN_GAP;
            let x_edit = x_device + device_w + COLUMN_GAP;
            let x_remove = x_edit + EDIT + COLUMN_GAP;
            let mut y = room.top();
            let header = (HEADER_FONT * 1.19).ceil();
            for (x, text) in [(x_name, words::COL_NAME), (x_device, words::COL_DEVICE)] {
                let rect = Rect::from_min_size(pos2(x, y), vec2(device_w, header));
                let mut cell = super::part(ui, rect, ui.clip_rect());
                controls::label(&mut cell, text, semibold(HEADER_FONT), look.label, None);
            }
            y += header + ROW_GAP;
            let row_h = Size::Regular.field_height();
            let mut rows = Vec::new();
            let mut problems = Vec::new();
            for patch in patches {
                rows.push(Rect::from_min_max(
                    pos2(room.left(), y),
                    pos2(x_remove + REMOVE, y + row_h),
                ));
                y += row_h + ROW_GAP;
                let problem = problem(view, patch.id);
                if let Some(problem) = &problem {
                    let h =
                        super::text_height(ui, problem, room.width(), controls::font(Size::Small));
                    y += h + ROW_GAP;
                }
                problems.push(problem);
            }
            for (at, ((patch, rect), problem)) in
                patches.iter().zip(&rows).zip(problems).enumerate()
            {
                let ui = &mut controls::keyed(ui, patch.id.0);
                let grip_rect = Rect::from_min_size(rect.min, vec2(GRIP, row_h));
                let id = ui.make_persistent_id(("audio grip", patch.id.0));
                let grip = super::grip(ui, grip_rect, id, words::GRIP);
                if let Some(to) = super::dropped_at(ui, &grip, &rows, at, super::Along::Down) {
                    moved = Some((patch.id, to));
                }
                let name = words::row_field(words::COL_NAME, at);
                let field = Rect::from_min_size(pos2(x_name, rect.top()), vec2(NAME, row_h));
                let mut cell = super::part(ui, field, ui.clip_rect());
                let state = &mut view.win.settings;
                if let Some(value) = super::patch_name(&mut cell, state, &name, &patch.name, NAME) {
                    let property = PatchProperty::Name { value };
                    set(
                        view,
                        Command::SetPatchProperty {
                            id: patch.id,
                            property,
                        },
                    );
                }
                let popup = Rect::from_min_size(pos2(x_device, rect.top()), vec2(device_w, row_h));
                let mut cell = super::part(ui, popup, ui.clip_rect());
                device(&mut cell, view, at, patch, device_w);
                let edit = Rect::from_min_size(pos2(x_edit, rect.top()), vec2(EDIT, row_h));
                let mut cell = super::part(ui, edit, ui.clip_rect());
                let edit = Button::new(words::PATCH_EDIT).width(EDIT).show(&mut cell);
                let said = words::patch_edit_for(words::shown_patch(&patch.name));
                edit.widget_info(|| {
                    eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Button, true, &said)
                });
                if edit.clicked() {
                    view.win.settings.patch = Some(patch.id);
                    super::mappings(view);
                }
                let x = Rect::from_center_size(
                    pos2(x_remove + REMOVE / 2.0, rect.center().y),
                    vec2(REMOVE, REMOVE),
                );
                let mut cell = super::part(ui, x, ui.clip_rect());
                let removed = cell
                    .add_enabled_ui(patches.len() > 1, |ui| {
                        icons::remove(ui, vec2(REMOVE, REMOVE), words::REMOVE)
                    })
                    .inner
                    .on_hover_text(words::REMOVE_PATCH_HELP);
                if removed.clicked() {
                    remove = Some(patch.id);
                }
                if let Some(problem) = problem {
                    let at = pos2(room.left(), rect.bottom() + ROW_GAP);
                    let h =
                        super::text_height(ui, &problem, room.width(), controls::font(Size::Small));
                    let mut cell = super::part(
                        ui,
                        Rect::from_min_size(at, vec2(room.width(), h)),
                        ui.clip_rect(),
                    );
                    let mut form = Form::new(&cell);
                    form.words(
                        &mut cell,
                        0.0,
                        room.width(),
                        &problem,
                        controls::font(Size::Small),
                        look.red,
                    );
                }
            }
            ui.allocate_rect(
                Rect::from_min_max(room.min, pos2(room.right(), y)),
                Sense::hover(),
            );
        });
    if let Some((id, index)) = moved {
        set(view, Command::MovePatch { id, index });
    }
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
}

/// The volume limits beside the list: a heading, each limit's field, and its note.
fn limits(ui: &mut Ui, view: &mut View<'_>, form: &mut Form, x: f32, max: f64, min: f64) {
    let look = view.look;
    let line = Size::Regular.line();
    let mut cell = form.cell(ui, x, LIMITS, line);
    controls::label(&mut cell, words::LIMITS, semibold(13.0), look.label, None);
    form.y += line + 8.0;
    for (short, name, now, range, note) in [
        (
            words::LIMIT_MAX_SHORT,
            words::LIMIT_MAX,
            max,
            -30.0..=12.0,
            words::LIMIT_MAX_NOTE,
        ),
        (
            words::LIMIT_MIN_SHORT,
            words::LIMIT_MIN,
            min,
            -180.0..=-40.0,
            words::LIMIT_MIN_NOTE,
        ),
    ] {
        let field_h = Size::Regular.field_height();
        let top = form.y;
        form.y += (field_h - line) / 2.0;
        super::label_at(form, ui, x, short, look.label);
        let unit_x = x + LIMIT_LABEL + LIMIT_GAP + LIMIT_FIELD + LIMIT_GAP;
        super::label_at(form, ui, unit_x, words::DB, look.label);
        form.y = top;
        let mut cell = form.cell(ui, x + LIMIT_LABEL + LIMIT_GAP, LIMIT_FIELD, field_h);
        let typed = super::field(
            &mut cell,
            &mut view.win.settings,
            name,
            &super::trim(now),
            LIMIT_FIELD,
            Align::Max,
        );
        if let Some(typed) = typed {
            match typed.trim().parse::<f64>() {
                Ok(value) if value.is_finite() && range.contains(&value) => {
                    let changed = if name == words::LIMIT_MAX {
                        WorkspaceSetting::OutputMaxDb { value }
                    } else {
                        WorkspaceSetting::OutputMinDb { value }
                    };
                    setting(view, changed);
                }
                _ => {
                    view.win.settings.problem =
                        Some(words::out_of_range(*range.start(), *range.end()));
                }
            }
        }
        form.y += field_h + 8.0;
        let h = form.words(
            ui,
            x,
            LIMITS,
            note,
            controls::font(Size::Small),
            look.label_dim,
        );
        form.y += h + 8.0;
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
        chain: Default::default(),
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

pub(super) fn device(ui: &mut Ui, view: &mut View<'_>, at: usize, patch: &OutputPatch, width: f32) {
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
    let mut shown = choice_text(&now).to_owned();
    if view.doc.is_remote()
        && now == Choice::System
        && let Some(name) = playing_on(view, patch.id)
    {
        // Which device that is cannot be looked up on this computer.
        shown = words::system_output_now(name);
    }
    super::off_elsewhere(ui, view);
    let enabled = ui.is_enabled();
    let (response, _) = controls::popup(ui, &shown, Some(width), Size::Regular, false, |ui| {
        if controls::menu_choice(ui, now == Choice::Nothing, words::NO_DEVICE).clicked() {
            chosen = Choice::Nothing;
        }
        if controls::menu_choice(ui, now == Choice::System, words::SYSTEM_OUTPUT).clicked() {
            chosen = Choice::System;
        }
        for device in &devices {
            let on = matches!(&now, Choice::Device(n) if *n == device.name);
            if controls::menu_choice(ui, on, &device.name).clicked() {
                chosen = Choice::Device(device.name.clone());
            }
        }
    });
    let name = words::row_field(words::COL_DEVICE, at);
    response.widget_info(|| {
        let mut info =
            eframe::egui::WidgetInfo::labeled(eframe::egui::Role::ComboBox, enabled, &name);
        info.current_text_value = Some(shown.clone());
        info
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

/// The device the patch plays on now.
fn playing_on<'v>(view: &'v View<'_>, patch: PatchId) -> Option<&'v str> {
    let mut entries = view.win.settings.mappings.as_ref()?.iter();
    match &entries.find(|e| e.patch == patch)?.resolution {
        Some(WireResolution::Mapped { device, .. }) if !device.is_empty() => Some(device),
        _ => None,
    }
}

/// Why the patch cannot play now, or nothing.
pub(super) fn problem(view: &View<'_>, patch: PatchId) -> Option<String> {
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
