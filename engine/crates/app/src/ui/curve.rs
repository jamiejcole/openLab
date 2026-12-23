// SPDX-License-Identifier: GPL-3.0-or-later

//! A graph of a fade's shape over its duration: a grid with the time along the top and the curve
//! in yellow. A hand-drawn shape shows its points: a press takes one or adds one there, a drag
//! moves it, Delete removes the one taken last.

use eframe::egui::{
    self, Align2, Color32, FontId, Id, Key, Pos2, Rect, Role, Sense, Shape, Stroke, Ui, WidgetInfo,
    pos2,
};
use openlab_core::{CurvePoint, CurveShape, CurveType, MAX_CURVE_POINTS, ShapeEval};

/// The least time between two points, so that one is never put on another.
pub const GAP: f64 = 0.002;
/// How near a press must be to a point to take it.
const GRAB: f32 = 6.0;
pub const YELLOW: Color32 = Color32::from_rgb(240, 220, 40);
/// A custom shape's guide line through its points.
pub const GUIDE: Color32 = Color32::from_rgb(110, 110, 220);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Began,
    Moved,
    Ended,
    /// A change in one go.
    Once,
}

/// `shape` ready to draw on the rising graph or the falling one: its fixed ends at the bottom
/// left and top right, or at the top left and bottom right.
pub fn eval(shape: &CurveShape, rising: bool) -> ShapeEval {
    let mut eval = ShapeEval::rising(shape);
    if !rising {
        if let Some(v) = eval.vs.first_mut() {
            *v = 1.0;
        }
        if let Some(v) = eval.vs.last_mut() {
            *v = 0.0;
        }
    }
    eval
}

pub fn has_points(kind: CurveType) -> bool {
    matches!(kind, CurveType::Custom | CurveType::Linear)
}

/// `points` with `p` put in in time order, off the ends, and where it went; `None` when they are
/// all there may be or another is that near in time.
pub fn adding(p: CurvePoint, points: &[CurvePoint]) -> Option<(Vec<CurvePoint>, usize)> {
    if points.len() >= MAX_CURVE_POINTS {
        return None;
    }
    let p = CurvePoint {
        t: p.t.clamp(GAP, 1.0 - GAP),
        v: p.v.clamp(0.0, 1.0),
    };
    if points.iter().any(|q| (q.t - p.t).abs() < GAP) {
        return None;
    }
    let at = points
        .iter()
        .position(|q| q.t > p.t)
        .unwrap_or(points.len());
    let mut out = points.to_vec();
    out.insert(at, p);
    Some((out, at))
}

/// `points` with point `i` moved to `p`, kept off its neighbours so the order stays; `None` when
/// there is no such point or it does not move.
pub fn moving(i: usize, p: CurvePoint, points: &[CurvePoint]) -> Option<Vec<CurvePoint>> {
    let now = points.get(i)?;
    let before = i
        .checked_sub(1)
        .and_then(|b| points.get(b))
        .map_or(0.0, |q| q.t);
    let after = points.get(i + 1).map_or(1.0, |q| q.t);
    // Neighbours stored closer than the gap leave no time to move to: the point keeps its own.
    let (low, high) = (before + GAP, after - GAP);
    let t = if low <= high {
        p.t.clamp(low, high)
    } else {
        now.t
    };
    let p = CurvePoint {
        t,
        v: p.v.clamp(0.0, 1.0),
    };
    if *now == p {
        return None;
    }
    let mut out = points.to_vec();
    if let Some(q) = out.get_mut(i) {
        *q = p;
    }
    Some(out)
}

/// The points of one graph as the other draws them: time reversed, the same height.
pub fn mirrored(points: &[CurvePoint]) -> Vec<CurvePoint> {
    let flip = |p: &CurvePoint| CurvePoint {
        t: 1.0 - p.t,
        v: p.v,
    };
    points.iter().rev().map(flip).collect()
}

/// Which point stands at time `at`.
fn place(at: Option<f64>, points: &[CurvePoint]) -> Option<usize> {
    let at = at?;
    points.iter().position(|p| (p.t - at).abs() < 1e-9)
}

/// What a graph keeps while it is pressed.
#[derive(Clone, Debug, Default)]
struct Held {
    points: Vec<CurvePoint>,
    dragging: Option<usize>,
}

pub struct Graph<'a> {
    pub id: Id,
    pub shape: &'a CurveShape,
    pub rising: bool,
    pub duration: f64,
    pub editable: bool,
    pub name: &'a str,
    pub dark: bool,
    /// Words for the height `v` at `t`. Given, they stand at the graph's foot while a point is
    /// chosen, with a dot on the curve above it, in place of a drag's own readout.
    pub readout: Option<&'a dyn Fn(f64, f64) -> String>,
}

