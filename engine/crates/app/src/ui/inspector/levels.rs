// SPDX-License-Identifier: GPL-3.0-or-later

//! The Levels and Trim tabs of a cue with sound, and the Levels tab of a Fade: buttons down the
//! left, the board of faders and boxes on the right.

use eframe::egui::{self, Align2, RichText, ScrollArea, TextEdit, Ui, vec2};
use openlab_core::protocol::PatchLiveLevel;
use openlab_core::{
    Cue, CueKind, FadeMode, LevelLimits, MAX_CHANNELS, MAX_DB, MAX_DEVICE_OUTPUTS, OutputPatch,
    SILENCE_DB, Target, TargetType,
};

use super::{Chosen, change, pick, tick_sized, typed};
use crate::cues;
use crate::levels::{self, Levels, Side, Slot};
use crate::store::Store;
use crate::strings;
use crate::ui::actions::Action;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::matrix::{self, Board, Event};
use crate::ui::window::View;

pub const SIDE: f32 = 170.0;
/// Room beside a scrolling column for its scroll bar, and under the board for its own.
const SCROLLER: f32 = 16.0;
/// Between the column and the board.
const SPACING: f32 = 12.0;

/// What the board remembers between frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct Picked {
    pub selected: Option<Slot>,
    pub typing: Option<Slot>,
    /// The field has not had the caret yet.
    pub fresh: bool,
    pub gangs: bool,
}

/// The side of the levels a cue's Fade tab shows.
pub fn fade_side(cue: &Cue) -> Side {
    match cue.kind {
        CueKind::Fade {
            target_type: TargetType::Patch,
            ..
        } => Side::Patch,
        _ => Side::Fade,
    }
}

fn read(kind: &CueKind, side: Side) -> Option<Levels> {
    let levels = match side {
        Side::Trim => Levels::trims(kind)?,
        _ => Levels::of(kind)?,
    };
    (levels.side == side).then_some(levels)
}

/// Changes the levels of a cue's kind, if it has that side.
fn apply(kind: &mut CueKind, side: Side, edit: impl Fn(&mut Levels)) {
    if let Some(mut levels) = read(kind, side) {
        edit(&mut levels);
        levels.write(kind);
    }
}

pub use crate::cues::sounds;

fn patch_of<'a>(store: &'a Store, cue: &Cue) -> Option<&'a OutputPatch> {
    let id = cue.kind.sound_patch()?;
    store.workspace().patches.iter().find(|p| p.id == id)
}

/// The file channels a cue with sound has: its file's, or what its routing names; a Mic cue's
/// are the input channels it takes.
fn channels(store: &Store, cue: &Cue, levels: &Levels) -> u32 {
    if let CueKind::Mic { channels, .. } = cue.kind {
        return u32::from(channels).clamp(1, openlab_core::MAX_CHANNELS);
    }
    let probed = store.durations.get(&cue.id).and_then(|d| d.channels);
    probed.map_or(levels.extent().0.max(2), u32::from)
}

/// The outputs a cue with sound shows: its patch's, or its own where it has none.
fn outputs(store: &Store, cue: &Cue, levels: &Levels) -> u32 {
    patch_of(store, cue).map_or(levels.outputs.len() as u32, |p| p.outputs.len() as u32)
}

/// The most channels and outputs any cue with sound among `cues` has ([`extent`]).
fn extent_of(store: &Store, cues: &[Cue]) -> (u32, u32) {
    cues.iter().fold((0, 0), |(rows, columns), cue| {
        let (r, c) = extent(store, cue);
        (rows.max(r), columns.max(c))
    })
}

/// The channels and outputs a cue with sound has, or the most any cue with sound in a Group has.
fn extent(store: &Store, cue: &Cue) -> (u32, u32) {
    let own = Levels::of(&cue.kind)
        .filter(|l| l.side == Side::Cue && sounds(store, cue))
        .map_or((0, 0), |l| {
            (channels(store, cue, &l), outputs(store, cue, &l))
        });
    let inside = extent_of(store, cue.children());
    (own.0.max(inside.0), own.1.max(inside.1))
}

