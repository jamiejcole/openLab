// SPDX-License-Identifier: GPL-3.0-or-later

//! The patch editor: a patch's name, how many cue outputs it has and its device over three tabs,
//! the cue outputs' names, the routing matrix and the device outputs, with Unmute All and Done
//! under them. Every value is the engine's; an edit goes to it, which puts a level within the
//! workspace's limits.

use eframe::egui::{self, Align, Rect, ScrollArea, Stroke, StrokeKind, Ui, pos2, vec2};
use openlab_core::{
    Command, MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS, OutputPatch, PatchCrosspoint, PatchId,
    PatchOutput, PatchProperty, SILENCE_DB,
};

use super::{Form, patch_routing, set};
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Segment, Size};
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::View;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    CueOutputs,
    #[default]
    Routing,
    DeviceOutputs,
}

/// The editor's measures: its insets, the gap between its parts and the top row's, a title's gap
/// over its control, the name, count and device widths, the tab box's content inset, a row title's
/// width and the rows' gap, and a cue output name's least width.
const INSET_X: f32 = 14.0;
const INSET_Y: f32 = 12.0;
const GAP: f32 = 10.0;
const TOP_GAP: f32 = 14.0;
const TITLE_GAP: f32 = 3.0;
const NAME_WIDTH: f32 = 160.0;
const COUNT_WIDTH: f32 = 56.0;
const DEVICE_LEAST: f32 = 140.0;
const DEVICE_MOST: f32 = 360.0;
const CONTENT_X: f32 = 15.5;
const CONTENT_TOP: f32 = 14.0;
const CONTENT_BOTTOM: f32 = 13.0;
const ROW_TITLE: f32 = 124.0;
const ROW_TITLE_GAP: f32 = 8.0;
const NAME_ROW_GAP: f32 = 6.0;
const NAME_LEAST: f32 = 180.0;
const FOOT_GAP: f32 = 8.0;
/// A regular pop-up's room beside its words, for one as wide as its longest choice.
const POPUP_ROOM: f32 = 48.0;

/// The Mac's bold face, for row titles.
fn bold(size: f32) -> egui::FontId {
    egui::FontId::proportional(size)
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let Some(id) = view.win.settings.patch else {
        view.win.settings.patch_fronted = None;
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
        if content(ui, view, patch) {
            view.win.settings.patch = None;
        }
    });
    if view.win.settings.patch_fronted != Some(id) {
        view.win.settings.patch_fronted = Some(id);
        view.win.settings.patch_selected = None;
        view.win.settings.patch_typing = None;
        super::to_front(ctx, view.win.key.0, which);
    }
    if !open {
        view.win.settings.patch = None;
    }
}

