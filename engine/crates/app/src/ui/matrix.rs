// SPDX-License-Identifier: GPL-3.0-or-later

//! A board of levels, as the macOS app lays its Levels tab out: a fader for the main level and
//! one for each output, each over its value box at the foot of the board; the outputs' names
//! under the boxes; then the captions and a row for each file channel (or a patch's cue output)
//! with its input box and its crosspoints. It draws the levels of one or several cues and says
//! what the operator did to them.

use crate::ui::theme::semibold;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Key, Rect, Response, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::{LevelLimits, SILENCE_DB};

use super::controls as ctl;
use super::theme::Look;
use crate::levels::{self, Levels, Slot};
use crate::strings;

/// A value box's cell; the main column's is wider, with a row's number before its input box.
const CELL_W: f32 = 46.0;
const CELL_H: f32 = 20.0;
const HEAD_W: f32 = 56.0;
const NUMBER_W: f32 = 14.0;
/// The names under the top row's boxes.
const HEADER_H: f32 = 18.0;
/// The clear space between the names and the captions, and the captions' band.
const CAPTION_GAP: f32 = 8.0;
const CAPTION_H: f32 = 20.0;
const CAPTION_TOP: f32 = CELL_H + HEADER_H + CAPTION_GAP;
const CROSS_TOP: f32 = CAPTION_TOP + CAPTION_H;
/// Above the faders, and between them and their boxes.
const TOP: f32 = 4.0;
const GAP: f32 = 6.0;
/// A vertical fader's knob centred on `at`, as AppKit's small vertical slider draws it (the
/// Levels tab's faders and the patch editor's, PatchRoutingView.swift's sliders alike).
pub fn knob(painter: &egui::Painter, look: &Look, at: egui::Pos2) {
    let knob = Rect::from_center_size(at, KNOB);
    if look.dark {
        painter.rect_filled(knob, CornerRadius::same(6), Color32::from_gray(228));
    } else {
        // A near-white knob needs an outline and a darker body to read on a light window.
        let knob = knob.shrink(1.0);
        painter.rect_filled(knob, CornerRadius::same(4), Color32::from_gray(158));
        painter.rect_stroke(
            knob,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_gray(64)),
            StrokeKind::Middle,
        );
    }
}

/// Where a fader's knob goes: its centre's place at the least level, the points it travels, and
/// the levels at both ends.
#[derive(Clone, Copy)]
pub struct Travel {
    pub bottom: f32,
    pub points: f32,
    pub low: f64,
    pub high: f64,
}

impl Travel {
    fn span(&self) -> f64 {
        (self.high - self.low).max(1.0)
    }

    /// The knob's centre at a level.
    pub fn place(&self, db: f64) -> f32 {
        let part = ((db - self.low) / self.span()).clamp(0.0, 1.0) as f32;
        self.bottom - part * self.points
    }

    /// The level with the knob's centre at `y`, in tenths; the least level itself at the bottom.
    fn level(&self, y: f32) -> f64 {
        let part = f64::from((self.bottom - y) / self.points.max(1.0)).clamp(0.0, 1.0);
        let db = self.low + part * self.span();
        ((db * 10.0).round() / 10.0).clamp(self.low, self.high)
    }
}

/// The press holding a fader: when it began (one press from another), the pointer's place in
/// the knob, and where the pointer was last seen.
#[derive(Clone, Copy)]
struct Hold {
    since: Option<f64>,
    grip: f32,
    y: f32,
    moved: bool,
}

