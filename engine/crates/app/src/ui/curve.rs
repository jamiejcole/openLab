// SPDX-License-Identifier: GPL-3.0-or-later

//! A graph of a fade's shape over its duration: a grid with the time along the top and the curve
//! in yellow. A hand-drawn shape shows its points: a press takes one or adds one there, a drag
//! moves it, Delete removes the one taken last. With a [`Side`] the graph is one curve of a
//! playlist's crossfade: it takes a part of the time, and its ends can be dragged in it.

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
/// The room round a crossfade's graph, for the handles at its corners.
pub const MARGIN: f32 = 6.0;

/// What one curve of a playlist's crossfade adds to a graph. The press is shared by the two curves,
/// so the one that draws both says which of them it goes to ([`reach`]).
#[derive(Clone, Copy, Debug)]
pub struct Side {
    /// The part of the graph's time the curve takes, its level held before and after.
    pub span: (f64, f64),
    pub colour: Color32,
    /// Draws the grid and the times under its curve.
    pub ground: bool,
    /// Dotted while something of the other curve is chosen.
    pub dotted: bool,
    /// The press of this frame is this curve's.
    pub press: bool,
}

/// What of a graph is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Point(usize),
    /// The start or the end of a crossfade's curve.
    End(End),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Start,
    Finish,
}

/// What an edit of a graph changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Points(Vec<CurvePoint>),
    Span(f64, f64),
}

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
    /// The end a drag moves, and where the curve then is.
    end: Option<End>,
    span: (f64, f64),
}

/// The curve's `span` with `end` moved to `t`, a gap kept between its ends.
pub fn moved_end(span: (f64, f64), end: End, t: f64) -> (f64, f64) {
    let (from, to) = span;
    match end {
        End::Start => (t.min(to - GAP).max(0.0), to),
        End::Finish => (from, t.max(from + GAP).min(1.0)),
    }
}

/// Where the point `p` of a curve that takes `span` is drawn in `plot`.
fn location(plot: Rect, span: (f64, f64), p: CurvePoint) -> Pos2 {
    let t = span.0 + (span.1 - span.0) * p.t;
    pos2(
        plot.left() + t as f32 * plot.width(),
        plot.bottom() - p.v as f32 * plot.height(),
    )
}