fn target<'a>(store: &'a Store, cue: &Cue) -> Option<Target<'a>> {
    match cue.kind {
        CueKind::Fade {
            target: Some(id), ..
        } => store.target(id),
        _ => None,
    }
}

fn target_patch<'a>(store: &'a Store, cue: &Cue) -> Option<&'a OutputPatch> {
    let CueKind::Fade {
        target_patch: Some(id),
        ..
    } = cue.kind
    else {
        return None;
    };
    store.workspace().patches.iter().find(|p| p.id == id)
}

/// What the board shows for one cue: its rows, outputs, output names and whether it has inputs.
struct Shape {
    rows: u32,
    outputs: u32,
    names: Vec<String>,
    inputs: bool,
}

fn names(patch: Option<&OutputPatch>) -> Vec<String> {
    patch.map_or_else(Vec::new, |p| {
        p.outputs.iter().map(|o| o.name.clone()).collect()
    })
}

fn shape(store: &Store, cue: &Cue, side: Side, levels: &Levels) -> Shape {
    let (rows, columns) = levels.extent();
    match side {
        Side::Cue | Side::Trim => Shape {
            rows: channels(store, cue, levels),
            outputs: outputs(store, cue, levels),
            names: names(patch_of(store, cue)),
            inputs: true,
        },
        Side::Fade => match target(store, cue) {
            None => Shape {
                rows: MAX_CHANNELS,
                outputs: columns.max(2),
                names: Vec::new(),
                inputs: true,
            },
            Some(target) => {
                let (inputs, outputs) = match target {
                    Target::Cue(target) => extent(store, target),
                    Target::List(list) => extent_of(store, &list.cues),
                };
                let own = target.cue();
                Shape {
                    rows: rows.max(inputs).max(if inputs == 0 { 2 } else { 0 }),
                    outputs: columns.max(outputs),
                    names: names(own.and_then(|target| patch_of(store, target))),
                    inputs: own.is_some_and(|target| sounds(store, target)),
                }
            }
        },
        Side::Patch => {
            let patch = target_patch(store, cue);
            let cue_outputs = patch.map_or(0, |p| p.outputs.len() as u32);
            let routed = patch
                .and_then(|p| p.crosspoints.iter().map(|c| c.device_output + 1).max())
                .unwrap_or(0);
            Shape {
                rows: rows.max(cue_outputs),
                outputs: columns.max(cue_outputs).max(routed).min(MAX_DEVICE_OUTPUTS),
                names: Vec::new(),
                inputs: false,
            }
        }
    }
}

/// The limits levels are held to. A Fade of a Group or a cue list moves levels by its own, which the workspace's
/// highest level does not limit.
fn limits(store: &Store, cue: &Cue, side: Side) -> LevelLimits {
    let limits = store.workspace().settings.limits();
    let group = target(store, cue).is_some_and(Target::holds_cues);
    if side == Side::Fade && group {
        LevelLimits {
            max_db: MAX_DB,
            ..limits
        }
    } else {
        limits
    }
}

/// Where a level a Fade did not move starts when it is turned on: an input at 0 dB, a patch's
/// level where it is now, anything else silent.
fn start_level(store: &Store, cue: &Cue, slot: Slot) -> f64 {
    if matches!(slot, Slot::Input(_)) {
        return 0.0;
    }
    let Some(patch) = target_patch(store, cue).filter(|_| fade_side(cue) == Side::Patch) else {
        return SILENCE_DB;
    };
    let live = store.patch_levels.get(&patch.id).into_iter().flatten();
    let moved = live.rev().find_map(|level| match (*level, slot) {
        (PatchLiveLevel::Master { db }, Slot::Main) => Some(db),
        (PatchLiveLevel::DeviceOutput { device_output, db }, Slot::Output(d))
            if device_output == d =>
        {
            Some(db)
        }
        (
            PatchLiveLevel::Crosspoint {
                output,
                device_output,
                db,
            },
            Slot::Cross(o, d),
        ) if (output, device_output) == (o, d) => Some(db),
        _ => None,
    });
    moved.unwrap_or_else(|| match slot {
        Slot::Main => patch.master_db,
        Slot::Output(d) => patch.device_output(d).level_db,
        Slot::Cross(o, d) => patch.crosspoint(o, d).unwrap_or_else(|| {
            // A cue output with no routing of its own plays on the device output of its number.
            let routed = patch.crosspoints.iter().any(|c| c.output == o);
            if !routed && o == d { 0.0 } else { SILENCE_DB }
        }),
        Slot::Input(_) => 0.0,
    })
}