/// The editor: the name, cue outputs and device over the tab box, and Unmute All and Done under
/// it. True when Done was pressed.
fn content(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) -> bool {
    let look = view.look;
    let whole = super::inside(ui);
    let inner = Rect::from_min_max(
        whole.min + vec2(INSET_X, INSET_Y),
        whole.max - vec2(INSET_X, INSET_Y),
    );
    let mut page = super::part(ui, inner, whole);
    let mut form = Form::new(&page);
    let id = patch.id;
    let small = controls::font(Size::Small);
    let title_h = (small.size * 1.19).ceil();
    let field_h = Size::Regular.field_height();

    // The top row: each control under its title.
    // A column is as wide as its control or its title, whichever is wider.
    let count_w = COUNT_WIDTH.max(
        controls::text_width(ui, words::OUTPUT_COUNT, Size::Small).ceil()
            + 2.0 * controls::LABEL_INSET,
    );
    let device_x = NAME_WIDTH + TOP_GAP + count_w + TOP_GAP;
    // The device pop-up is as wide as its longest choice, within its least and most and the room.
    let devices = view.win.settings.devices.as_deref().unwrap_or_default();
    let longest = [words::NO_DEVICE, words::SYSTEM_OUTPUT]
        .into_iter()
        .chain(devices.iter().map(|d| d.name.as_str()))
        .map(|t| controls::text_width(&page, t, Size::Regular).ceil())
        .fold(0.0_f32, f32::max);
    let device_w = (longest + POPUP_ROOM)
        .clamp(DEVICE_LEAST, DEVICE_MOST)
        .min((inner.width() - device_x).max(DEVICE_LEAST));
    for (x, w, title) in [
        (0.0, NAME_WIDTH, words::PATCH_NAME_TITLE),
        (NAME_WIDTH + TOP_GAP, count_w, words::OUTPUT_COUNT),
        (device_x, device_w, words::PATCH_DEVICE_TITLE),
    ] {
        let mut cell = form.cell(&mut page, x, w, title_h);
        controls::label(&mut cell, title, small.clone(), look.label_dim, None);
    }
    form.y = title_h + TITLE_GAP;
    let mut cell = form.cell(&mut page, 0.0, NAME_WIDTH, field_h);
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        &mut cell,
        state,
        words::PATCH_NAME_TITLE,
        &patch.name,
        NAME_WIDTH,
    ) {
        put(view, id, PatchProperty::Name { value });
    }
    let mut cell = form.cell(&mut page, NAME_WIDTH + TOP_GAP, COUNT_WIDTH, field_h);
    let count = patch.outputs.len().to_string();
    let typed = super::field(
        &mut cell,
        &mut view.win.settings,
        words::OUTPUT_COUNT,
        &count,
        COUNT_WIDTH,
        Align::Max,
    );
    if let Some(typed) = typed {
        match typed.trim().parse::<usize>() {
            Ok(value) if (1..=MAX_CUE_OUTPUTS as usize).contains(&value) => {
                put(view, id, PatchProperty::ChannelCount { value });
                view.win.settings.refresh();
            }
            _ => {
                let most = f64::from(MAX_CUE_OUTPUTS);
                view.win.settings.problem = Some(words::out_of_range(1.0, most));
            }
        }
    }
    let at = view
        .doc
        .store
        .workspace()
        .patches
        .iter()
        .position(|p| p.id == id)
        .unwrap_or_default();
    let mut cell = form.cell(&mut page, device_x, device_w, Size::Regular.height());
    super::audio::device(&mut cell, view, at, patch, device_w);
    form.y += field_h + GAP;
    if let Some(problem) = super::audio::problem(view, id) {
        let font = controls::font(Size::Regular);
        let h = form.words(
            &mut page,
            0.0,
            inner.width().min(480.0),
            &problem,
            font,
            look.red,
        );
        form.y += h + GAP;
    }

    // The bottom row, then the tab box between.
    let top_end = form.y;
    let bottom_h = Size::Regular.height();
    let bottom_top = inner.height() - bottom_h;
    let any_muted = patch.outputs.iter().any(|o| o.mute)
        || (0..device_outputs_count(view, patch)).any(|d| patch.device_output(d).mute);
    form.y = bottom_top;
    let copy_w = copy_popup(&mut page, &mut form, view, patch, bottom_h);
    let unmute = Button::new(words::UNMUTE_ALL);
    let unmute_w = unmute.fitting(&page).x;
    let mut cell = form.cell(&mut page, copy_w + FOOT_GAP, unmute_w, bottom_h);
    if cell
        .add_enabled_ui(any_muted, |ui| unmute.show(ui))
        .inner
        .clicked()
    {
        unmute_all(view, patch);
    }
    let done = Button::new(words::DONE).default_button(true);
    let done_w = done.fitting(&page).x;
    let mut cell = form.cell(&mut page, inner.width() - done_w, done_w, bottom_h);
    let finished = done.show(&mut cell).clicked();

    let tabs_top = inner.top() + bottom_top - GAP;
    let top = inner.top() + top_end;
    let tabbed = Rect::from_min_max(pos2(inner.left(), top), pos2(inner.right(), tabs_top));
    let content = tab_box(ui, view, tabbed);
    let mut inside = super::part(ui, content, content);
    match view.win.settings.patch_tab {
        Tab::CueOutputs => cue_outputs(&mut inside, view, patch),
        Tab::Routing => routing(&mut inside, view, patch),
        Tab::DeviceOutputs => device_outputs(&mut inside, view, patch),
    }
    finished
}