fn home() -> egui::Id {
    egui::Id::unique("where a press keeps a choice")
}

/// The inspector is here: a press in it leaves the keys with what has something chosen.
pub fn set_home(ui: &Ui) {
    let rect = ui.max_rect();
    ui.data_mut(|d| d.insert_temp(home(), rect));
}

/// Whether `id`, which draws a point as chosen, still has the keys that Delete goes to, taking them
/// back where nothing else has them (a menu, a button, a finished field): as the Mac's, whose first
/// responder those do not move. False once they went elsewhere (a press outside the inspector,
/// another widget), so that nothing is drawn as chosen which Delete would not remove.
pub fn keeps_keys(ui: &Ui, id: egui::Id) -> bool {
    let ctx = ui.ctx();
    // A press or a field of a question over it takes nothing from it.
    if super::controls::asking(ctx) {
        return true;
    }
    let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()));
    if let Some(Some(at)) = press {
        let kept: Option<Rect> = ctx.data(|d| d.get_temp(home()));
        let menu = at.y < super::window::MENU_BAR
            || ctx
                .layer_id_at(at)
                .is_some_and(|l| l.order >= egui::Order::Foreground);
        if !menu && !kept.is_some_and(|r| r.contains(at)) {
            return false;
        }
    }
    // A field typed in has Delete for its text.
    if ctx.text_edit_focused() {
        return true;
    }
    match ctx.memory(|m| m.focused()) {
        Some(focused) => focused == id,
        None => {
            ctx.memory_mut(|m| m.request_focus(id));
            true
        }
    }
}

