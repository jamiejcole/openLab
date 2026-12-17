// SPDX-License-Identifier: GPL-3.0-or-later

//! A board of levels: a fader for the main level and one for each output over its box, then a
//! row for each file channel (or a patch's cue output) with its input box and the boxes of its
//! routes. It draws the levels of one or several cues and says what the operator did to them.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::{LevelLimits, SILENCE_DB};

use super::theme::Look;
use crate::levels::{self, Levels, Slot};
use crate::strings;

/// The main column, with the number of a row before it.
const HEAD: f32 = 56.0;
const NUMBER: f32 = 14.0;
const CELL: f32 = 44.0;
const BOX: egui::Vec2 = vec2(38.0, 18.0);
const ROW: f32 = 24.0;
const NAME: f32 = 16.0;
const CAPTION: f32 = 20.0;
pub const LEAST_FADER: f32 = 110.0;
/// How far a box moves a level for each point the pointer moves.
const DB_PER_POINT: f64 = 0.25;
/// The time a click waits to see whether it is the first of two.
const CLICK_WAIT: f64 = 0.3;

pub struct Board<'a> {
    pub id: Id,
    /// The levels of each cue shown: a box where they differ shows nothing.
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

    /// The gang an output is drawn in, when the cues shown agree on their gangs.
    fn gang(&self, output: u32) -> Option<usize> {
        let first = self.shown.first()?;
        let same = self.shown.iter().all(|l| l.gangs == first.gangs);
        same.then(|| first.gang(output)).flatten()
    }

    /// The size it takes with faders `fader` high.
    pub fn size(&self, fader: f32) -> egui::Vec2 {
        let rows = if self.routes { self.rows } else { 0 };
        let below = BOX.y + NAME + if rows > 0 { CAPTION } else { 0.0 } + rows as f32 * ROW;
        vec2(
            HEAD + NUMBER + self.outputs as f32 * CELL + 8.0,
            fader + 8.0 + below,
        )
    }

    pub fn show(&self, ui: &mut Ui, fader: f32, field: impl FnOnce(&mut Ui, Rect)) -> Vec<Event> {
        let mut events = Vec::new();
        let (rect, _) = ui.allocate_exact_size(self.size(fader), Sense::hover());
        let look = Look::from(ui);
        let main_x = rect.left() + NUMBER + HEAD / 2.0 - 6.0;
        let column = |o: u32| rect.left() + HEAD + NUMBER + o as f32 * CELL + CELL / 2.0;
        let faders = Rect::from_min_size(rect.min, vec2(rect.width(), fader));
        let mut columns = vec![(Slot::Main, main_x)];
        columns.extend((0..self.outputs).map(|o| (Slot::Output(o), column(o))));
        if !self.gangs {
            for (slot, x) in &columns {
                let track = Rect::from_center_size(
                    pos2(*x, faders.center().y),
                    vec2(22.0, faders.height() - 8.0),
                );
                self.fader(ui, &look, *slot, track, &mut events);
                if let (Slot::Output(o), Some(meters)) = (*slot, self.meters) {
                    self.meter(ui, &look, o, track, meters.get(o as usize).copied());
                }
            }
        }
        let mut y = faders.bottom() + 8.0;
        let mut boxes = Vec::new();
        for (slot, x) in &columns {
            boxes.push((
                *slot,
                Rect::from_center_size(pos2(*x, y + BOX.y / 2.0), BOX),
            ));
        }
        y += BOX.y;
        let font = FontId::proportional(10.5);
        let painter = ui.painter();
        painter.text(
            pos2(main_x, y + 2.0),
            Align2::CENTER_TOP,
            strings::LEVEL_MAIN,
            font.clone(),
            look.dim,
        );
        for o in 0..self.outputs {
            let mut name = self.names.get(o as usize).cloned().unwrap_or_default();
            if name.trim().is_empty() {
                name = (o + 1).to_string();
            }
            if let Some(gang) = self.gang(o) {
                name = format!("{name} {}", levels::gang_letter(gang));
            }
            let text = egui::text::LayoutJob::simple_singleline(name, font.clone(), look.dim);
            let mut text = text;
            text.wrap = egui::text::TextWrapping::truncate_at_width(CELL - 2.0);
            let galley = ui.fonts_mut(|f| f.layout_job(text));
            let at = pos2(column(o) - galley.size().x / 2.0, y + 2.0);
            ui.painter().galley(at, galley, look.dim);
        }
        y += NAME;
        if self.routes && self.rows > 0 {
            if self.inputs {
                ui.painter().text(
                    pos2(main_x, y + 4.0),
                    Align2::CENTER_TOP,
                    strings::LEVEL_INPUTS,
                    font.clone(),
                    look.dim,
                );
            }
            ui.painter().text(
                pos2(column(0) - CELL / 2.0, y + 4.0),
                Align2::LEFT_TOP,
                strings::LEVEL_ROUTES,
                font.clone(),
                look.dim,
            );
            y += CAPTION;
            for row in 0..self.rows {
                let mid = y + row as f32 * ROW + ROW / 2.0;
                let number = (row + 1).to_string();
                let painter = ui.painter();
                if self.inputs {
                    let at = pos2(rect.left() + NUMBER - 4.0, mid);
                    painter.text(at, Align2::RIGHT_CENTER, &number, font.clone(), look.dim);
                    let input = Rect::from_center_size(pos2(main_x, mid), BOX);
                    boxes.push((Slot::Input(row), input));
                }
                let at = pos2(column(0) - CELL / 2.0 - 2.0, mid);
                painter.text(at, Align2::RIGHT_CENTER, number, font.clone(), look.dim);
                for o in 0..self.outputs {
                    let cross = Rect::from_center_size(pos2(column(o), mid), BOX);
                    boxes.push((Slot::Cross(row, o), cross));
                }
            }
        }
        let mut field = Some(field);
        for (slot, at) in boxes {
            if self.typing == Some(slot)
                && let Some(field) = field.take()
            {
                field(ui, at.expand(1.0));
                continue;
            }
            self.level_box(ui, &look, slot, at, &mut events);
        }
        events
    }

    /// A bar just right of an output's fader, from the floor to full scale.
    fn meter(&self, ui: &mut Ui, look: &Look, output: u32, track: Rect, db: Option<f32>) {
        let db = db.filter(|d| d.is_finite()).unwrap_or(METER_FLOOR_DB);
        let part = meter_fill(db);
        let inner = track.shrink2(vec2(0.0, 6.0));
        let groove = Rect::from_min_size(
            pos2(track.right() + 2.0, inner.top()),
            vec2(4.0, inner.height()),
        );
        let response = ui.interact(
            groove,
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
        let painter = ui.painter_at(groove);
        painter.rect_filled(groove, CornerRadius::same(2), look.well);
        if part > 0.0 {
            let colour = meter_colour(look, db);
            let mut bar = groove;
            bar.set_top(groove.bottom() - groove.height() * part);
            painter.rect_filled(bar, CornerRadius::same(2), colour);
        }
    }

    fn fader(&self, ui: &mut Ui, look: &Look, slot: Slot, track: Rect, events: &mut Vec<Event>) {
        let id = self.id.with(("fader", slot));
        let sense = if self.enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(track, id, sense);
        let value = self.value(slot);
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Slider, self.enabled, fader_name(slot));
            info.value = value.flatten();
            info
        });
        let (low, high) = (self.limits.min_db, self.limits.max_db);
        let span = (high - low).max(1.0);
        let inner = track.shrink2(vec2(0.0, 6.0));
        let per_point = span / f64::from(inner.height().max(1.0));
        let start = id.with("start");
        let round = |db: f64| {
            if db <= low {
                SILENCE_DB
            } else {
                (db.min(high) * 10.0).round() / 10.0
            }
        };
        if let Some(pointer) = response.interact_pointer_pos() {
            if response.clicked() {
                // A click puts the level where it was clicked.
                let up = f64::from(inner.bottom() - pointer.y) * per_point;
                let db = round(low + up);
                events.push(Event::Set {
                    slot,
                    db,
                    first: true,
                });
            } else if response.drag_started() {
                let from = value.flatten().unwrap_or(SILENCE_DB).max(low);
                ui.data_mut(|d| d.insert_temp(start, (from, pointer.y)));
            } else if response.dragged()
                && let Some((from, y)) = ui.data(|d| d.get_temp::<(f64, f32)>(start))
            {
                // A drag moves it from where it was, as far as the pointer goes.
                let db = round(from + f64::from(y - pointer.y) * per_point);
                let first = ui
                    .data(|d| d.get_temp::<bool>(start.with("moved")))
                    .is_none();
                if first || value != Some(Some(db)) {
                    ui.data_mut(|d| d.insert_temp(start.with("moved"), true));
                    events.push(Event::Set { slot, db, first });
                }
            }
        }
        if response.drag_stopped() {
            ui.data_mut(|d| {
                d.remove::<(f64, f32)>(start);
                d.remove::<bool>(start.with("moved"));
            });
        }
        let painter = ui.painter();
        let groove = Rect::from_center_size(track.center(), vec2(4.0, inner.height()));
        painter.rect_filled(groove, CornerRadius::same(2), look.well);
        if let Some(db) = value {
            let at = db.map_or(0.0, |db| ((db.max(low) - low) / span).clamp(0.0, 1.0)) as f32;
            let y = inner.bottom() - at * inner.height();
            let knob = Rect::from_center_size(pos2(track.center().x, y), vec2(20.0, 7.0));
            let fill = if db.is_some() { look.text } else { look.dim };
            painter.rect_filled(knob, CornerRadius::same(2), fill.gamma_multiply(0.8));
        }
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
        let text = match (self.gangs, slot) {
            (true, Slot::Output(o)) => self
                .gang(o)
                .map(|g| levels::gang_letter(g).to_string())
                .unwrap_or_default(),
            (true, _) => String::new(),
            // A route that is not there is left empty.
            (false, Slot::Cross(..)) if !self.shown.iter().any(Levels::is_fade) => value
                .flatten()
                .filter(|db| *db > SILENCE_DB)
                .map(levels::text)
                .unwrap_or_default(),
            (false, _) => value.flatten().map(levels::text).unwrap_or_default(),
        };
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::SpinButton, self.enabled, box_name(slot));
            info.current_text_value = Some(text.clone());
            info.selected = Some(self.selected == slot);
            info
        });
        self.box_input(ui, &response, slot, value, events);
        let painter = ui.painter();
        let fill = match (slot, self.gangs) {
            (Slot::Output(o), _) => self.gang(o).map(gang_colour),
            _ => None,
        };
        painter.rect_filled(at, CornerRadius::same(2), fill.unwrap_or(look.well));
        if self.selected == slot {
            painter.rect_stroke(at, 2, Stroke::new(1.5, look.blue), StrokeKind::Inside);
        } else if response.hovered() && self.enabled {
            painter.rect_stroke(at, 2, Stroke::new(1.0, look.line), StrokeKind::Inside);
        }
        let colour = if self.muted(slot) {
            look.red
        } else {
            look.text
        };
        painter.text(
            at.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(11.5),
            colour,
        );
        if self.muted(slot) {
            let y = at.center().y;
            let line = [
                Pos2::new(at.left() + 4.0, y),
                Pos2::new(at.right() - 4.0, y),
            ];
            painter.line_segment(line, Stroke::new(1.0, look.red));
        }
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

fn gang_colour(gang: usize) -> Color32 {
    const COLOURS: [Color32; 6] = [
        Color32::from_rgb(70, 105, 160),
        Color32::from_rgb(140, 90, 150),
        Color32::from_rgb(70, 135, 100),
        Color32::from_rgb(160, 110, 60),
        Color32::from_rgb(150, 70, 80),
        Color32::from_rgb(90, 130, 140),
    ];
    COLOURS
        .get(gang % COLOURS.len())
        .copied()
        .unwrap_or_default()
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