/// The tab view: a box with the tabs over the middle of its top edge. The room inside it.
fn tab_box(ui: &mut Ui, view: &mut View<'_>, rect: Rect) -> Rect {
    let look = view.look;
    let tabs = [
        Segment::text(words::TAB_CUE_OUTPUTS),
        Segment::text(words::TAB_ROUTING),
        Segment::text(words::TAB_DEVICE_OUTPUTS),
    ];
    let tab_h = Size::Regular.height();
    let boxed = Rect::from_min_max(pos2(rect.left(), rect.top() + tab_h / 2.0), rect.max);
    let painter = ui.painter_at(rect.expand(1.0));
    painter.rect_filled(boxed, 4, controls::tone(&look, 0.03));
    painter.rect_stroke(boxed, 4, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let widths: f32 = tabs
        .iter()
        .map(|t| controls::segment_fit(ui, t, Size::Regular))
        .sum::<f32>()
        + 1.0;
    let bar = Rect::from_min_size(
        pos2(rect.center().x - widths / 2.0, rect.top()),
        vec2(widths, tab_h),
    );
    let mut bar_ui = super::part(ui, bar, rect.expand(1.0));
    let chosen = match view.win.settings.patch_tab {
        Tab::CueOutputs => 0,
        Tab::Routing => 1,
        Tab::DeviceOutputs => 2,
    };
    let picked = controls::segments(
        &mut bar_ui,
        "patch tabs",
        &tabs,
        Some(chosen),
        Size::Regular,
        None,
    );
    match picked {
        Some(0) => view.win.settings.patch_tab = Tab::CueOutputs,
        Some(1) => view.win.settings.patch_tab = Tab::Routing,
        Some(2) => view.win.settings.patch_tab = Tab::DeviceOutputs,
        _ => {}
    }
    Rect::from_min_max(
        pos2(boxed.left() + CONTENT_X, rect.top() + tab_h + CONTENT_TOP),
        pos2(boxed.right() - CONTENT_X, boxed.bottom() - CONTENT_BOTTOM),
    )
}

/// Where Copy Routing takes a routing from.
enum CopyFrom {
    Defaults,
    Patch(PatchId),
}

/// The Copy Routing pull-down: a new patch's routing, or another patch's. Its width.
fn copy_popup(
    page: &mut Ui,
    form: &mut Form,
    view: &mut View<'_>,
    patch: &OutputPatch,
    height: f32,
) -> f32 {
    let others: Vec<(PatchId, String)> = view
        .doc
        .store
        .workspace()
        .patches
        .iter()
        .filter(|p| p.id != patch.id)
        .map(|p| (p.id, p.name.clone()))
        .collect();
    let width = controls::text_width(page, words::COPY_ROUTING, Size::Regular).ceil() + POPUP_ROOM;
    let mut cell = form.cell(page, 0.0, width, height);
    let (response, picked) = controls::popup(
        &mut cell,
        words::COPY_ROUTING,
        Some(width),
        Size::Regular,
        true,
        |ui| {
            let mut picked = None;
            if ui.button(words::COPY_DEFAULTS).clicked() {
                picked = Some(CopyFrom::Defaults);
            }
            if !others.is_empty() {
                controls::separator(ui, ui.available_width());
            }
            for (id, name) in &others {
                if ui.button(words::copy_from(name)).clicked() {
                    picked = Some(CopyFrom::Patch(*id));
                }
            }
            picked
        },
    );
    let _ = response;
    if let Some(from) = picked.flatten() {
        copy_routing(view, patch, from);
    }
    width
}

/// Gives `patch` the routing of a new patch or of another one, in one undo step: the main level,
/// each cue output's level, mute and polarity (names stay), the crosspoints and the device
/// outputs. Cue outputs the other patch lacks go to 0 dB, unmuted.
fn copy_routing(view: &mut View<'_>, patch: &OutputPatch, from: CopyFrom) {
    let fresh = |name: &str| PatchOutput {
        name: name.to_owned(),
        level_db: 0.0,
        mute: false,
        polarity_inverted: false,
    };
    let source = match &from {
        CopyFrom::Defaults => None,
        CopyFrom::Patch(id) => {
            let found = view
                .doc
                .store
                .workspace()
                .patches
                .iter()
                .find(|p| p.id == *id)
                .cloned();
            let Some(found) = found else {
                return;
            };
            Some(found)
        }
    };
    let outputs: Vec<PatchOutput> = patch
        .outputs
        .iter()
        .enumerate()
        .map(
            |(i, o)| match source.as_ref().and_then(|s| s.outputs.get(i)) {
                Some(s) => PatchOutput {
                    name: o.name.clone(),
                    ..s.clone()
                },
                None => fresh(&o.name),
            },
        )
        .collect();
    let (master, crosspoints, device_outputs) = match &source {
        None => (0.0, Vec::new(), Vec::new()),
        Some(source) => (
            source.master_db,
            copied_crosspoints(view, patch, source),
            source.device_outputs.clone(),
        ),
    };
    let id = patch.id;
    let mut properties = Vec::new();
    if master != patch.master_db {
        properties.push(PatchProperty::MasterDb { value: master });
    }
    if outputs != patch.outputs {
        properties.push(PatchProperty::Outputs { value: outputs });
    }
    if crosspoints != patch.crosspoints {
        properties.push(PatchProperty::Crosspoints { value: crosspoints });
    }
    if device_outputs != patch.device_outputs {
        properties.push(PatchProperty::DeviceOutputs {
            value: device_outputs,
        });
    }
    let mut commands: Vec<Command> = properties
        .into_iter()
        .map(|property| Command::SetPatchProperty { id, property })
        .collect();
    match commands.len() {
        0 => {}
        1 => {
            if let Some(command) = commands.pop() {
                set(view, command);
            }
        }
        _ => set(view, Command::Transaction { commands }),
    }
}

/// The crosspoints that make `patch` route as `source` does, whichever device outputs this
/// machine maps each one's cue outputs to: for each cue output both have, every device output
/// either routes; cue outputs only `patch` has keep their own.
fn copied_crosspoints(
    view: &View<'_>,
    patch: &OutputPatch,
    source: &OutputPatch,
) -> Vec<PatchCrosspoint> {
    let ours = mapping(view, patch.id)
        .map(|m| m.channels)
        .unwrap_or_default();
    let theirs = mapping(view, source.id)
        .map(|m| m.channels)
        .unwrap_or_default();
    let named = |p: &OutputPatch, mapped: &[u32]| {
        let listed = p.crosspoints.iter().map(|c| c.device_output + 1);
        let devices = p.device_outputs.iter().map(|d| d.device_output + 1);
        let by_map = mapped.iter().take(p.outputs.len()).map(|d| d + 1);
        listed.chain(devices).chain(by_map).max().unwrap_or(0)
    };
    let width = named(patch, &ours).max(named(source, &theirs));
    let mut out = Vec::new();
    for o in 0..patch.outputs.len() as u32 {
        for d in 0..width {
            let wanted = if (o as usize) < source.outputs.len() {
                Some(match source.crosspoint(o, d) {
                    Some(db) => db.max(SILENCE_DB),
                    None if theirs.get(o as usize) == Some(&d) => 0.0,
                    None => SILENCE_DB,
                })
            } else {
                patch.crosspoint(o, d)
            };
            let Some(wanted) = wanted else {
                continue;
            };
            let by_mapping = if ours.get(o as usize) == Some(&d) {
                0.0
            } else {
                SILENCE_DB
            };
            if wanted != by_mapping {
                out.push(PatchCrosspoint {
                    output: o,
                    device_output: d,
                    db: wanted,
                });
            }
        }
    }
    out
}

/// Every mute of the patch off, in one undo step.
fn unmute_all(view: &mut View<'_>, patch: &OutputPatch) {
    let id = patch.id;
    let mut commands = Vec::new();
    for (output, o) in patch.outputs.iter().enumerate() {
        if o.mute {
            let property = PatchProperty::OutputMute {
                output,
                value: false,
            };
            commands.push(Command::SetPatchProperty { id, property });
        }
    }
    for device_output in 0..device_outputs_count(view, patch) {
        if patch.device_output(device_output).mute {
            let property = PatchProperty::DeviceOutputMute {
                device_output,
                value: false,
            };
            commands.push(Command::SetPatchProperty { id, property });
        }
    }
    match commands.len() {
        0 => {}
        1 => {
            if let Some(command) = commands.pop() {
                set(view, command);
            }
        }
        _ => set(view, Command::Transaction { commands }),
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

/// The routing matrix, and under it what keeps some of it from being heard.
fn routing(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let look = view.look;
    let columns = device_outputs_count(view, patch);
    let mapped = mapping(view, patch.id);
    let usable = usable(view, patch).unwrap_or(columns);
    let peaks = view
        .doc
        .store
        .meters
        .outputs
        .iter()
        .find(|m| m.patch == patch.id)
        .map(|m| m.cue_outputs.clone())
        .unwrap_or_default();
    let channels = mapped
        .as_ref()
        .map(|m| m.channels.clone())
        .unwrap_or_default();
    let matrix = patch_routing::Matrix {
        patch,
        columns,
        usable,
        mapped: &channels,
        limits: view.doc.store.workspace().settings.limits(),
        peaks: &peaks,
    };
    let note = routing_note(view, patch, &matrix, mapped.is_some());
    let whole = ui.max_rect();
    let mut room = whole;
    if let Some(note) = &note {
        let font = controls::font(Size::Small);
        let h = super::text_height(ui, note, whole.width(), font.clone());
        room.max.y -= h + GAP;
        let at = Rect::from_min_max(pos2(whole.left(), room.bottom() + GAP), whole.max);
        let mut cell = super::part(ui, at, whole);
        controls::label(&mut cell, note, font, look.label_dim, Some(whole.width()));
    }
    let mut inside = super::part(ui, room, room);
    let edits = patch_routing::show(&mut inside, &mut view.win.settings, &look, &matrix);
    for edit in edits {
        match edit {
            patch_routing::Edit::Set(property) => put(view, patch.id, property),
            patch_routing::Edit::OutOfRange => {
                let range = level_range(view);
                view.win.settings.problem = Some(words::out_of_range(*range.start(), *range.end()));
            }
        }
    }
}

/// What the routing tab says under the matrix: a patch with no device, and routing to outputs
/// past the ones this device has.
fn routing_note(
    view: &View<'_>,
    patch: &OutputPatch,
    matrix: &patch_routing::Matrix<'_>,
    mapped: bool,
) -> Option<String> {
    if !mapped {
        return Some(words::ROUTING_NO_DEVICE.to_owned());
    }
    let named = patch
        .crosspoints
        .iter()
        .map(|c| c.device_output + 1)
        .max()
        .unwrap_or(0);
    (named > matrix.usable).then(|| {
        if usable(view, patch).is_some() {
            words::routing_beyond(matrix.usable, matrix.columns)
        } else {
            words::ROUTING_NOT_CONNECTED.to_owned()
        }
    })
}

/// How many outputs the patch's device has, while it is connected.
fn usable(view: &View<'_>, patch: &OutputPatch) -> Option<u32> {
    let mapping = mapping(view, patch.id)?;
    let devices = view.win.settings.devices.as_deref().unwrap_or_default();
    let device = if mapping.system {
        devices.iter().find(|d| d.is_default)
    } else {
        devices.iter().find(|d| d.name == mapping.device)
    };
    device.map(|d| d.output_channels)
}

/// Cue Outputs: each cue output's name beside its title; an empty name shows its number.
fn cue_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let look = view.look;
    let id = patch.id;
    let field_h = Size::Regular.field_height();
    let width = ui.max_rect().width();
    ScrollArea::vertical()
        .id_salt(("patch names", id.0))
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut form = Form::new(ui);
            for (o, output) in patch.outputs.iter().enumerate() {
                row_title(
                    ui,
                    &mut form,
                    &words::cue_output_title(o),
                    field_h,
                    look.label,
                );
                let x = ROW_TITLE + ROW_TITLE_GAP;
                let w = (width - x).max(NAME_LEAST);
                let mut cell = form.cell(ui, x, w, field_h);
                let name = words::output_name(o);
                let field = cell.make_persistent_id(&name);
                let state = &mut view.win.settings;
                if let Some(value) = super::text(&mut cell, state, &name, &output.name, w) {
                    put(
                        view,
                        id,
                        PatchProperty::OutputName {
                            output: o,
                            value: value.trim().to_owned(),
                        },
                    );
                }
                let typing = matches!(&view.win.settings.draft, Some((d, _)) if *d == field);
                if output.name.is_empty() && !typing {
                    let line = Size::Regular.line();
                    let at = form.y + (field_h - line) / 2.0;
                    let top = form.y;
                    form.y = at;
                    let mut cell = form.cell(ui, x + 6.0 - controls::LABEL_INSET, w - 12.0, line);
                    let font = controls::font(Size::Regular);
                    controls::label(&mut cell, &(o + 1).to_string(), font, look.label_dim, None);
                    form.y = top;
                }
                form.y += field_h + NAME_ROW_GAP;
            }
            form.end(ui);
        });
}