/// What a widget with points says each time it is drawn, `chosen` being whether one is drawn as
/// chosen. While it has the keys the arrows are its own (`escape` too), and with a point chosen
/// Tab, so none of them carries the keys off and leaves the point to lose them. With none chosen
/// it keeps Delete and does nothing with it, as on the Mac: a second Delete never costs the cue.
pub fn holds_keys(ui: &Ui, id: egui::Id, chosen: bool, escape: bool) {
    let filter = egui::EventFilter {
        tab: chosen,
        horizontal_arrows: true,
        vertical_arrows: true,
        escape,
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
}

impl Graph<'_> {
    /// Draws it in `rect`; the points as an edit makes them, and how far the edit has got.
    pub fn show(&self, ui: &mut Ui, rect: Rect) -> Option<(Vec<CurvePoint>, Phase)> {
        let response = ui.interact(rect, self.id, Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Image, self.editable, self.name));
        let editable = self.editable && has_points(self.shape.kind);
        let held_id = self.id.with("held");
        // The chosen point by its time, so that an undo or another's edit never leaves Delete
        // on whichever point now has its old place in the list.
        let chosen_id = self.id.with("chosen");
        // Not drawn in the last pass (another cue, another tab), or locked: the drag is over and
        // nothing is chosen. Its release may never come.
        let pass = ui.ctx().cumulative_pass_nr();
        let drawn_id = self.id.with("drawn");
        let last: Option<u64> = ui.data(|d| d.get_temp(drawn_id));
        ui.data_mut(|d| {
            d.insert_temp(drawn_id, pass);
            if last.is_none_or(|last| last + 1 < pass) || !editable {
                d.remove::<Held>(held_id);
                d.remove::<f64>(chosen_id);
            }
        });
        if ui.data(|d| d.get_temp::<f64>(chosen_id)).is_some() && !keeps_keys(ui, self.id) {
            ui.data_mut(|d| d.remove::<f64>(chosen_id));
        }
        if !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()) {
            ui.data_mut(|d| d.remove::<Held>(held_id));
        }
        let held: Option<Held> = ui.data(|d| d.get_temp(held_id));
        let shown = held
            .as_ref()
            .map_or(self.shape.points.as_slice(), |h| &h.points);
        let at = |p: &CurvePoint| {
            pos2(
                rect.left() + p.t as f32 * rect.width(),
                rect.bottom() - p.v as f32 * rect.height(),
            )
        };
        let from = |pos: Pos2| CurvePoint {
            t: f64::from((pos.x - rect.left()) / rect.width().max(1.0)),
            v: f64::from((rect.bottom() - pos.y) / rect.height().max(1.0)),
        };
        let mut edit = None;
        if editable {
            // On the graph itself: not on a menu's item that lies over it.
            let pressed =
                response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
            let pointer = ui.input(|i| i.pointer.interact_pos());
            if pressed && let Some(pos) = pointer.filter(|p| rect.contains(*p)) {
                response.request_focus();
                let near = shown.iter().position(|p| at(p).distance(pos) <= GRAB);
                let taken = match near {
                    Some(i) => Some((shown.to_vec(), i)),
                    None => adding(from(pos), shown),
                };
                if let Some((points, i)) = taken {
                    let at = points.get(i).map(|p| p.t);
                    ui.data_mut(|d| {
                        if let Some(at) = at {
                            d.insert_temp(chosen_id, at);
                        }
                        d.insert_temp(
                            held_id,
                            Held {
                                points: points.clone(),
                                dragging: Some(i),
                            },
                        );
                    });
                    edit = Some((points, Phase::Began));
                }
            } else if let Some(mut held) = held.clone()
                && let Some(i) = held.dragging
            {
                if ui.input(|i| i.pointer.primary_released()) {
                    ui.data_mut(|d| d.remove::<Held>(held_id));
                    edit = Some((held.points, Phase::Ended));
                } else if let Some(pos) = pointer
                    && let Some(points) = moving(i, from(pos), &held.points)
                {
                    held.points.clone_from(&points);
                    let at = points.get(i).map(|p| p.t);
                    ui.data_mut(|d| {
                        if let Some(at) = at {
                            d.insert_temp(chosen_id, at);
                        }
                        d.insert_temp(held_id, held);
                    });
                    edit = Some((points, Phase::Moved));
                }
            }
            if response.has_focus()
                && !super::controls::keys_elsewhere(ui.ctx())
                && ui.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, Key::Delete)
                        || i.consume_key(egui::Modifiers::NONE, Key::Backspace)
                })
                && let Some(i) = place(ui.data(|d| d.get_temp(chosen_id)), &self.shape.points)
            {
                let mut points = self.shape.points.clone();
                points.remove(i);
                ui.data_mut(|d| d.remove::<f64>(chosen_id));
                edit = Some((points, Phase::Once));
            }
        }
        let points = edit.as_ref().map_or(shown, |(p, _)| p.as_slice());
        let shape = CurveShape {
            points: points.to_vec(),
            ..self.shape.clone()
        };
        let chosen = place(ui.data(|d| d.get_temp(chosen_id)), &shape.points).filter(|_| editable);
        holds_keys(ui, self.id, chosen.is_some(), false);
        let dragging = ui
            .data(|d| d.get_temp::<Held>(held_id))
            .and_then(|h| h.dragging);
        self.paint(ui, rect, &shape, chosen, dragging);
        edit
    }

    fn paint(
        &self,
        ui: &Ui,
        rect: Rect,
        shape: &CurveShape,
        chosen: Option<usize>,
        dragging: Option<usize>,
    ) {
        let painter = ui.painter_at(rect);
        let (ground, lines, labels) = if self.dark {
            (
                Color32::from_gray(30),
                Color32::BLACK,
                Color32::from_gray(215),
            )
        } else {
            (
                Color32::from_gray(48),
                Color32::from_gray(20),
                Color32::from_gray(215),
            )
        };
        painter.rect_filled(rect, 0, ground);
        let (columns, rows) = (10, 4);
        let stroke = Stroke::new(1.0, lines);
        for c in 0..=columns {
            let x = (rect.left() + rect.width() * c as f32 / columns as f32).round() + 0.5;
            painter.vline(x, rect.y_range(), stroke);
        }
        for r in 0..=rows {
            let y = (rect.top() + rect.height() * r as f32 / rows as f32).round() + 0.5;
            painter.hline(rect.x_range(), y, stroke);
        }
        if self.duration > 0.0 && rect.width() / columns as f32 >= 28.0 {
            for c in 0..columns {
                let seconds = self.duration * f64::from(c) / f64::from(columns);
                let x = rect.left() + rect.width() * c as f32 / columns as f32 + 3.0;
                let font = FontId::monospace(9.0);
                painter.text(
                    pos2(x, rect.top() + 3.0),
                    Align2::LEFT_TOP,
                    format!("{seconds:.1}"),
                    font,
                    labels,
                );
            }
        }
        let at = |t: f64, v: f64| {
            pos2(
                rect.left() + t as f32 * rect.width(),
                rect.bottom() - v as f32 * rect.height(),
            )
        };
        let (start, end) = if self.rising { (0.0, 1.0) } else { (1.0, 0.0) };
        if shape.kind == CurveType::Custom && !shape.points.is_empty() {
            // The curve passes near its points, not through them: a dashed line shows each pull.
            let knots: Vec<Pos2> = std::iter::once(at(0.0, start))
                .chain(shape.points.iter().map(|p| at(p.t, p.v)))
                .chain(std::iter::once(at(1.0, end)))
                .collect();
            painter.extend(Shape::dashed_line(
                &knots,
                Stroke::new(1.0, GUIDE),
                3.0,
                3.0,
            ));
        }
        let eval = eval(shape, self.rising);
        let steps = (rect.width() as usize).max(2);
        let line: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let t = i as f64 / steps as f64;
                at(t, eval.drawn(self.rising, t))
            })
            .collect();
        painter.add(Shape::line(line, Stroke::new(1.5, YELLOW)));
        if !has_points(shape.kind) {
            return;
        }
        for (i, p) in shape.points.iter().enumerate() {
            let centre = at(p.t, p.v);
            let big = chosen == Some(i);
            painter.circle_filled(centre, if big { 4.5 } else { 3.5 }, YELLOW);
            if big {
                painter.circle_stroke(centre, 4.5, Stroke::new(1.0, Color32::WHITE));
            }
        }
        if let Some(readout) = self.readout {
            if let Some(p) = chosen.and_then(|i| shape.points.get(i)) {
                let v = eval.drawn(self.rising, p.t);
                painter.circle_filled(at(p.t, v), 3.5, YELLOW);
                let words = painter.layout_no_wrap(
                    readout(p.t, v),
                    crate::ui::theme::semibold(10.0),
                    YELLOW,
                );
                let size = words.size();
                let x = (rect.center().x - size.x / 2.0).max(rect.left() + 2.0);
                let room = egui::Rect::from_min_size(pos2(x, rect.bottom() - 2.0 - size.y), size);
                painter.rect_filled(
                    room.expand2(egui::vec2(2.0, 0.0)),
                    0,
                    Color32::from_black_alpha(191),
                );
                painter.galley(room.min, words, YELLOW);
            }
            return;
        }
        // While a point is dragged: how far through the change it is, and when.
        if let Some(p) = dragging.and_then(|i| shape.points.get(i)) {
            let text = crate::strings::curve_readout(
                p.v * 100.0,
                &crate::times::precise(p.t * self.duration),
            );
            let centre = at(p.t, p.v);
            let below = centre.y - 24.0 < rect.top();
            let anchor = if below {
                Align2::CENTER_TOP
            } else {
                Align2::CENTER_BOTTOM
            };
            let y = if below {
                centre.y + 8.0
            } else {
                centre.y - 8.0
            };
            painter.text(
                pos2(centre.x, y),
                anchor,
                text,
                FontId::monospace(10.0),
                YELLOW,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn points_keep_their_order_and_stay_off_each_other() {
        let p = |t, v| CurvePoint { t, v };
        let (points, at) = adding(p(0.5, 2.0), &[p(0.2, 0.1), p(0.8, 0.9)]).unwrap();
        assert_eq!((at, points[1]), (1, p(0.5, 1.0)));
        assert!(adding(p(0.501, 0.5), &points).is_none());
        let moved = moving(1, p(0.95, 0.3), &points).unwrap();
        assert_eq!(moved[1], p(0.8 - GAP, 0.3));
        assert_eq!(mirrored(&[p(0.25, 0.4)]), [p(0.75, 0.4)]);
        let full = vec![p(0.5, 0.5); MAX_CURVE_POINTS];
        assert!(adding(p(0.1, 0.1), &full).is_none());
    }

    #[test]
    fn a_shape_on_the_falling_graph_starts_full_and_ends_silent() {
        let p = |t, v| CurvePoint { t, v };
        let shape = CurveShape {
            kind: CurveType::Linear,
            points: vec![p(0.5, 0.2)],
            ..CurveShape::default()
        };
        let falling = eval(&shape, false);
        assert_eq!(falling.drawn(false, 0.0), 1.0);
        assert!((falling.drawn(false, 0.5) - 0.2).abs() < 1e-9);
        assert_eq!(falling.drawn(false, 1.0), 0.0);
        let rising = eval(&shape, true);
        assert_eq!(
            (rising.drawn(true, 0.0), rising.drawn(true, 1.0)),
            (0.0, 1.0)
        );
    }

    #[test]
    fn a_point_with_no_room_between_its_neighbours_keeps_its_time() {
        let p = |t, v| CurvePoint { t, v };
        // Closer than the gap allows (as a show file may hold): there is no time to move it to.
        let points = [p(0.0005, 0.2), p(0.001, 0.4)];
        let moved = moving(0, p(0.5, 0.9), &points).unwrap();
        assert_eq!(moved[0], p(0.0005, 0.9));
    }
}