/// A small push button as wide as the column; `on` for one that stays in while it is on.
fn side_button(ui: &mut Ui, enabled: bool, text: &str, on: Option<bool>) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let mut button = ctl::Button::new(text).size(Size::Small).width(SIDE);
        if let Some(on) = on {
            button = button.on(on);
        }
        button.show(ui).clicked()
    })
    .inner
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, side: Side) {
    let store = &view.doc.store;
    let cue = chosen.first();
    // As the edits not answered yet leave them: a drag begun now starts from the level typed.
    let shown: Vec<Levels> = chosen
        .iter()
        .filter_map(|c| read(&view.win.sent.cue(view.out, c).kind, side))
        .collect();
    let Some(first) = shown.first() else {
        return;
    };
    let mut shape = shape(store, cue, side, first);
    for (c, l) in chosen.iter().zip(&shown).skip(1) {
        let more = self::shape(store, c, side, l);
        shape.rows = shape.rows.max(more.rows);
        shape.outputs = shape.outputs.max(more.outputs);
    }
    let limits = limits(store, cue, side);
    let picked = view.win.inspector.levels;
    let selected = picked.selected.unwrap_or(Slot::Main);
    let locked = view.doc.edit_locked();
    let height = ui.available_height();
    let mut events = Vec::new();
    let meters = matches!(side, Side::Cue | Side::Trim)
        .then(|| held_meters(ui, store, chosen, shape.outputs));
    let fade = matches!(side, Side::Fade | Side::Patch);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = SPACING;
        let column = egui::Layout::top_down(egui::Align::Min);
        if fade {
            ui.allocate_ui_with_layout(vec2(SIDE, height), column, |ui| {
                ui.set_width(SIDE);
                left(ui, view, chosen, side, &shown, selected, height);
            });
        } else {
            // A cue's column scrolls when the tab is shorter than its controls, with room beside
            // it for the scroll bar.
            ui.allocate_ui_with_layout(vec2(SIDE + SCROLLER, height), column, |ui| {
                ui.set_min_width(SIDE + SCROLLER);
                ScrollArea::vertical()
                    .id_salt(("levels side", side as u8))
                    .max_width(SIDE + SCROLLER)
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.set_width(SIDE);
                        left(ui, view, chosen, side, &shown, selected, height);
                    });
            });
        }
        let board = Board {
            id: egui::Id::unique(("levels", side as u8)),
            shown: &shown,
            rows: shape.rows,
            outputs: shape.outputs,
            names: &shape.names,
            inputs: shape.inputs,
            routes: side != Side::Trim,
            limits,
            gangs: picked.gangs,
            selected,
            typing: picked.typing,
            enabled: !locked,
            meters: meters.as_deref(),
        };
        ScrollArea::both()
            .id_salt(("levels board", side as u8))
            .auto_shrink(false)
            .show(ui, |ui| {
                // The board takes the height its scroll bar leaves, the boxes at its foot.
                events = board.show(ui, (height - SCROLLER).floor(), |ui, at| {
                    if let Some(slot) = picked.typing {
                        matrix::over(ui, at, |ui| field(ui, view, chosen, side, slot, limits));
                    }
                });
            });
        view.win.inspector.take_keys(board.keys_id());
    });
    for event in events {
        handle(view, chosen, side, limits, event);
    }
}

/// How fast a meter falls once the sound under it has gone, in dB a second.
const METER_FALL_DB: f32 = 20.0;

/// Lets held meter levels fall for `seconds`, down to the floor.
fn fall(db: &mut [f32], seconds: f32) {
    let fall = METER_FALL_DB * seconds;
    for db in db {
        *db = (*db - fall).max(matrix::METER_FLOOR_DB);
    }
}

