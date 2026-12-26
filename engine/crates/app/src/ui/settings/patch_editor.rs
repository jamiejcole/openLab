// SPDX-License-Identifier: GPL-3.0-or-later

//! The patch editor: a patch's name, how many cue outputs it has and its device over three tabs,
//! the cue outputs with their names and effects, the routing matrix and the device outputs with
//! theirs, with Unmute All and Done under them. Every value is the engine's; an edit goes to it, which puts a level within the
//! workspace's limits.

use std::borrow::Cow;
use std::collections::BTreeSet;

use eframe::egui::{self, Align, Rect, ScrollArea, Stroke, StrokeKind, Ui, pos2, vec2};
use openlab_core::{
    Command, DeviceOutputLevel, MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS, OutputPatch, PatchCrosspoint,
    PatchId, PatchOutput, PatchPlace, PatchProperty, SILENCE_DB,
};

use super::{Form, patch_routing, set};
use crate::client::Answer;
use crate::effects::{self, Holder, Pairing};
use crate::strings::{self, effects as fx, settings as words};
use crate::ui::App;
use crate::ui::controls::{self, Button, Segment, Size};
use crate::ui::effect_window;
use crate::ui::inspector::effects::{self as list, AddMenu, Area, Shape};
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::{Do, View};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    CueOutputs,
    #[default]
    Routing,
    DeviceOutputs,
}