/// What the pointer does to a fader, as AppKit's slider: a press beside the knob brings it there
/// at once; one on the knob keeps its place in it, and changes nothing until it moves. Gives the
/// level and whether it is the press's first. `now`: the level shown, none where the cues differ.
pub fn follow(
    ui: &Ui,
    response: &Response,
    travel: Travel,
    now: Option<f64>,
) -> Option<(f64, bool)> {
    let id = response.id.with("hold");
    let held = ui.data(|d| d.get_temp::<Hold>(id));
    let (main, since) = ui.input(|i| (i.pointer.primary_down(), i.pointer.press_start_time()));
    let down = main && response.is_pointer_button_down_on();
    let acts = down || response.clicked() || held.is_some() && response.drag_stopped();
    let pointer = response.interact_pointer_pos().filter(|_| acts);
    let Some(pointer) = pointer else {
        ui.data_mut(|d| d.remove::<Hold>(id));
        return None;
    };
    // The button is up in the frame a press ends in, and the press's time with it.
    let same = held.filter(|h| !down || h.since == since);
    let (mut hold, follows) = match same {
        Some(hold) => (hold, hold.y != pointer.y),
        None => {
            let off = now.map(|db| pointer.y - travel.place(db));
            let grip = off.filter(|off| off.abs() <= KNOB.y / 2.0);
            let hold = Hold {
                since,
                grip: grip.unwrap_or(0.0),
                y: pointer.y,
                moved: false,
            };
            (hold, grip.is_none())
        }
    };
    hold.y = pointer.y;
    let level = travel.level(pointer.y - hold.grip);
    let level = (follows && now != Some(level)).then_some((level, !hold.moved));
    hold.moved |= level.is_some();
    ui.data_mut(|d| {
        if down {
            d.insert_temp(id, hold);
        } else {
            d.remove::<Hold>(id);
        }
    });
    level
}

/// The least height a fader has, room for its knob to travel; a shorter tab scrolls. Low enough
/// that two input rows stay whole under the faders at the least window.
pub const LEAST_FADER: f32 = 48.0;
const FADER_W: f32 = 22.0;
const GROOVE_W: f32 = 4.0;
/// The fader's knob, as AppKit's small vertical slider draws it.
const KNOB: egui::Vec2 = vec2(14.0, 18.0);
/// A cue output's meter bar beside its fader, and how far its ends sit inside the fader's.
const METER_W: f32 = 4.0;
const METER_INSET: f32 = 4.0;
/// How far a box moves a level for each point the pointer moves.
const DB_PER_POINT: f64 = 0.25;
/// The time a click waits to see whether it is the first of two.
const CLICK_WAIT: f64 = 0.3;

pub struct Board<'a> {
    pub id: Id,
    /// The levels of each cue shown: a box where they differ shows a dash.
    pub shown: &'a [Levels],
    pub rows: u32,
    pub outputs: u32,
    /// Shown under the outputs' boxes: their names, or their numbers where they have none.
    pub names: &'a [String],
    /// The rows have input levels.
    pub inputs: bool,
    /// The rows are routes. The Trim tab has none.
    pub routes: bool,
    pub limits: LevelLimits,
    /// The boxes of the outputs take gang letters, and nothing else can be changed.
    pub gangs: bool,
    pub selected: Slot,
    /// The box being typed in: the field goes over it.
    pub typing: Option<Slot>,
    pub enabled: bool,
    /// The level, in dB, each output's meter bar shows; none draws no meters.
    pub meters: Option<&'a [f32]>,
}

/// The bottom of a meter: at or below it the bar is empty.
pub const METER_FLOOR_DB: f32 = -60.0;