/// How long a cue that sends no sound still shows its empty meters, in seconds.
const METER_IDLE: f32 = 2.0;

/// What a meter held when it was last drawn, and when: a level for each output the cue has sent
/// of late, silent ones too, and how long all of them have been silent.
#[derive(Clone, Default)]
struct Held {
    db: Vec<f32>,
    silent: f32,
    count: u64,
    time: f64,
}

impl Held {
    /// Lets `seconds` go by: the levels fall, and outputs long silent are forgotten.
    fn run(&mut self, seconds: f32) {
        let sounding = self.db.iter().any(|db| *db > matrix::METER_FLOOR_DB);
        fall(&mut self.db, seconds);
        if sounding {
            self.silent = 0.0;
        } else {
            self.silent += seconds;
            if self.silent > METER_IDLE {
                self.db.clear();
            }
        }
    }

    /// Takes a cue's peaks, at most one for each of the board's `outputs`.
    fn take(&mut self, peaks: &[f32], outputs: usize) {
        let sent = peaks.len().min(outputs);
        if sent > self.db.len() {
            self.db.resize(sent, matrix::METER_FLOOR_DB);
        }
        for (db, peak) in self.db.iter_mut().zip(peaks) {
            if peak.is_finite() && *peak > 0.0 {
                *db = db.max(20.0 * peak.log10());
                self.silent = 0.0;
            }
        }
    }
}

/// The level each output's meter shows for the chosen cues: a peak the engine sent holds, then
/// falls on the app's own clock, so a stopped cue (which the engine stops reporting) runs down.
/// An output the cue sends nothing for has none; one it sends silence for is at the floor.
fn held_meters(ui: &Ui, store: &Store, chosen: Chosen<'_>, outputs: u32) -> Vec<f32> {
    let ids: Vec<_> = chosen.iter().map(|c| c.id).collect();
    let id = egui::Id::unique(("cue meter", ids.clone()));
    let now = ui.input(|i| i.time);
    let mut held: Held = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    held.run((now - held.time).max(0.0) as f32);
    held.db.truncate(outputs as usize);
    let meters = &store.meters;
    if meters.count != held.count {
        for m in meters.cues.iter().filter(|m| ids.contains(&m.cue)) {
            held.take(&m.peaks, outputs as usize);
        }
        held.count = meters.count;
    }
    held.time = now;
    if !held.db.is_empty() {
        ui.ctx().request_repaint();
    }
    let shown = held.db.clone();
    ui.data_mut(|d| d.insert_temp(id, held));
    shown
}

/// The field a level is typed in, over its box.
fn field(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    side: Side,
    slot: Slot,
    limits: LevelLimits,
) {
    let gangs = view.win.inspector.levels.gangs;
    let name = matrix::box_name(slot);
    let shown = move |cue: &Cue| {
        let Some(levels) = read(&cue.kind, side) else {
            return String::new();
        };
        match (gangs, slot) {
            (true, Slot::Output(o)) => levels
                .gang(o)
                .map(|g| levels::gang_letter(g).to_string())
                .unwrap_or_default(),
            (_, Slot::Cross(..)) if !levels.is_fade() => levels
                .db(slot)
                .filter(|db| *db > SILENCE_DB)
                .map(levels::text)
                .unwrap_or_default(),
            _ => levels.db(slot).map(levels::text).unwrap_or_default(),
        }
    };
    let commit = move |_: &Store, cue: &Cue, text: &str| {
        let Some(now) = read(&cue.kind, side) else {
            return Ok(None);
        };
        if gangs {
            return Ok(match slot {
                Slot::Output(o) => {
                    cues::change(cue, |kind| apply(kind, side, |l| l.set_gang(o, text)))
                }
                _ => None,
            });
        }
        // Spaces alone change nothing, and nor does an empty level a Fade leaves alone.
        if !text.is_empty() && text.trim().is_empty() || text.is_empty() && now.db(slot).is_none() {
            return Ok(None);
        }
        let db = levels::number(text).unwrap_or(SILENCE_DB);
        if side == Side::Trim && db > limits.max_db {
            return Err(strings::TRIM_TOO_HIGH);
        }
        Ok(cues::change(cue, |kind| {
            apply(kind, side, |l| l.set(slot, db, false, limits));
        }))
    };
    let response = typed(ui, view, chosen, &name, shown, commit, |text| {
        TextEdit::singleline(text)
            .align(Align2::CENTER_CENTER)
            .font(ctl::font(Size::Small))
            .margin(vec2(2.0, 1.0))
            .desired_width(f32::INFINITY)
    });
    let state = &mut view.win.inspector.levels;
    if state.fresh {
        response.request_focus();
        crate::ui::cue_list::select_all(ui.ctx(), response.id);
        state.fresh = false;
    } else if !response.has_focus() {
        state.typing = None;
    }
}