/// The editor's measures: its insets, the gap between its parts and the top row's, a title's gap
/// over its control, the name, count and device widths, and the tab box's content inset.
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
/// An output's row: its height and the gap under it, the widths of its name (a quarter of what the
/// page has over `OUTPUT_LEAST` more, up to a most) and of its two pop-ups, the gap between its
/// parts, and that between the two pop-ups.
const OUTPUT_ROW: f32 = 74.0;
const OUTPUT_ROW_GAP: f32 = 6.0;
const OUTPUT_NAME: f32 = 124.0;
const OUTPUT_NAME_MOST: f32 = 220.0;
const OUTPUT_LEAST: f32 = 460.0;
const OUTPUT_MENUS: f32 = 124.0;
const OUTPUT_GAP: f32 = 10.0;
const MENUS_GAP: f32 = 6.0;
const FOOT_GAP: f32 = 8.0;
/// The routing's note wraps at 480 points of text.
const NOTE_WIDTH: f32 = 480.0;
/// A regular pop-up's room beside its words, for one as wide as its longest choice.
const POPUP_ROOM: f32 = 48.0;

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
    // With the edits of its outputs' effects not answered yet, which a whole-list edit must keep.
    let patch = match view.win.sent.patch(view.out, patch) {
        Cow::Borrowed(_) => Cow::Borrowed(patch),
        Cow::Owned(sent) => Cow::Owned(sent),
    };
    let patch = &*patch;
    let mut open = true;
    let title = words::patch_editor_title(words::shown_patch(&patch.name));
    let which = Which::part(Tool::PatchEditor, id.0.as_u128());
    let last = view.win.settings.closing == Some(which);
    let done = tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        view.win.settings.end_typing(ui, which);
        // The editor's fields keep what is typed in a place of their own.
        view.win.settings.swap_patch_draft();
        let done = content(ui, view, patch);
        view.win.settings.swap_patch_draft();
        done
    });
    if view.win.settings.patch_fronted != Some(id) {
        view.win.settings.patch_fronted = Some(id);
        view.win.settings.patch_selected = None;
        view.win.settings.patch_row = None;
        view.win.settings.patch_typing = None;
        super::to_front(ctx, view.win.key.0, which);
    }
    if (last || !open || done == Some(true)) && view.win.settings.goes(which) {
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
    // The tabs and Done work for who may only look.
    let mut foot = super::part(ui, inner, whole);
    let locked = view.doc.edit_refusal().is_some();
    if locked {
        page.disable();
    }
    let mut form = Form::new(&page);
    let id = patch.id;
    let small = controls::font(Size::Small);
    let title_h = (small.size * 1.19).ceil();
    let field_h = Size::Regular.field_height();

    // The top row: each control under its title.
    // A column is as wide as its control or its title, whichever is wider.
    let count_w =
        COUNT_WIDTH.max(controls::text_width(ui, words::OUTPUT_COUNT, Size::Small).ceil());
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
    if let Some(value) = super::patch_name(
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
        || (0..reach(view, patch).columns()).any(|d| patch.device_output(d).mute);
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
    let mut cell = form.cell(&mut foot, inner.width() - done_w, done_w, bottom_h);
    let finished = done.show(&mut cell).clicked();
    let said = view.win.settings.problem.clone().unwrap_or_default();
    if !said.is_empty() {
        let x = copy_w + FOOT_GAP + unmute_w + FOOT_GAP;
        let w = (inner.width() - done_w - FOOT_GAP - x).max(0.0);
        let mut cell = form.cell(&mut page, x, w, bottom_h);
        super::message_line(&mut cell, view, &said, w);
    }

    let tabs_top = inner.top() + bottom_top - GAP;
    let top = inner.top() + top_end;
    let tabbed = Rect::from_min_max(pos2(inner.left(), top), pos2(inner.right(), tabs_top));
    let content = tab_box(ui, view, tabbed);
    let mut inside = super::part(ui, content, content);
    if locked {
        inside.disable();
    }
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
    // The bar interrupts the box's line.
    painter.rect_filled(bar, 4, look.window);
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
            if ui.add(controls::menu_item(words::COPY_DEFAULTS)).clicked() {
                picked = Some(CopyFrom::Defaults);
            }
            if !others.is_empty() {
                controls::menu_separator(ui);
            }
            for (id, name) in &others {
                if ui
                    .add(controls::menu_item(words::copy_from(words::shown_patch(
                        name,
                    ))))
                    .clicked()
                {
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
/// each cue output's level, mute and polarity, the crosspoints and each device output's level, mute
/// and solo. Whatever else its outputs hold (names, effects, pairs) stays. Cue outputs the other
/// patch lacks go to 0 dB, unmuted.
fn copy_routing(view: &mut View<'_>, patch: &OutputPatch, from: CopyFrom) {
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
        .map(|(i, own)| {
            let from = source.as_ref().and_then(|s| s.outputs.get(i));
            PatchOutput {
                level_db: from.map_or(0.0, |s| s.level_db),
                mute: from.is_some_and(|s| s.mute),
                polarity_inverted: from.is_some_and(|s| s.polarity_inverted),
                ..own.clone()
            }
        })
        .collect();
    let (master, crosspoints) = match &source {
        None => (0.0, Vec::new()),
        Some(source) => (source.master_db, copied_crosspoints(view, patch, source)),
    };
    let theirs = source.as_ref().map_or(&[][..], |s| &s.device_outputs);
    let listed: BTreeSet<u32> = (patch.device_outputs.iter().chain(theirs))
        .map(|d| d.device_output)
        .collect();
    let device_outputs: Vec<DeviceOutputLevel> = listed
        .into_iter()
        .map(|d| {
            let from = source.as_ref().map(|s| s.device_output(d));
            DeviceOutputLevel {
                level_db: from.as_ref().map_or(0.0, |s| s.level_db),
                mute: from.as_ref().is_some_and(|s| s.mute),
                solo: from.as_ref().is_some_and(|s| s.solo),
                ..patch.device_output(d)
            }
        })
        .filter(|d| !d.is_default())
        .collect();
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
    let width = named_outputs(patch, &ours).max(named_outputs(source, &theirs));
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
    for device_output in 0..reach(view, patch).columns() {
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

/// A patch's reach among its device's outputs.
struct Reach {
    /// The patch is on a device, and that device is connected now.
    mapped: bool,
    connected: bool,
    /// The device outputs patched to, in the cue outputs' order.
    channels: Vec<u32>,
    /// How many outputs the device has, and how many of them openLab plays: no more than the
    /// clock device has.
    has: u32,
    usable: u32,
    /// One past the highest device output the routing names.
    named: u32,
}

impl Reach {
    /// How many device outputs the editor shows: the device's, and any past them the routing
    /// names, which is kept with the show.
    fn columns(&self) -> u32 {
        self.has.max(self.named).min(MAX_DEVICE_OUTPUTS)
    }

    /// What keeps some of the routing from being heard, if anything does.
    fn note(&self) -> Option<String> {
        if !self.mapped {
            return Some(words::ROUTING_NO_DEVICE.to_owned());
        }
        let mut notes = Vec::new();
        if self.has > self.usable {
            notes.push(words::routing_usable(self.usable, self.has));
        }
        if self.named > self.usable {
            notes.push(if self.connected {
                words::routing_beyond(self.usable, self.columns())
            } else {
                words::ROUTING_NOT_CONNECTED.to_owned()
            });
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }
}

fn reach(view: &View<'_>, patch: &OutputPatch) -> Reach {
    let mapping = mapping(view, patch.id);
    if view.doc.is_remote() {
        // How many outputs another computer's device has is not told: those the patch is on, and
        // any more its routing names.
        let channels = mapping.as_ref().map(|m| m.channels.clone());
        let channels = channels.unwrap_or_default();
        let named = named_outputs(patch, &channels);
        return Reach {
            mapped: mapping.is_some(),
            connected: super::audio::problem(view, patch.id).is_none(),
            has: named,
            usable: named,
            named,
            channels,
        };
    }
    let devices = view.win.settings.devices.as_deref().unwrap_or_default();
    let device = mapping.as_ref().and_then(|m| {
        devices.iter().find(|d| {
            if m.system {
                d.is_default
            } else {
                d.name == m.device
            }
        })
    });
    let has = device.map_or(0, |d| d.output_channels);
    let clock = view.doc.store.status.as_ref().and_then(|s| {
        let clock = s.outputs.iter().find(|o| o.primary)?;
        Some(clock.channels).filter(|c| *c > 0)
    });
    let usable = match (device, clock) {
        (Some(d), Some(clock)) if !d.primary => has.min(clock),
        _ => has,
    };
    let mapped = mapping.is_some();
    let channels = mapping.map(|m| m.channels).unwrap_or_default();
    Reach {
        mapped,
        connected: device.is_some(),
        has,
        usable,
        named: named_outputs(patch, &channels),
        channels,
    }
}

/// One past the highest device output `patch` names: patched to, given a level of its own, or
/// routed to by one of its cue outputs (a silent crosspoint routes nothing).
fn named_outputs(patch: &OutputPatch, channels: &[u32]) -> u32 {
    let routed = (patch.crosspoints.iter())
        .filter(|c| (c.output as usize) < patch.outputs.len() && c.db > SILENCE_DB)
        .map(|c| c.device_output);
    let set = patch.device_outputs.iter().map(|d| d.device_output);
    let highest = channels.iter().copied().chain(routed).chain(set).max();
    highest.map_or(0, |d| d.saturating_add(1))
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

/// The routing matrix, and under it what keeps some of it from being heard.
fn routing(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let look = view.look;
    let reach = reach(view, patch);
    let peaks = view
        .doc
        .store
        .meters
        .outputs
        .iter()
        .find(|m| m.patch == patch.id)
        .map(|m| m.cue_outputs.clone())
        .unwrap_or_default();
    let matrix = patch_routing::Matrix {
        patch,
        columns: reach.columns(),
        usable: reach.usable,
        mapped: &reach.channels,
        limits: view.doc.store.workspace().settings.limits(),
        peaks: &peaks,
    };
    let whole = ui.max_rect();
    let mut room = whole;
    if let Some(note) = reach.note() {
        let font = controls::font(Size::Small);
        let width = whole.width().min(NOTE_WIDTH);
        let h = super::text_height(ui, &note, width, font.clone());
        room.max.y -= h + GAP;
        let at = Rect::from_min_max(pos2(whole.left(), room.bottom() + GAP), whole.max);
        let mut cell = super::part(ui, at, whole);
        Form::new(&cell).words(&mut cell, 0.0, width, &note, font, look.label_dim);
    }
    let mut inside = super::part(ui, room, room);
    let edits = patch_routing::show(&mut inside, &mut view.win.settings, &look, &matrix);
    for (property, drag) in edits {
        let Some(drag) = drag else {
            put(view, patch.id, property);
            continue;
        };
        // A fader is heard as it moves; the edits of one drag are one undo step.
        let command = Command::SetPatchProperty {
            id: patch.id,
            property,
        };
        let said = |app: &mut App, key, answer: Answer| {
            if let (Err(why), Some(window)) = (answer, app.window_mut(key)) {
                window.settings.say(strings::failure(&why));
            }
        };
        view.out
            .push(Do::SettingsThen(command, Some(drag), Box::new(said)));
    }
}

/// Cue Outputs: a row for each, with its name; an empty name shows its number.
fn cue_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let count = patch.outputs.len();
    ScrollArea::vertical()
        .id_salt(("patch names", patch.id.0))
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut form = Form::new(ui);
            for output in 0..count {
                let at = PatchPlace::Output { output };
                output_row(ui, view, patch, &mut form, (at, count), view.look.label);
            }
            form.end(ui);
        });
}

/// Device Outputs: a row for each, its title red past the outputs this device has, under what
/// keeps some of them from being heard.
fn device_outputs(ui: &mut Ui, view: &mut View<'_>, patch: &OutputPatch) {
    let look = view.look;
    let reach = reach(view, patch);
    ScrollArea::vertical()
        .id_salt(("patch device outputs", patch.id.0))
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut form = Form::new(ui);
            if let Some(note) = reach.note() {
                let font = controls::font(Size::Small);
                let width = ui.available_width();
                let h = form.words(ui, 0.0, width, &note, font, look.label_dim);
                form.y += h + GAP;
            }
            for d in 0..reach.columns() {
                let colour = if d < reach.usable {
                    look.label
                } else {
                    look.red
                };
                let at = PatchPlace::DeviceOutput { device_output: d };
                let count = reach.columns() as usize;
                output_row(ui, view, patch, &mut form, (at, count), colour);
            }
            form.end(ui);
        });
}

/// The row of the output `at`, of `count` on its side: its title, over a cue output's name; the
/// menu that adds an effect over the pop-up that pairs it with the next; and its effects.
fn output_row(
    ui: &mut Ui,
    view: &mut View<'_>,
    patch: &OutputPatch,
    form: &mut Form,
    (at, count): (PatchPlace, usize),
    colour: egui::Color32,
) {
    let width = ui.max_rect().width();
    let top = form.y;
    let whole = form.cell(ui, 0.0, width, OUTPUT_ROW).max_rect();
    form.y = top + OUTPUT_ROW + OUTPUT_ROW_GAP;
    // A patch may have 128 outputs: only the rows in view are drawn, and one past each edge, for
    // Tab to go on to. A control that is not drawn loses the keys and what is typed in it, its drag
    // or its menu, so the row with the keys is drawn wherever it is, and every row while a button
    // is down or a menu open.
    let in_view = ui.is_rect_visible(whole.expand2(vec2(0.0, OUTPUT_ROW)));
    let held = view.win.settings.patch_row == Some(at)
        || ui.input(|i| i.pointer.any_down() || i.pointer.any_released())
        || egui::Popup::is_any_open(ui.ctx());
    if !in_view && !held {
        return;
    }
    let mut typing = false;
    let Some(chain) = effects::chain(patch, at) else {
        return;
    };
    let clip = ui.clip_rect();
    // Known by its output: a row above it that goes moves no press to another row's control.
    let keyed = &mut controls::keyed(ui, (at, "output"));
    let number = effects::number_of(at);

    let title = match at {
        PatchPlace::Output { output } => words::cue_output_title(output),
        PatchPlace::DeviceOutput { device_output } => words::device_output_title(device_output),
    };
    let line = Size::Regular.line();
    let field_h = Size::Regular.field_height();
    let name_w = (OUTPUT_NAME + (width - OUTPUT_LEAST) / 4.0)
        .clamp(OUTPUT_NAME, OUTPUT_NAME_MOST)
        .round();
    let left =
        |y: f32, h: f32| Rect::from_min_size(whole.min + vec2(0.0, y.round()), vec2(name_w, h));
    let named = match at {
        PatchPlace::Output { output } => patch.outputs.get(output),
        PatchPlace::DeviceOutput { .. } => None,
    };
    let title_y = match named {
        Some(_) => (OUTPUT_ROW - line - TITLE_GAP - field_h) / 2.0,
        None => (OUTPUT_ROW - line) / 2.0,
    };
    let mut cell = super::part(keyed, left(title_y, line), clip);
    let font = controls::font(Size::Regular);
    controls::label(&mut cell, &title, font.clone(), colour, Some(name_w));
    if let Some(output) = named {
        let room = left(title_y + line + TITLE_GAP, field_h);
        let mut cell = super::part(keyed, room, clip);
        let name = words::output_name(number);
        let field = cell.make_persistent_id(&name);
        let state = &mut view.win.settings;
        if let Some(value) = super::text(&mut cell, state, &name, &output.name, name_w) {
            let value = value.trim().to_owned();
            let output = number;
            put(view, patch.id, PatchProperty::OutputName { output, value });
        }
        typing = view.win.settings.draft.holds(field);
        if output.name.is_empty() && !typing {
            let mut cell =
                super::part(keyed, room.shrink2(vec2(6.0, (field_h - line) / 2.0)), clip);
            let number = (number + 1).to_string();
            controls::label(&mut cell, &number, font, view.look.faint, None);
        }
    }

    let holder = Holder::Output(patch.id, at);
    let pairing = effects::pairing(patch, at, count);
    let second = pairing == Pairing::Second;
    let locked = view.doc.edit_locked();
    let owner = fx::place(at);
    let menu_h = Size::Small.height();
    let menus = Rect::from_min_size(
        whole.min
            + vec2(
                name_w + OUTPUT_GAP,
                ((OUTPUT_ROW - 2.0 * menu_h - MENUS_GAP) / 2.0).round(),
            ),
        vec2(OUTPUT_MENUS, menu_h),
    );
    let mut cell = super::part(keyed, menus, clip);
    let menu = AddMenu {
        width: OUTPUT_MENUS,
        size: Size::Small,
        locked: second,
        owner: Some(&owner),
        tip: None,
    };
    if let Some(id) = list::add_menu(&mut cell, view, holder, chain.effects.len(), &menu) {
        effect_window::open(view, holder, id);
    }
    let below = menus.translate(vec2(0.0, menu_h + MENUS_GAP));
    let mut cell = super::part(keyed, below, clip);
    channels(&mut cell, view, patch, at, pairing);

    let boxed = Rect::from_min_max(pos2(menus.right() + OUTPUT_GAP, whole.top()), whole.max);
    let mut cell = super::part(keyed, boxed, clip);
    let rows: Vec<list::Row<'_>> = (chain.effects.iter())
        .map(|e| list::Row::of(e, Some(&owner)))
        .collect();
    let (through, short, long) = (
        fx::through(number),
        fx::own_unused(number),
        fx::own_unused_whole(number),
    );
    let empty = if second { &through } else { fx::NONE_ON_OUTPUT };
    let area = Area {
        locked: locked || second,
        reorder: true,
        reveal: list::take_reveal(view, &rows),
        unused: second.then_some((&*short, &*long)),
        ..Area::new(Shape::Tiles, empty, OUTPUT_ROW)
    };
    if let Some(act) = list::rows_area(&mut cell, view, &rows, &area) {
        list::carry_out(view, holder, act);
    }

    let row = &mut view.win.settings.patch_row;
    if typing || controls::focus_in(ui, whole).is_some() {
        *row = Some(at);
    } else if *row == Some(at) {
        *row = None;
    }
    if controls::tabbed_into(ui, whole) {
        ui.scroll_to_rect(whole, None);
    }
}

/// The pop-up that has an output processed by itself or together with the next; it says what that
/// does to the next one's own effects.
fn channels(
    ui: &mut Ui,
    view: &mut View<'_>,
    patch: &OutputPatch,
    at: PatchPlace,
    pairing: Pairing,
) {
    let number = effects::number_of(at);
    let next = number + 2;
    let with = fx::with_output(number);
    let shown = match pairing {
        Pairing::Second => &with,
        Pairing::First => fx::TWO_CHANNELS,
        Pairing::Alone | Pairing::Last | Pairing::NextTaken => fx::ONE_CHANNEL,
    };
    let next_has_effects = effects::chain(patch, effects::beside(at, number + 1))
        .is_some_and(|c| !c.effects.is_empty());
    let enabled = pairing != Pairing::Second && !view.doc.edit_locked();
    let mut picked = None;
    let popup = ui
        .add_enabled_ui(enabled, |ui| {
            let width = Some(OUTPUT_MENUS);
            controls::popup(ui, shown, width, Size::Small, false, |ui| {
                let paired = pairing == Pairing::First;
                if controls::menu_choice(ui, !paired, fx::ONE_CHANNEL).clicked() {
                    picked = Some(1);
                }
                let can = matches!(pairing, Pairing::Alone | Pairing::First);
                let two = if pairing == Pairing::Last {
                    fx::TWO_CHANNELS.to_owned()
                } else {
                    fx::two_channels_with(next)
                };
                let choice = ui.add_enabled_ui(can, |ui| controls::menu_choice(ui, paired, two));
                if choice.inner.clicked() {
                    picked = Some(2);
                }
                let note = match pairing {
                    Pairing::Last => Some(fx::LAST_ALONE.to_owned()),
                    Pairing::NextTaken => Some(fx::next_taken(next)),
                    Pairing::Alone if next_has_effects => Some(fx::pairing_keeps(next)),
                    Pairing::First if next_has_effects => Some(fx::unpairing_returns(next)),
                    _ => None,
                };
                if let Some(note) = note {
                    controls::menu_separator(ui);
                    let look = crate::ui::theme::Look::from(ui);
                    controls::label(ui, &note, controls::font(Size::Small), look.label_dim, None);
                }
            })
            .0
        })
        .inner;
    popup.widget_info(|| {
        let name = fx::channels_of(&fx::place(at));
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, name);
        info.current_text_value = Some(shown.to_owned());
        info
    });
    let now = if pairing == Pairing::First { 2 } else { 1 };
    if let Some(value) = picked.filter(|v| *v != now) {
        view.edit(Command::SetPatchProperty {
            id: patch.id,
            property: PatchProperty::Channels { at, value },
        });
    }
}