/// How full a meter bar is for a level in dB, from 0 to 1.
pub fn meter_fill(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// A meter bar's colour for a level in dB: red from -3, yellow from -12.
pub fn meter_colour(look: &Look, db: f32) -> Color32 {
    if db >= -3.0 {
        look.red
    } else if db >= -12.0 {
        look.yellow
    } else {
        look.green
    }
}

pub enum Event {
    Select(Slot),
    /// A fader or a box was moved: `first` for the first move of a drag.
    Set {
        slot: Slot,
        db: f64,
        first: bool,
    },
    /// A box was clicked once, and not twice.
    Click(Slot),
    Type(Slot),
    Mute(Slot, bool),
}

/// AppKit's quaternary label colour: an off level's box, a meter's empty track.
pub fn quaternary(look: &Look) -> Color32 {
    if look.dark {
        Color32::from_white_alpha(26)
    } else {
        Color32::from_black_alpha(26)
    }
}

impl Board<'_> {
    fn value(&self, slot: Slot) -> Option<Option<f64>> {
        let first = self.shown.first()?.db(slot);
        self.shown
            .iter()
            .all(|l| l.db(slot) == first)
            .then_some(first)
    }

    fn muted(&self, slot: Slot) -> bool {
        self.shown.first().is_some_and(|l| l.muted(slot))
    }

    fn fade(&self) -> bool {
        self.shown.iter().any(Levels::is_fade)
    }

    /// The gang an output is drawn in, when the cues shown agree on their gangs.
    fn gang(&self, output: u32) -> Option<usize> {
        let first = self.shown.first()?;
        let same = self.shown.iter().all(|l| l.gangs == first.gangs);
        same.then(|| first.gang(output)).flatten()
    }

    fn crosspoints(&self) -> u32 {
        if self.routes { self.rows } else { 0 }
    }

    /// The boxes, names, captions and rows under the faders.
    fn matrix_height(&self) -> f32 {
        match self.crosspoints() {
            0 => CELL_H + HEADER_H,
            rows => CROSS_TOP + rows as f32 * CELL_H,
        }
    }

    /// The size it takes in a tab `height` high: the faders take the height the boxes leave.
    pub fn size(&self, height: f32) -> egui::Vec2 {
        let least = TOP + LEAST_FADER + GAP + self.matrix_height();
        vec2(HEAD_W + self.outputs as f32 * CELL_W, height.max(least))
    }

    /// The cell of `slot`, from the matrix's top left.
    fn cell(&self, origin: egui::Pos2, slot: Slot) -> Rect {
        let at = |x: f32, y: f32, w: f32| Rect::from_min_size(origin + vec2(x, y), vec2(w, CELL_H));
        let column = |o: u32| HEAD_W + o as f32 * CELL_W;
        let row = |i: u32| CROSS_TOP + i as f32 * CELL_H;
        match slot {
            Slot::Main => at(0.0, 0.0, HEAD_W),
            Slot::Output(o) => at(column(o), 0.0, CELL_W),
            Slot::Cross(i, o) => at(column(o), row(i), CELL_W),
            Slot::Input(i) => at(NUMBER_W, row(i), HEAD_W - NUMBER_W),
        }
    }

    pub fn show(&self, ui: &mut Ui, height: f32, field: impl FnOnce(&mut Ui, Rect)) -> Vec<Event> {
        let mut events = Vec::new();
        let (rect, _) = ui.allocate_exact_size(self.size(height), Sense::hover());
        let look = Look::from(ui);
        let origin = pos2(rect.left(), rect.bottom() - self.matrix_height());
        self.keys(ui, origin, &mut events);
        let mut columns = vec![Slot::Main];
        columns.extend((0..self.outputs).map(Slot::Output));
        let fader_bottom = origin.y - GAP;
        if !self.gangs {
            for slot in &columns {
                let x = self.cell(origin, *slot).center().x;
                let frame = Rect::from_x_y_ranges(
                    x - FADER_W / 2.0..=x + FADER_W / 2.0,
                    rect.top() + TOP..=fader_bottom,
                );
                self.fader(ui, &look, *slot, frame, &mut events);
            }
            if let Some(meters) = self.meters {
                for o in 0..self.outputs {
                    let x = self.cell(origin, Slot::Output(o)).center().x + FADER_W / 2.0;
                    let bar = Rect::from_x_y_ranges(
                        x..=x + METER_W,
                        rect.top() + TOP + METER_INSET..=fader_bottom - METER_INSET,
                    );
                    self.meter(ui, &look, o, bar, meters.get(o as usize).copied());
                }
            }
        }
        self.names(ui, &look, origin);
        let mut boxes: Vec<Slot> = columns;
        let rows = self.crosspoints();
        if rows > 0 {
            self.captions(ui, &look, origin);
            let font = FontId::proportional(10.0);
            for row in 0..rows {
                let y = origin.y + CROSS_TOP + row as f32 * CELL_H + CELL_H / 2.0;
                let number_w = if self.inputs { NUMBER_W } else { HEAD_W };
                ui.painter().text(
                    pos2(origin.x + number_w / 2.0, y),
                    Align2::CENTER_CENTER,
                    (row + 1).to_string(),
                    font.clone(),
                    look.dim,
                );
                if self.inputs {
                    boxes.push(Slot::Input(row));
                }
                boxes.extend((0..self.outputs).map(|o| Slot::Cross(row, o)));
            }
        }
        let mut field = Some(field);
        for slot in boxes {
            let at = self.cell(origin, slot).shrink(1.0);
            if self.typing == Some(slot)
                && let Some(field) = field.take()
            {
                field(ui, at);
                continue;
            }
            self.level_box(ui, &look, slot, at, &mut events);
        }
        events
    }

    /// What has the keys while the board does: the inspector keeps them from the cue list then.
    pub fn keys_id(&self) -> Id {
        self.id.with("keys")
    }

    /// A press on a box gives the board the keys until one elsewhere takes them: the arrows choose
    /// a box and Return types in it, as the Mac's (LevelMatrixView.swift:413). Delete does nothing
    /// here. A field typed in gives them back to the cue list as it ends.
    fn keys(&self, ui: &mut Ui, origin: egui::Pos2, events: &mut Vec<Event>) {
        let id = self.keys_id();
        let last = id.with("held in pass");
        let pass = ui.ctx().cumulative_pass_nr();
        let boxes = Rect::from_min_size(
            origin,
            vec2(HEAD_W + self.outputs as f32 * CELL_W, self.matrix_height()),
        );
        ui.interact(boxes, id, Sense::focusable_noninteractive());
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        // Held in the last pass too: a board drawn anew (another tab, another kind of cue) has none.
        let held = ui
            .data(|d| d.get_temp::<u64>(last))
            .is_some_and(|p| p + 1 >= pass);
        let has = self.enabled
            && self.typing.is_none()
            && held
            && (super::controls::asking(ui.ctx()) || !ui.ctx().text_edit_focused())
            && super::curve::keeps_keys(ui, id);
        if !has {
            ui.data_mut(|d| d.remove::<u64>(last));
            return;
        }
        ui.data_mut(|d| d.insert_temp(last, pass));
        super::curve::holds_keys(ui, id, false, false);
        if pressed || super::controls::keys_elsewhere(ui.ctx()) {
            return;
        }
        let keys: Vec<Key> = ui.input(|i| {
            let keys = i.events.iter().filter_map(|e| match e {
                egui::Event::Key {
                    key, pressed: true, ..
                } => Some(*key),
                _ => None,
            });
            keys.collect()
        });
        let mut now = self.selected;
        for key in keys {
            let (across, down) = match key {
                Key::ArrowLeft => (-1, 0),
                Key::ArrowRight => (1, 0),
                Key::ArrowUp => (0, -1),
                Key::ArrowDown => (0, 1),
                Key::Enter => {
                    events.push(Event::Type(now));
                    return;
                }
                _ => continue,
            };
            now = self.beside(now, across, down);
            events.push(Event::Select(now));
            // It can be out of view: 128 outputs are far wider than the tab.
            ui.scroll_to_rect(self.cell(origin, now), None);
        }
    }

    /// The board takes the keys: a box of it was pressed.
    fn take_keys(&self, ui: &Ui) {
        let id = self.keys_id();
        let pass = ui.ctx().cumulative_pass_nr();
        ui.data_mut(|d| d.insert_temp(id.with("held in pass"), pass));
        ui.memory_mut(|m| m.request_focus(id));
    }

    /// The box `across` columns and `down` rows from `slot`, held on the board. Column -1 is the
    /// main level's and the inputs'; row 0 the outputs', each row below a file channel's.
    fn beside(&self, slot: Slot, across: i64, down: i64) -> Slot {
        let (row, column) = match slot {
            Slot::Main => (0, -1),
            Slot::Output(o) => (0, i64::from(o)),
            Slot::Cross(i, o) => (i64::from(i) + 1, i64::from(o)),
            Slot::Input(i) => (i64::from(i) + 1, -1),
        };
        let mut column = (column + across).min(i64::from(self.outputs) - 1).max(-1);
        let row = (row + down).min(i64::from(self.crosspoints())).max(0);
        if row > 0 && column < 0 && !self.inputs {
            column = 0;
        }
        let output = u32::try_from(column).ok();
        match (u32::try_from(row - 1).ok(), output) {
            (None, None) => Slot::Main,
            (None, Some(o)) => Slot::Output(o),
            (Some(i), None) => Slot::Input(i),
            (Some(i), Some(o)) => Slot::Cross(i, o),
        }
    }

    /// The names under the top row's boxes, each output's on its gang's colour.
    fn names(&self, ui: &Ui, look: &Look, origin: egui::Pos2) {
        let font = FontId::proportional(10.0);
        let band =
            |x: f32, w: f32| Rect::from_min_size(origin + vec2(x, CELL_H), vec2(w, HEADER_H));
        let painter = ui.painter();
        painter.text(
            band(0.0, HEAD_W).center(),
            Align2::CENTER_CENTER,
            strings::LEVEL_MAIN,
            font.clone(),
            look.dim,
        );
        for o in 0..self.outputs {
            let at = band(HEAD_W + o as f32 * CELL_W, CELL_W);
            let gang = self.gang(o);
            if let Some(g) = gang {
                painter.rect_filled(at.shrink(1.0), 0, gang_colour(look, g));
            }
            let name = self.names.get(o as usize).map_or("", String::as_str);
            let mut text = if name.trim().is_empty() {
                (o + 1).to_string()
            } else {
                name.replace('\n', " ")
            };
            if let Some(g) = gang {
                text = format!("{text} {}", levels::gang_letter(g));
            }
            let text = ctl::middle_cut(ui.painter(), &text, CELL_W - 4.0, &font);
            painter.text(
                at.center(),
                Align2::CENTER_CENTER,
                text,
                font.clone(),
                look.dim,
            );
        }
    }

    /// "inputs" over the row heads, "crosspoints" over the outputs' columns, kept inside them and
    /// clear of "inputs"; with no column to name only "inputs".
    fn captions(&self, ui: &Ui, look: &Look, origin: egui::Pos2) {
        let font = FontId::proportional(10.0);
        let y = origin.y + CAPTION_TOP + CAPTION_H / 2.0;
        let width = |text: &str| {
            ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), look.dim))
                .size()
                .x
        };
        let inputs_w = width(strings::LEVEL_INPUTS);
        let inputs_x = origin.x + (HEAD_W - inputs_w) / 2.0;
        let painter = ui.painter();
        painter.text(
            pos2(inputs_x, y),
            Align2::LEFT_CENTER,
            strings::LEVEL_INPUTS,
            font.clone(),
            look.dim,
        );
        if self.outputs == 0 {
            return;
        }
        let cross_w = width(strings::LEVEL_ROUTES);
        let columns = self.outputs as f32 * CELL_W;
        let centred = (origin.x + HEAD_W + columns / 2.0 - cross_w / 2.0)
            .min(origin.x + HEAD_W + columns - cross_w);
        let x = centred.max(inputs_x + inputs_w + 3.0);
        painter.text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            strings::LEVEL_ROUTES,
            font,
            look.dim,
        );
    }

    /// A bar just right of an output's fader, from the floor to full scale, drawn while the cue
    /// has a level for the output: its track, and the level in it.
    fn meter(&self, ui: &mut Ui, look: &Look, output: u32, track: Rect, db: Option<f32>) {
        let db = db.filter(|d| d.is_finite());
        let part = db.map_or(0.0, meter_fill);
        let response = ui.interact(
            track,
            self.id.with(("meter", output)),
            Sense::focusable_noninteractive(),
        );
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(
                Role::ProgressIndicator,
                self.enabled,
                strings::meter_name(output),
            );
            info.value = Some(f64::from(part));
            info
        });
        let Some(db) = db else { return };
        let painter = ui.painter_at(track);
        painter.rect_filled(track, 0, quaternary(look));
        let mut bar = track;
        bar.set_top(track.bottom() - track.height() * part);
        painter.rect_filled(bar, 0, meter_colour(look, db));
    }

    fn fader(&self, ui: &mut Ui, look: &Look, slot: Slot, frame: Rect, events: &mut Vec<Event>) {
        let id = self.id.with(("fader", slot));
        let sense = if self.enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(frame, id, sense);
        let value = self.value(slot);
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Slider, self.enabled, fader_name(slot));
            info.value = value.flatten();
            info
        });
        let groove = Rect::from_x_y_ranges(
            frame.center().x - GROOVE_W / 2.0..=frame.center().x + GROOVE_W / 2.0,
            frame.top() + 1.5..=frame.bottom() + 0.5,
        );
        // The knob's centre runs from half a knob inside one end of the groove to the other.
        let travel = Travel {
            bottom: groove.bottom() - KNOB.y / 2.0,
            points: (groove.height() - KNOB.y).max(1.0),
            low: self.limits.min_db,
            high: self.limits.max_db,
        };
        if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            events.push(Event::Select(slot));
        }
        let now = value.map(|db| db.unwrap_or(SILENCE_DB).max(travel.low));
        if self.enabled
            && let Some((db, first)) = follow(ui, &response, travel, now)
        {
            let db = if db <= travel.low { SILENCE_DB } else { db };
            events.push(Event::Set { slot, db, first });
        }
        let painter = ui.painter();
        // Lighter below the knob, where the level fills the groove.
        let (empty, full) = if look.dark {
            (Color32::from_gray(52), Color32::from_gray(81))
        } else {
            (Color32::from_gray(230), Color32::from_gray(197))
        };
        let groove_radius = CornerRadius::same(2);
        // Several cues at different levels: no knob, as no place is theirs.
        let Some(db) = value else {
            painter.rect_filled(groove, groove_radius, empty);
            return;
        };
        let y = travel.place(db.unwrap_or(travel.low));
        painter.rect_filled(groove, groove_radius, empty);
        let mut filled = groove;
        filled.set_top(y);
        painter.rect_filled(filled, groove_radius, full);
        knob(painter, look, pos2(groove.center().x, y));
    }

    fn level_box(&self, ui: &mut Ui, look: &Look, slot: Slot, at: Rect, events: &mut Vec<Event>) {
        let id = self.id.with(("box", slot));
        let sense = if self.enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(at, id, sense);
        let value = self.value(slot);
        let muted = self.muted(slot);
        let mixed = value.is_none();
        let text = match (self.gangs, slot) {
            (true, Slot::Output(o)) => self
                .gang(o)
                .map(|g| levels::gang_letter(g).to_string())
                .unwrap_or_default(),
            (true, _) => String::new(),
            (false, _) if mixed => strings::MIXED_LEVEL.to_owned(),
            // A crosspoint that is off is an empty box; a muted one still shows its level.
            (false, Slot::Cross(..)) => value
                .flatten()
                .filter(|db| *db > SILENCE_DB || muted)
                .map(|db| level_text(db, muted))
                .unwrap_or_default(),
            (false, _) => value
                .flatten()
                .map(|db| level_text(db, muted))
                .unwrap_or_default(),
        };
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::SpinButton, self.enabled, box_name(slot));
            info.current_text_value = Some(text.clone());
            info.selected = Some(self.selected == slot);
            info
        });
        self.box_input(ui, &response, slot, value, events);
        let painter = ui.painter();
        // A Fade's level it leaves alone is an off box.
        let active = value != Some(None);
        let fill = if !active {
            quaternary(look)
        } else if self.fade() {
            look.yellow.gamma_multiply(0.55)
        } else if look.dark {
            Color32::from_black_alpha(115)
        } else {
            Color32::from_white_alpha(230)
        };
        let radius = CornerRadius::same(3);
        painter.rect_filled(at, radius, fill);
        painter.rect_stroke(at, radius, Stroke::new(0.5, look.line), StrokeKind::Middle);
        if self.selected == slot {
            painter.rect_stroke(at, radius, Stroke::new(2.0, look.focus), StrokeKind::Middle);
        }
        let (font, colour) = if self.gangs {
            (semibold(11.0), look.text)
        } else if mixed {
            (ctl::font(ctl::Size::Small), look.dim)
        } else if muted {
            (ctl::font(ctl::Size::Small), look.faint)
        } else {
            (ctl::font(ctl::Size::Small), look.text)
        };
        painter.text(at.center(), Align2::CENTER_CENTER, text, font, colour);
    }

    fn box_input(
        &self,
        ui: &Ui,
        response: &Response,
        slot: Slot,
        value: Option<Option<f64>>,
        events: &mut Vec<Event>,
    ) {
        if !self.enabled {
            return;
        }
        if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            self.take_keys(ui);
            events.push(Event::Select(slot));
        }
        let pending = self.id.with("pending click");
        let now = ui.input(|i| i.time);
        // A click just before, even elsewhere, makes the second of two a third.
        if response.double_clicked() || response.triple_clicked() {
            ui.data_mut(|d| d.remove::<(Slot, f64)>(pending));
            events.push(Event::Type(slot));
            return;
        }
        if response.clicked() || response.drag_started() {
            events.push(Event::Select(slot));
        }
        if response.clicked() {
            ui.data_mut(|d| d.insert_temp(pending, (slot, now)));
        }
        if let Some((clicked, at)) = ui.data(|d| d.get_temp::<(Slot, f64)>(pending))
            && clicked == slot
        {
            if now - at >= CLICK_WAIT {
                ui.data_mut(|d| d.remove::<(Slot, f64)>(pending));
                events.push(Event::Click(slot));
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(CLICK_WAIT));
            }
        }
        if !self.gangs {
            self.box_drag(ui, response, slot, value, events);
            let muted = self.muted(slot);
            let can = self.shown.first().is_some_and(|l| l.can_mute(slot));
            response.context_menu(|ui| {
                let mut on = muted;
                if ui
                    .add_enabled(can, egui::Checkbox::new(&mut on, strings::MUTE))
                    .clicked()
                {
                    events.push(Event::Mute(slot, on));
                    ui.close();
                }
            });
        }
    }

    /// Up is louder. A drag stops at 0 dB, unless it began above it, and at the maximum.
    fn box_drag(
        &self,
        ui: &Ui,
        response: &Response,
        slot: Slot,
        value: Option<Option<f64>>,
        events: &mut Vec<Event>,
    ) {
        let start = self.id.with("drag start");
        if response.drag_started()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let unset = if matches!(slot, Slot::Input(_)) {
                0.0
            } else {
                self.limits.min_db
            };
            let db = value.flatten().unwrap_or(unset).max(self.limits.min_db);
            ui.data_mut(|d| d.insert_temp(start, (db, pointer.y, false)));
        }
        let Some((from, y, moving)) = ui.data(|d| d.get_temp::<(f64, f32, bool)>(start)) else {
            return;
        };
        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<(f64, f32, bool)>(start));
            return;
        }
        let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.dragged())
        else {
            return;
        };
        let up = f64::from(y - pointer.y);
        if !moving && up.abs() < 3.0 {
            return;
        }
        ui.data_mut(|d| d.insert_temp(start, (from, y, true)));
        let ceiling = from.max(0.0).min(self.limits.max_db);
        let db = ((from + up * DB_PER_POINT) * 10.0).round() / 10.0;
        let db = db.min(ceiling);
        if value != Some(Some(db)) || !moving {
            events.push(Event::Set {
                slot,
                db,
                first: !moving,
            });
        }
    }
}