fn handle(view: &mut View<'_>, chosen: Chosen<'_>, side: Side, limits: LevelLimits, event: Event) {
    let state = &mut view.win.inspector.levels;
    match event {
        Event::Select(slot) => state.selected = Some(slot),
        Event::Type(slot) => {
            state.selected = Some(slot);
            state.typing = Some(slot);
            state.fresh = true;
        }
        Event::Set { slot, db, first } => {
            if first {
                view.win.inspector.new_gesture();
            }
            let join = view.win.inspector.gesture_key();
            change(view, chosen, join, |kind| {
                apply(kind, side, |l| l.set(slot, db, true, limits));
            });
        }
        Event::Mute(slot, on) => change(view, chosen, None, |kind| {
            apply(kind, side, |l| l.set_mute(slot, on));
        }),
        Event::Click(slot) if matches!(side, Side::Fade | Side::Patch) => {
            let on = chosen
                .iter()
                .any(|c| read(&c.kind, side).is_some_and(|l| l.db(slot).is_none()));
            set_active(view, chosen, side, slot, on, limits);
        }
        Event::Click(_) => {}
    }
}

/// A Fade starts or stops moving a level.
fn set_active(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    side: Side,
    slot: Slot,
    on: bool,
    limits: LevelLimits,
) {
    let store = &view.doc.store;
    let commands = chosen.iter().filter_map(|cue| {
        let start = start_level(store, cue, slot);
        cues::change(&view.win.sent.cue(view.out, cue), |kind| {
            apply(kind, side, |l| match (on, l.db(slot)) {
                (true, None) => l.set(slot, start, false, limits),
                (false, Some(_)) => l.leave(slot),
                _ => {}
            });
        })
    });
    if let Some(command) = cues::all(commands.collect()) {
        view.edit(command);
    }
}