/// The point of a curve that takes `span` under `pos`.
fn point_at(plot: Rect, span: (f64, f64), pos: Pos2) -> CurvePoint {
    let across = f64::from((pos.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
    CurvePoint {
        t: ((across - span.0) / (span.1 - span.0).max(GAP)).clamp(0.0, 1.0),
        v: f64::from((plot.bottom() - pos.y) / plot.height().max(1.0)).clamp(0.0, 1.0),
    }
}

/// Where the ends of a curve are: the start first.
fn ends(plot: Rect, span: (f64, f64), rising: bool) -> [(End, Pos2); 2] {
    let (first, last) = if rising { (0.0, 1.0) } else { (1.0, 0.0) };
    let at = |t, v| location(plot, span, CurvePoint { t, v });
    [(End::Start, at(0.0, first)), (End::Finish, at(1.0, last))]
}

/// The end of a curve a press at `pos` takes: near it, no point of the curve nearer.
fn end_at(
    plot: Rect,
    span: (f64, f64),
    rising: bool,
    shape: &CurveShape,
    pos: Pos2,
) -> Option<End> {
    let [a, b] = ends(plot, span, rising).map(|(end, at)| (end, at.distance(pos)));
    let (end, far) = if a.1 <= b.1 { a } else { b };
    let points = if has_points(shape.kind) {
        &shape.points[..]
    } else {
        &[]
    };
    let nearer = points
        .iter()
        .any(|p| location(plot, span, *p).distance(pos) < far);
    (far <= GRAB && !nearer).then_some(end)
}

/// How far a press at `pos` is from what it would take of one curve of a crossfade, an end or a
/// point before the curve itself (where a point would go); `None` when it is near none of them.
pub fn reach(
    plot: Rect,
    span: (f64, f64),
    rising: bool,
    shape: &CurveShape,
    pos: Pos2,
) -> Option<f32> {
    let marks = ends(plot, span, rising).map(|(_, at)| at);
    let points = if has_points(shape.kind) {
        &shape.points[..]
    } else {
        &[]
    };
    let near = marks
        .into_iter()
        .chain(points.iter().map(|p| location(plot, span, *p)))
        .map(|at| at.distance(pos))
        .fold(f32::INFINITY, f32::min);
    if near <= GRAB {
        return Some(near);
    }
    if !has_points(shape.kind) {
        return None;
    }
    let eval = eval(shape, rising);
    let line = (-6..=6)
        .map(|dx| {
            let t = point_at(plot, span, pos2(pos.x + dx as f32, pos.y)).t;
            let v = eval.drawn(rising, t);
            location(plot, span, CurvePoint { t, v }).distance(pos)
        })
        .fold(f32::INFINITY, f32::min);
    (line <= GRAB).then_some(GRAB + line)
}

/// What the graph `id` has chosen.
pub fn chosen(ctx: &egui::Context, id: Id, points: &[CurvePoint]) -> Option<Choice> {
    ctx.data(|d| {
        d.get_temp::<End>(id.with("chosen end"))
            .map(Choice::End)
            .or_else(|| place(d.get_temp(id.with("chosen")), points).map(Choice::Point))
    })
}

/// Chooses the point at time `t` of the graph `id`, which a typed time or level has moved.
pub fn choose_at(ctx: &egui::Context, id: Id, t: f64) {
    ctx.data_mut(|d| d.insert_temp(id.with("chosen"), t));
}

/// Lets go of what the graph `id` has chosen.
pub fn forget(ctx: &egui::Context, id: Id) {
    ctx.data_mut(|d| {
        d.remove::<f64>(id.with("chosen"));
        d.remove::<End>(id.with("chosen end"));
    });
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
    /// One curve of a playlist's crossfade; `None` for a graph of its own.
    pub side: Option<Side>,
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
    /// Draws it in `rect`; what an edit makes of the points or of where the curve is, and how far
    /// the edit has got.
    pub fn show(&self, ui: &mut Ui, rect: Rect) -> Option<(Change, Phase)> {
        let (area, sense) = match self.side {
            // The two curves share their presses: neither takes the pointer by itself.
            Some(_) => (rect.expand(MARGIN), Sense::focusable_noninteractive()),
            None => (rect, Sense::click_and_drag()),
        };
        let response = ui.interact(area, self.id, sense);
        response.widget_info(|| WidgetInfo::labeled(Role::Image, self.editable, self.name));
        let points_editable = self.editable && has_points(self.shape.kind);
        let held_id = self.id.with("held");
        // The chosen point by its time, so that an undo or another's edit never leaves Delete
        // on whichever point now has its old place in the list.
        let chosen_id = self.id.with("chosen");
        let end_id = self.id.with("chosen end");
        // Not drawn in the last pass (another cue, another tab), or locked: the drag is over and
        // nothing is chosen. Its release may never come.
        let pass = ui.ctx().cumulative_pass_nr();
        let drawn_id = self.id.with("drawn");
        let last: Option<u64> = ui.data(|d| d.get_temp(drawn_id));
        ui.data_mut(|d| {
            d.insert_temp(drawn_id, pass);
            if last.is_none_or(|last| last + 1 < pass) || !self.editable {
                d.remove::<Held>(held_id);
                d.remove::<f64>(chosen_id);
                d.remove::<End>(end_id);
            } else if !points_editable {
                d.remove::<f64>(chosen_id);
            }
        });
        if ui
            .data(|d| d.get_temp::<f64>(chosen_id).is_some() || d.get_temp::<End>(end_id).is_some())
            && !keeps_keys(ui, self.id)
        {
            forget(ui.ctx(), self.id);
        }
        if !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()) {
            ui.data_mut(|d| d.remove::<Held>(held_id));
        }
        let held: Option<Held> = ui.data(|d| d.get_temp(held_id));
        let shown = held
            .as_ref()
            .map_or(self.shape.points.as_slice(), |h| &h.points);
        let stored_span = self.side.map_or((0.0, 1.0), |s| s.span);
        let span = held.as_ref().map_or(stored_span, |h| h.span);
        let mut edit = None;
        if self.editable {
            // On the graph itself: not on a menu's item that lies over it.
            let pressed = match self.side {
                Some(side) => side.press,
                None => {
                    response.is_pointer_button_down_on()
                        && ui.input(|i| i.pointer.primary_pressed())
                }
            };
            let pointer = ui.input(|i| i.pointer.interact_pos());
            if pressed && let Some(pos) = pointer.filter(|p| area.contains(*p)) {
                response.request_focus();
                let end = self
                    .side
                    .and_then(|_| end_at(rect, span, self.rising, self.shape, pos));
                if let Some(end) = end {
                    ui.data_mut(|d| {
                        d.remove::<f64>(chosen_id);
                        d.insert_temp(end_id, end);
                        let points = shown.to_vec();
                        d.insert_temp(
                            held_id,
                            Held {
                                points,
                                dragging: None,
                                end: Some(end),
                                span,
                            },
                        );
                    });
                    edit = Some((Change::Span(span.0, span.1), Phase::Began));
                } else if points_editable {
                    let near = shown
                        .iter()
                        .position(|p| location(rect, span, *p).distance(pos) <= GRAB);
                    let taken = match near {
                        Some(i) => Some((shown.to_vec(), i)),
                        None => adding(point_at(rect, span, pos), shown),
                    };
                    if let Some((points, i)) = taken {
                        let at = points.get(i).map(|p| p.t);
                        ui.data_mut(|d| {
                            d.remove::<End>(end_id);
                            if let Some(at) = at {
                                d.insert_temp(chosen_id, at);
                            }
                            d.insert_temp(
                                held_id,
                                Held {
                                    points: points.clone(),
                                    dragging: Some(i),
                                    end: None,
                                    span,
                                },
                            );
                        });
                        edit = Some((Change::Points(points), Phase::Began));
                    }
                }
            } else if let Some(mut held) = held.clone() {
                let released = ui.input(|i| i.pointer.primary_released());
                if released {
                    ui.data_mut(|d| d.remove::<Held>(held_id));
                }
                if let Some(end) = held.end {
                    if released {
                        edit = Some((Change::Span(held.span.0, held.span.1), Phase::Ended));
                    } else if let Some(pos) = pointer {
                        let across = f64::from((pos.x - rect.left()) / rect.width().max(1.0))
                            .clamp(0.0, 1.0);
                        let new = moved_end(held.span, end, across);
                        if new != held.span {
                            held.span = new;
                            ui.data_mut(|d| d.insert_temp(held_id, held));
                            edit = Some((Change::Span(new.0, new.1), Phase::Moved));
                        }
                    }
                } else if let Some(i) = held.dragging {
                    if released {
                        edit = Some((Change::Points(held.points), Phase::Ended));
                    } else if let Some(pos) = pointer
                        && let Some(points) =
                            moving(i, point_at(rect, held.span, pos), &held.points)
                    {
                        held.points.clone_from(&points);
                        let at = points.get(i).map(|p| p.t);
                        ui.data_mut(|d| {
                            if let Some(at) = at {
                                d.insert_temp(chosen_id, at);
                            }
                            d.insert_temp(held_id, held);
                        });
                        edit = Some((Change::Points(points), Phase::Moved));
                    }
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
                edit = Some((Change::Points(points), Phase::Once));
            }
        }
        let points = match &edit {
            Some((Change::Points(points), _)) => points.as_slice(),
            _ => shown,
        };
        let span = match &edit {
            Some((Change::Span(from, to), _)) => (*from, *to),
            _ => span,
        };
        let shape = CurveShape {
            points: points.to_vec(),
            ..self.shape.clone()
        };
        let choice = chosen(ui.ctx(), self.id, &shape.points).filter(|c| match c {
            Choice::Point(_) => points_editable,
            Choice::End(_) => self.editable,
        });
        holds_keys(ui, self.id, choice.is_some(), false);
        let dragging = ui
            .data(|d| d.get_temp::<Held>(held_id))
            .and_then(|h| h.dragging);
        match self.side {
            Some(side) => self.paint_side(ui, rect, &shape, span, choice, side),
            None => {
                let point = match choice {
                    Some(Choice::Point(i)) => Some(i),
                    _ => None,
                };
                self.paint(ui, rect, &shape, point, dragging);
            }
        }
        edit
    }

    /// The dark ground with its grid and the times along the top.
    fn ground(&self, painter: &egui::Painter, rect: Rect) {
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
    }

    /// One curve of a crossfade: its level held on either side of it, the area under it lightly
    /// in its colour, a ring at each end and its points. Drawn whole in Show Mode too.
    fn paint_side(
        &self,
        ui: &Ui,
        rect: Rect,
        shape: &CurveShape,
        span: (f64, f64),
        choice: Option<Choice>,
        side: Side,
    ) {
        let mut painter = ui.painter_at(rect.expand(MARGIN));
        painter.set_opacity(1.0);
        if side.ground {
            self.ground(&painter, rect);
        }
        let at = |t: f64, v: f64| location(rect, span, CurvePoint { t, v });
        let [(_, first), (_, last)] = ends(rect, span, self.rising);
        if shape.kind == CurveType::Custom && !shape.points.is_empty() {
            let knots: Vec<Pos2> = std::iter::once(first)
                .chain(shape.points.iter().map(|p| at(p.t, p.v)))
                .chain(std::iter::once(last))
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
        let mut line = vec![pos2(rect.left(), first.y)];
        line.extend((0..=steps).map(|i| {
            let t = i as f64 / steps as f64;
            at(t, eval.drawn(self.rising, t))
        }));
        line.push(pos2(rect.right(), last.y));
        let mut fill = egui::Mesh::default();
        let tint = side.colour.gamma_multiply(0.18);
        for pair in line.windows(2) {
            let [a, b] = pair else { continue };
            let n = fill.vertices.len() as u32;
            for p in [pos2(a.x, rect.bottom()), *a, *b, pos2(b.x, rect.bottom())] {
                fill.colored_vertex(p, tint);
            }
            fill.add_triangle(n, n + 1, n + 2);
            fill.add_triangle(n, n + 2, n + 3);
        }
        painter.add(fill);
        let stroke = Stroke::new(1.5, side.colour);
        if side.dotted {
            painter.extend(Shape::dashed_line(&line, stroke, 1.5, 3.0));
        } else {
            painter.add(Shape::line(line, stroke));
        }
        for (end, centre) in ends(rect, span, self.rising) {
            let filled = if choice == Some(Choice::End(end)) {
                side.colour
            } else {
                Color32::from_gray(30)
            };
            painter.circle(centre, 4.0, filled, Stroke::new(2.0, side.colour));
        }
        if !has_points(shape.kind) {
            return;
        }
        for (i, p) in shape.points.iter().enumerate() {
            let big = choice == Some(Choice::Point(i));
            painter.circle_filled(at(p.t, p.v), if big { 4.5 } else { 3.5 }, side.colour);
            if big {
                painter.circle_stroke(at(p.t, p.v), 4.5, Stroke::new(1.0, Color32::WHITE));
            }
        }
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
        self.ground(&painter, rect);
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