/// Puts a field over a box.
pub fn over(ui: &mut Ui, at: Rect, add: impl FnOnce(&mut Ui)) {
    ui.scope_builder(UiBuilder::new().max_rect(at), add);
}

/// A gang's colour under its outputs' names: the system's teal, pink, indigo, orange, green and
/// purple in turn, faint.
fn gang_colour(look: &Look, gang: usize) -> Color32 {
    let rgb = Color32::from_rgb;
    let colours = if look.dark {
        [
            rgb(64, 200, 224),
            rgb(255, 55, 95),
            rgb(94, 92, 230),
            rgb(255, 159, 10),
            rgb(48, 209, 88),
            rgb(191, 90, 242),
        ]
    } else {
        [
            rgb(48, 176, 199),
            rgb(255, 45, 85),
            rgb(88, 86, 214),
            rgb(255, 149, 0),
            rgb(52, 199, 89),
            rgb(175, 82, 222),
        ]
    };
    colours
        .get(gang % colours.len())
        .copied()
        .unwrap_or_default()
        .gamma_multiply(0.35)
}

/// A level as its box shows it: a muted one marked.
fn level_text(db: f64, muted: bool) -> String {
    let text = levels::text(db);
    if muted { format!("M {text}") } else { text }
}

pub fn box_name(slot: Slot) -> String {
    match slot {
        Slot::Main => strings::LEVEL_MAIN_NAME.to_owned(),
        Slot::Output(o) => strings::level_output(o + 1),
        Slot::Input(i) => strings::level_input(i + 1),
        Slot::Cross(i, o) => strings::level_route(i + 1, o + 1),
    }
}

fn fader_name(slot: Slot) -> String {
    strings::fader(&box_name(slot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_turns_red_from_minus_3_and_yellow_from_minus_12() {
        let look = Look::of(true);
        assert_eq!(meter_colour(&look, -3.0), look.red);
        assert_eq!(meter_colour(&look, -3.01), look.yellow);
        assert_eq!(meter_colour(&look, -12.0), look.yellow);
        assert_eq!(meter_colour(&look, -12.01), look.green);
        assert_eq!(meter_colour(&look, -0.5), look.red);
        assert_eq!(meter_colour(&look, METER_FLOOR_DB), look.green);
    }

    #[test]
    fn a_meter_bar_fills_from_the_floor_to_zero_db() {
        assert_eq!(meter_fill(METER_FLOOR_DB), 0.0);
        assert_eq!(meter_fill(-30.0), 0.5);
        assert_eq!(meter_fill(6.0), 1.0);
    }
}