/// The column left of the board: an Audio cue's buttons; the Trim tab's note with its buttons at
/// the foot; a Fade's buttons, the chosen level and whether it fades, and the Fade's own
/// settings at the foot.
fn left(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    side: Side,
    shown: &[Levels],
    selected: Slot,
    height: f32,
) {
    let store = &view.doc.store;
    let top = ui.min_rect().top();
    let free = !view.doc.edit_locked();
    ui.spacing_mut().item_spacing.y = 8.0;
    let all = |view: &mut View<'_>, edit: &dyn Fn(&mut Levels)| {
        change(view, chosen, None, |kind| apply(kind, side, edit));
    };
    let gangs_differ = shown
        .iter()
        .any(|l| shown.first().is_some_and(|f| f.gangs != l.gangs));
    let gang_button = |ui: &mut Ui, view: &mut View<'_>, text: &str| {
        let state = &mut view.win.inspector.levels;
        let on = state.gangs;
        if side_button(ui, free && !gangs_differ, text, Some(on)) {
            state.gangs = !on;
            state.typing = None;
        }
    };
    let muted = shown.iter().any(Levels::any_mute);
    let patch = patch_of(store, chosen.first()).map(|p| p.id);
    let edit_patch = |ui: &mut Ui, view: &mut View<'_>| {
        if side_button(ui, patch.is_some(), strings::LEVEL_EDIT_PATCH, None)
            && let Some(patch) = patch
        {
            view.win.settings.open_patch(patch);
        }
    };
    match side {
        Side::Cue => {
            if side_button(ui, free, strings::LEVEL_DEFAULTS, None) {
                let template = levels::template(store.workspace());
                let audio = matches!(chosen.first().kind, CueKind::Audio { .. });
                let template = template.filter(|_| audio);
                all(view, &|l| l.reset(template.as_ref()));
            }
            if side_button(ui, free, strings::LEVEL_SILENT, None) {
                all(view, &Levels::silence);
            }
            gang_button(ui, view, strings::LEVEL_GANGS);
            if side_button(ui, free && muted, strings::LEVEL_CLEAR_MUTES, None) {
                all(view, &Levels::clear_mutes);
            }
            edit_patch(ui, view);
        }
        Side::Trim => {
            let look = view.look;
            ui.label(
                RichText::new(strings::TRIM_ABOUT)
                    .font(ctl::font(Size::Small))
                    .color(look.label_dim),
            );
            // Its buttons at the foot of the column.
            let foot = 2.0 * Size::Small.height() + 8.0;
            let used = ui.min_rect().bottom() - top;
            ui.add_space((height - used - foot - 8.0).max(0.0));
            if side_button(ui, free && muted, strings::LEVEL_CLEAR_MUTES, None) {
                all(view, &Levels::clear_mutes);
            }
            edit_patch(ui, view);
        }
        Side::Fade | Side::Patch => {
            let from = side == Side::Fade
                && chosen
                    .iter()
                    .filter_map(|c| target(store, c).map(Target::cue))
                    .all(|t| t.is_some_and(|t| sounds(store, t)));
            if side_button(ui, free && from, strings::LEVEL_FROM_TARGET, None) {
                take_from_target(view, chosen, limits(store, chosen.first(), side));
            }
            if side_button(ui, free, strings::LEVEL_SILENT, None) {
                all(view, &Levels::silence);
            }
            if side == Side::Fade {
                gang_button(ui, view, strings::LEVEL_FADE_GANGS);
            }
            ui.add_space(8.0);
            let look = view.look;
            let name = ctl::truncated(
                ui,
                &matrix::box_name(selected),
                Size::Small,
                SIDE,
                look.label_dim,
            );
            let (rect, _) = ui.allocate_exact_size(vec2(SIDE, name.size().y), egui::Sense::hover());
            ui.painter().galley(rect.min, name, look.label_dim);
            let active = |c: &Cue| read(&c.kind, side).is_some_and(|l| l.db(selected).is_some());
            let on = ui.add_enabled_ui(free && !view.win.inspector.levels.gangs, |ui| {
                tick_sized(ui, chosen, strings::LEVEL_ACTIVE, Size::Regular, active)
            });
            if let Some(on) = on.inner {
                set_active(
                    view,
                    chosen,
                    side,
                    selected,
                    on,
                    limits(store, chosen.first(), side),
                );
            }
            // The Fade's own settings at the foot of the column.
            let below = Size::Small.mark() + Size::Small.height() + 8.0;
            let used = ui.min_rect().bottom() - top;
            ui.add_space((height - used - below - 8.0).max(0.0));
            let half = (SIDE - 6.0) / 2.0;
            foot(ui, view, chosen, (half, half), 6.0);
        }
    }
}

/// The levels of the one Fade shown can be taken from its target.
pub(super) fn can_take(store: &Store, cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Fade { .. })
        && fade_side(cue) == Side::Fade
        && (target(store, cue).and_then(Target::cue)).is_some_and(|t| sounds(store, t))
}

/// What the button does, for the one Fade shown.
pub(super) fn take(view: &mut View<'_>, cue: &Cue) {
    take_from_target(
        view,
        Chosen::one(&cue),
        limits(&view.doc.store, cue, Side::Fade),
    );
}