/// Device Outputs: a title for each device output, red past the outputs this device has, under
/// what keeps some of them from being heard.
fn device_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let look = view.look;
    let columns = device_outputs_count(view, patch);
    let mapped = mapping(view, patch.id);
    let usable = usable(view, patch).unwrap_or(columns);
    let channels = mapped
        .as_ref()
        .map(|m| m.channels.clone())
        .unwrap_or_default();
    let matrix = patch_routing::Matrix {
        patch,
        columns,
        usable,
        mapped: &channels,
        limits: view.doc.store.workspace().settings.limits(),
        peaks: &[],
    };
    let note = routing_note(view, patch, &matrix, mapped.is_some());
    let width = ui.max_rect().width();
    let line = Size::Regular.line();
    ScrollArea::vertical()
        .id_salt(("patch device outputs", patch.id.0))
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut form = Form::new(ui);
            if let Some(note) = &note {
                let font = controls::font(Size::Small);
                let h = form.words(ui, 0.0, width, note, font, look.label_dim);
                form.y += h + GAP;
            }
            for d in 0..columns {
                let colour = if d < usable { look.label } else { look.red };
                row_title(ui, &mut form, &words::device_output_title(d), line, colour);
                form.y += line + GAP;
            }
            form.end(ui);
        });
}

/// A row's bold title, its right edge at the title column's, centred on a row `height` high.
fn row_title(ui: &mut Ui, form: &mut Form, text: &str, height: f32, colour: egui::Color32) {
    let font = bold(13.0);
    let line = Size::Regular.line();
    let width = controls::text_width(ui, text, Size::Regular).ceil() + 2.0 * controls::LABEL_INSET;
    let top = form.y;
    form.y += (height - line) / 2.0;
    let mut cell = form.cell(ui, (ROW_TITLE - width).max(0.0), width, line);
    controls::label(&mut cell, text, font, colour, None);
    form.y = top;
}