/// Every level of each Fade's target, as it is now.
fn take_from_target(view: &mut View<'_>, chosen: Chosen<'_>, limits: LevelLimits) {
    let store = &view.doc.store;
    let commands = chosen.iter().filter_map(|cue| {
        let target = target(store, cue)?.cue()?;
        let levels = Levels::of(&target.kind).filter(|l| l.side == Side::Cue)?;
        let inputs = channels(store, target, &levels);
        cues::change(&view.win.sent.cue(view.out, cue), |kind| {
            apply(kind, Side::Fade, |l| {
                l.take(&levels, inputs);
                l.main = l.main.map(|db| limits.apply(db));
            });
        })
    });
    if let Some(command) = cues::all(commands.collect()) {
        view.edit(command);
    }
}

/// A Fade's own settings at the foot of its tabs: whether its target stops when it is done, then
/// how its levels are read beside Preview.
pub fn foot(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    (mode_width, preview_width): (f32, f32),
    apart: f32,
) {
    let free = !view.doc.edit_locked();
    stop_tick(ui, view, chosen);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = apart;
        let modes =
            [FadeMode::Absolute, FadeMode::Relative].map(|m| (m, strings::fade_mode(m).to_owned()));
        let mode = |c: &Cue| match c.kind {
            CueKind::Fade { mode, .. } => mode,
            _ => FadeMode::Absolute,
        };
        let now = chosen.same(mode);
        ui.add_enabled_ui(free, |ui| {
            if let Some(to) = pick(ui, strings::FADE_MODE, mode_width, now.as_ref(), &modes) {
                change(view, chosen, None, |kind| {
                    if let CueKind::Fade { mode, .. } = kind {
                        *mode = to;
                    }
                });
            }
        });
        preview(ui, view, preview_width);
    });
}

/// Whether a Fade stops its target when it is done.
pub fn stop_tick(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.edit_locked();
    let stops = |c: &Cue| {
        matches!(
            c.kind,
            CueKind::Fade {
                stop_target_when_done: true,
                ..
            }
        )
    };
    let ticked = ui.add_enabled_ui(free, |ui| {
        tick_sized(ui, chosen, strings::STOP_TARGET, Size::Small, stops)
    });
    if let Some(on) = ticked.inner {
        change(view, chosen, None, |kind| {
            if let CueKind::Fade {
                stop_target_when_done,
                ..
            } = kind
            {
                *stop_target_when_done = on;
            }
        });
    }
}

/// A Fade's Preview button, `width` wide: the workspace's live fade preview, on or off. It runs
/// nothing.
pub fn preview(ui: &mut Ui, view: &mut View<'_>, width: f32) {
    let tips = (strings::LIVE_PREVIEW_ON, strings::LIVE_PREVIEW_OFF);
    preview_told(ui, view, width, tips);
}

/// [`preview`] with its own words for what it does while on and off.
pub fn preview_told(ui: &mut Ui, view: &mut View<'_>, width: f32, tips: (&str, &str)) {
    let on = view.doc.store.document.live_fade_preview;
    let button = ctl::Button::new(strings::PREVIEW)
        .size(Size::Small)
        .width(width)
        .crossed(!on);
    let tip = if on { tips.0 } else { tips.1 };
    let shown = ui.add_enabled_ui(view.bound, |ui| button.show(ui)).inner;
    if shown.on_hover_text(tip).clicked() {
        view.act(Action::LiveFadePreview);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_meter_falls_20_db_a_second_to_the_floor() {
        let mut db = vec![-10.0, -50.0];
        for _ in 0..10 {
            fall(&mut db, 0.1);
        }
        assert!((db[0] - -30.0).abs() < 1e-3, "{db:?}");
        assert_eq!(db[1], matrix::METER_FLOOR_DB);
    }

    #[test]
    fn a_silent_output_keeps_its_meter_until_the_cue_has_been_quiet_a_while() {
        let mut held = Held::default();
        held.take(&[1.0, 0.0, 1.0], 2);
        assert_eq!(held.db, vec![0.0, matrix::METER_FLOOR_DB]);
        held.run(4.0);
        assert_eq!(held.db, vec![matrix::METER_FLOOR_DB; 2]);
        // Silence still sent does not bring it back once the cue has been quiet too long.
        held.take(&[0.0, 0.0], 2);
        held.run(1.0);
        assert_eq!(held.db.len(), 2);
        held.run(1.5);
        assert!(held.db.is_empty(), "{:?}", held.db);
    }
}
