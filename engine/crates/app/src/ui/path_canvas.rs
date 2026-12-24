// SPDX-License-Identifier: GPL-3.0-or-later

//! The canvas a Fade's path is drawn on: the box with its axes, the path with its points and the
//! marks of its direction, and the tools that edit it with the pointer and the keys. The target's
//! picture is not drawn. It looks the same in light and dark, as on the Mac. It keeps the tool,
//! the view and the chosen points; each edit it makes is given back as the whole list of points.

use eframe::egui::{
    self, Align2, Color32, Event, FontId, Key, Modifiers, Painter, PointerButton, Pos2, Rect,
    Response, Role, Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{FadePath, MAX_PATH_POINTS, Pair};

use super::theme;
use crate::fade_path::{self as rules, Change, bounds, coordinates, tidied};
use crate::strings;

const BOX_FILL: Color32 = Color32::from_rgb(19, 32, 70);
const BOX_EDGE: Color32 = Color32::from_rgb(93, 116, 199);
const BOX_TEXT: Color32 = Color32::from_rgb(107, 128, 219);
const LINE: Color32 = Color32::from_rgb(255, 237, 0);
const START: Color32 = Color32::from_rgb(26, 242, 26);
const END: Color32 = Color32::from_rgb(255, 26, 13);
const HOME: Color32 = Color32::from_rgb(184, 189, 199);
const INSERT: Color32 = Color32::from_rgb(89, 242, 255);
const MERGE: Color32 = Color32::from_rgb(26, 217, 26);
const SEVERAL: Color32 = Color32::from_rgb(191, 184, 102);

/// How far from a point a press may be and still take it.
const REACH: f64 = 8.0;
/// The room at the left for the tools, and at the top for the origin's pop-up: the box is fitted
/// beside and under them, so they never cover it.
pub const TOOLS_W: f32 = 40.0;
const STRIP_H: f32 = 24.0;
/// How far the view zooms, the box fitted being 1.
const ZOOM: std::ops::RangeInclusive<f64> = 0.25..=16.0;
/// The most direction marks drawn, however long the path is on the screen.
const MOST_MARKS: usize = 400;
/// The chosen points' boxes.
pub const FIELD_W: f32 = 64.0;
pub const FIELD_H: f32 = 22.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Draw,
    Circle,
}

/// What the pointer is dragging.
#[derive(Debug)]
enum Drag {
    /// The chosen points: where they all were, and where the press was.
    Points {
        were: Vec<Pair>,
        from: Pos2,
        moved: bool,
    },
    /// A box round points, added to those chosen before it.
    Around {
        from: Pos2,
        to: Pos2,
        base: Vec<usize>,
    },
    Ring {
        from: Pos2,
        to: Pos2,
        from_centre: bool,
    },
    View {
        from: Pos2,
        pan: [f64; 2],
    },
}

/// What the operator did with the canvas.
#[derive(Debug, PartialEq)]
pub enum Made {
    /// A drag of points begins: its moves are one undo step.
    Began,
    /// The path's points, whole; `drag`: a move of the drag under way.
    Points { points: Vec<Pair>, drag: bool },
    /// The path is as long as one may be.
    Full,
}

#[derive(Debug)]
pub struct Canvas {
    pub tool: Tool,
    zoom: f64,
    pan: [f64; 2],
    /// The chosen points, in the order of the path.
    chosen: Vec<usize>,
    drag: Option<Drag>,
    /// When and where the draw tool was last pressed, to know a double click by.
    pressed: Option<(f64, Pos2)>,
    /// It has the window's keys.
    keys: bool,
    /// It was drawn since the last frame ended.
    drawn: bool,
    /// Every point is to be chosen when it is next drawn.
    choose_all: bool,
    /// The next showing opens with the whole path in view.
    fit: bool,
    /// A menu was open when the canvas was last drawn.
    menu: bool,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            tool: Tool::Select,
            zoom: 1.0,
            pan: [0.0; 2],
            fit: true,
            menu: false,
            chosen: Vec::new(),
            drag: None,
            pressed: None,
            keys: false,
            drawn: false,
            choose_all: false,
        }
    }
}

/// The room the box is fitted and centred in.
fn room(rect: Rect) -> Rect {
    let left = TOOLS_W.min(rect.width());
    let top = STRIP_H.min(rect.height() / 2.0);
    Rect::from_min_max(rect.min + vec2(left, top), rect.max)
}

/// The path's values as places on the canvas. In whole precision: a point may be a hundred
/// million points of the screen away.
#[derive(Clone, Copy, Debug)]
struct View {
    /// Where the box's middle is drawn, and what that is on the path's axes.
    middle: [f64; 2],
    centre: Pair,
    scale: f64,
}

impl View {
    fn of(rect: Rect, path: &FadePath, zoom: f64, pan: [f64; 2]) -> Self {
        let room = room(rect);
        let (w, h) = (
            f64::from(room.width().max(1.0)),
            f64::from(room.height().max(1.0)),
        );
        let fit = (h * 0.89 / path.height.max(1.0)).min(w * 0.8 / path.width.max(1.0));
        let middle = room.center();
        Self {
            middle: [f64::from(middle.x) + pan[0], f64::from(middle.y) + pan[1]],
            centre: rules::box_centre(path),
            scale: (fit * zoom).max(1e-6),
        }
    }

    fn at(&self, p: Pair) -> [f64; 2] {
        [
            self.middle[0] + (p.x - self.centre.x) * self.scale,
            self.middle[1] - (p.y - self.centre.y) * self.scale,
        ]
    }

    fn value(&self, at: Pos2) -> Pair {
        tidied(Pair {
            x: self.centre.x + (f64::from(at.x) - self.middle[0]) / self.scale,
            y: self.centre.y - (f64::from(at.y) - self.middle[1]) / self.scale,
        })
    }
}

/// The zoom and place a path opens at: the box fitted; where the path runs outside what that
/// shows, far enough out and across to hold the box and the whole path, past the least zoom too.
fn whole(rect: Rect, path: &FadePath) -> (f64, [f64; 2]) {
    let view = View::of(rect, path, 1.0, [0.0; 2]);
    let room = room(rect);
    let track = rules::track(&path.points, path.smooth);
    let line = track.points().iter().map(|p| Pair { x: p[0], y: p[1] });
    // Kept in from the edges by a mark's size.
    let near = room.shrink(6.0);
    if (line.clone()).all(|p| near.contains(point(view.at(p)))) {
        return (1.0, [0.0; 2]);
    }
    let (c, w, h) = (view.centre, path.width / 2.0, path.height / 2.0);
    let corners = [(-w, -h), (w, h)].map(|(x, y)| Pair {
        x: c.x + x,
        y: c.y + y,
    });
    let Some((least, most)) = bounds(line.chain(corners)) else {
        return (1.0, [0.0; 2]);
    };
    let fits = |side: f32, share: f64, long: f64| {
        f64::from(side.max(1.0)) * share / long.max(1.0) / view.scale
    };
    let zoom = fits(room.width(), 0.8, most.x - least.x)
        .min(fits(room.height(), 0.89, most.y - least.y))
        .min(1.0);
    let scale = View::of(rect, path, zoom, [0.0; 2]).scale;
    let pan = [
        (c.x - (least.x + most.x) / 2.0) * scale,
        ((least.y + most.y) / 2.0 - c.y) * scale,
    ];
    (zoom, pan)
}

/// Where the chosen points' X and Y boxes stand on the canvas.
pub fn fields_room(rect: Rect) -> Rect {
    let size = vec2(2.0 * FIELD_W + 8.0, FIELD_H);
    Rect::from_min_size(rect.right_bottom() - vec2(8.0, 8.0) - size, size)
}

fn point(p: [f64; 2]) -> Pos2 {
    #[allow(clippy::cast_possible_truncation)]
    pos2(p[0] as f32, p[1] as f32)
}

/// How far a wheel was turned as the Mac counts it: a notch one step, a trackpad's points each
/// one.
fn wheel_steps(event: &Event) -> f32 {
    match event {
        Event::MouseWheel { delta, .. } => delta.x + delta.y,
        _ => 0.0,
    }
}

/// Where the point nearest `at` is in the list, if one is within reach; of two as near, the later
/// one, which is drawn over the other.
fn hit(points: &[Pair], view: &View, at: Pos2) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, p) in points.iter().enumerate() {
        let q = view.at(*p);
        let away = (q[0] - f64::from(at.x)).hypot(q[1] - f64::from(at.y));
        if away <= REACH && best.is_none_or(|(_, least)| away <= least) {
            best = Some((i, away));
        }
    }
    best.map(|(i, _)| i)
}

impl Canvas {
    /// Another Fade is shown: its own points are chosen from now on.
    pub fn forget(&mut self) {
        self.drag = None;
        self.chosen.clear();
        self.fit = true;
    }

    pub fn use_tool(&mut self, tool: Tool) {
        if self.tool != tool {
            self.tool = tool;
            self.drag = None;
            self.pressed = None;
        }
    }

    /// A path opened further out than the least zoom steps back in from where it is.
    pub fn zoom_by(&mut self, factor: f64) {
        let least = ZOOM.start().min(self.zoom);
        self.zoom = (self.zoom * factor).clamp(least, *ZOOM.end());
    }

    /// The chosen points of a path of `count`.
    pub fn chosen(&self, count: usize) -> Vec<usize> {
        let there = self.chosen.iter().copied().filter(|i| *i < count);
        there.collect()
    }

    pub fn choose(&mut self, mut points: Vec<usize>) {
        points.sort_unstable();
        points.dedup();
        self.chosen = points;
    }

    /// Chooses every point, if the canvas has the keys.
    pub fn select_all(&mut self) -> bool {
        self.choose_all |= self.keys;
        self.keys
    }

    /// The window was drawn: a canvas not in it has no keys, and nothing is dragged on it.
    pub fn frame_ended(&mut self) {
        if !std::mem::take(&mut self.drawn) {
            self.keys = false;
            self.choose_all = false;
            self.drag = None;
        }
    }

    /// Draws the canvas in `response`'s place and takes what is done on it. `home`: where the
    /// Fade's target stands, for one that has a target. While `locked` nothing is edited.
    pub fn show(
        &mut self,
        ui: &Ui,
        response: &Response,
        path: &FadePath,
        home: Option<Pair>,
        locked: bool,
    ) -> Vec<Made> {
        let rect = response.rect;
        self.drawn = true;
        response.widget_info(|| WidgetInfo::labeled(Role::Image, !locked, strings::PATH_CANVAS));
        let mut points = path.points.clone();
        self.chosen.retain(|i| *i < points.len());
        if locked {
            self.drag = None;
        }
        if std::mem::take(&mut self.fit) {
            (self.zoom, self.pan) = whole(rect, path);
        }
        if !self.chosen.is_empty() && !super::curve::keeps_keys(ui, response.id) {
            self.chosen.clear();
        }
        self.scroll(ui, response);
        let mut made = Vec::new();
        self.pointer(ui, response, path, &mut points, locked, &mut made);
        self.keys(ui, response, &mut points, locked, &mut made);
        self.chosen.retain(|i| *i < points.len());
        super::curve::holds_keys(ui, response.id, !self.chosen.is_empty(), true);
        self.menu = eframe::egui::Popup::is_any_open(ui.ctx());
        let shown = FadePath {
            points,
            ..path.clone()
        };
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|at| rect.contains(*at) && ui.rect_contains_pointer(rect) && !locked);
        self.paint(&ui.painter_at(rect), rect, &shown, home, pointer, {
            ui.input(|i| i.modifiers.alt)
        });
        made
    }

    /// A scroll moves the view; with Alt it zooms, as a pinch and Ctrl with the wheel do.
    fn scroll(&mut self, ui: &Ui, response: &Response) {
        if !response.contains_pointer() {
            return;
        }
        let (by, zoom, alt, turned) = ui.input(|i| {
            let turned: f32 = i.events.iter().map(wheel_steps).sum();
            let by = i.smooth_scroll_delta;
            (by, i.zoom_delta(), i.modifiers.alt, turned)
        });
        if zoom != 1.0 {
            self.zoom_by(f64::from(zoom));
        } else if alt {
            if turned != 0.0 {
                self.zoom_by((f64::from(turned) * 0.02).clamp(-3.0, 3.0).exp());
            }
        } else {
            self.pan[0] += f64::from(by.x);
            self.pan[1] += f64::from(by.y);
        }
    }

    fn pointer(
        &mut self,
        ui: &Ui,
        response: &Response,
        path: &FadePath,
        points: &mut Vec<Pair>,
        locked: bool,
        made: &mut Vec<Made>,
    ) {
        let on =
            response.is_pointer_button_down_on() || response.clicked() || response.middle_clicked();
        let (events, modifiers, now, down) = ui.input(|i| {
            let events: Vec<Event> = i
                .events
                .iter()
                .filter(|e| matches!(e, Event::PointerButton { .. } | Event::PointerMoved(_)))
                .cloned()
                .collect();
            (events, i.modifiers, i.time, i.pointer.any_down())
        });
        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers,
                } if on && response.rect.contains(pos) => {
                    response.request_focus();
                    if locked {
                        continue;
                    }
                    self.drag = None;
                    match button {
                        PointerButton::Primary => {
                            let view = View::of(response.rect, path, self.zoom, self.pan);
                            let again = self.pressed_again(ui, pos, now);
                            self.press(&view, path, points, (pos, modifiers, again), made);
                        }
                        PointerButton::Middle => {
                            self.drag = Some(Drag::View {
                                from: pos,
                                pan: self.pan,
                            });
                        }
                        _ => {}
                    }
                }
                Event::PointerMoved(pos) if !locked => {
                    let view = View::of(response.rect, path, self.zoom, self.pan);
                    self.moved(&view, points, pos, modifiers, made);
                }
                Event::PointerButton {
                    pos,
                    pressed: false,
                    ..
                } => {
                    if !locked {
                        let view = View::of(response.rect, path, self.zoom, self.pan);
                        self.moved(&view, points, pos, modifiers, made);
                        self.released(&view, points, made);
                    }
                    self.drag = None;
                }
                _ => {}
            }
        }
        // A press whose release never came: the drag ends where it is.
        if !down {
            self.drag = None;
        }
    }

    /// Whether this press is the second of a double click with the draw tool.
    fn pressed_again(&mut self, ui: &Ui, at: Pos2, now: f64) -> bool {
        let (delay, reach) = ui.ctx().options(|o| {
            (
                o.input_options.max_double_click_delay,
                o.input_options.max_click_dist,
            )
        });
        let again = self
            .pressed
            .is_some_and(|(then, was)| now - then < delay && was.distance(at) <= reach);
        self.pressed = (!again).then_some((now, at));
        again
    }

    fn press(
        &mut self,
        view: &View,
        path: &FadePath,
        points: &mut Vec<Pair>,
        (at, modifiers, again): (Pos2, Modifiers, bool),
        made: &mut Vec<Made>,
    ) {
        match self.tool {
            Tool::Select => {
                let extend = modifiers.shift || modifiers.command;
                match hit(points, view, at) {
                    Some(i) if extend => {
                        let mut chosen = self.chosen.clone();
                        if chosen.contains(&i) {
                            chosen.retain(|c| *c != i);
                        } else {
                            chosen.push(i);
                        }
                        self.choose(chosen);
                    }
                    Some(i) => {
                        if !self.chosen.contains(&i) {
                            self.choose(vec![i]);
                        }
                        self.drag = Some(Drag::Points {
                            were: points.clone(),
                            from: at,
                            moved: false,
                        });
                    }
                    None => {
                        if !extend {
                            self.chosen.clear();
                        }
                        self.drag = Some(Drag::Around {
                            from: at,
                            to: at,
                            base: self.chosen.clone(),
                        });
                    }
                }
            }
            // The first click of the pair put the last point in.
            Tool::Draw if again => self.use_tool(Tool::Select),
            Tool::Draw if points.len() >= MAX_PATH_POINTS => made.push(Made::Full),
            Tool::Draw => {
                let on_path = modifiers
                    .alt
                    .then(|| rules::nearest(view.value(at), points, path.smooth))
                    .flatten();
                let (place, i) = match on_path {
                    Some((place, i)) => (tidied(place), i.min(points.len())),
                    None => (view.value(at), points.len()),
                };
                points.insert(i, place);
                made.push(Made::Points {
                    points: points.clone(),
                    drag: false,
                });
                self.choose(vec![i]);
            }
            Tool::Circle => {
                self.drag = Some(Drag::Ring {
                    from: at,
                    to: at,
                    from_centre: modifiers.alt,
                });
            }
        }
    }

    fn moved(
        &mut self,
        view: &View,
        points: &mut Vec<Pair>,
        at: Pos2,
        modifiers: Modifiers,
        made: &mut Vec<Made>,
    ) {
        match &mut self.drag {
            Some(Drag::Points { were, from, moved }) => {
                if !*moved && at == *from {
                    return;
                }
                if !std::mem::replace(moved, true) {
                    made.push(Made::Began);
                }
                let mut dx = f64::from(at.x - from.x) / view.scale;
                let mut dy = -f64::from(at.y - from.y) / view.scale;
                if modifiers.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                let mut next = were.clone();
                for i in &self.chosen {
                    if let Some(p) = next.get_mut(*i) {
                        *p = tidied(Pair {
                            x: p.x + dx,
                            y: p.y + dy,
                        });
                    }
                }
                if next != *points {
                    points.clone_from(&next);
                    made.push(Made::Points {
                        points: next,
                        drag: true,
                    });
                }
            }
            Some(Drag::Around { from, to, base }) => {
                *to = at;
                let around = Rect::from_two_pos(*from, at);
                let mut chosen = base.clone();
                chosen.extend(
                    points
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| around.contains(point(view.at(**p))))
                        .map(|(i, _)| i),
                );
                self.choose(chosen);
            }
            Some(Drag::Ring { to, .. }) => *to = at,
            Some(Drag::View { from, pan }) => {
                self.pan = [
                    pan[0] + f64::from(at.x - from.x),
                    pan[1] + f64::from(at.y - from.y),
                ];
            }
            None => {}
        }
    }

    fn released(&mut self, view: &View, points: &mut Vec<Pair>, made: &mut Vec<Made>) {
        if let Some(Drag::Ring {
            from,
            to,
            from_centre,
        }) = self.drag
            && from.distance(to) >= 3.0
        {
            let ring = rules::ring(view.value(from), view.value(to), from_centre);
            *points = ring.into_iter().map(tidied).collect();
            self.chosen.clear();
            made.push(Made::Points {
                points: points.clone(),
                drag: false,
            });
        }
    }

    fn keys(
        &mut self,
        ui: &Ui,
        response: &Response,
        points: &mut Vec<Pair>,
        locked: bool,
        made: &mut Vec<Made>,
    ) {
        let front = ui.input(|i| i.viewport().focused).unwrap_or(true);
        self.keys = response.has_focus() && front && !locked;
        if !self.keys || super::controls::keys_elsewhere(ui.ctx()) {
            self.choose_all = false;
            return;
        }
        if std::mem::take(&mut self.choose_all) {
            self.chosen = (0..points.len()).collect();
        }
        let pressed: Vec<(Key, Modifiers)> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, modifiers) in pressed {
            let step = if modifiers.shift { 10.0 } else { 1.0 };
            match key {
                Key::Delete | Key::Backspace if !self.chosen.is_empty() => {
                    let gone = std::mem::take(&mut self.chosen);
                    let mut i = 0..;
                    points.retain(|_| i.next().is_none_or(|i| !gone.contains(&i)));
                    made.push(Made::Points {
                        points: points.clone(),
                        drag: false,
                    });
                }
                // Not the Escape that closed a menu.
                Key::Escape if !self.menu => self.chosen.clear(),
                Key::ArrowLeft if modifiers.alt => self.nudge(points, (-step, 0.0), made),
                Key::ArrowRight if modifiers.alt => self.nudge(points, (step, 0.0), made),
                Key::ArrowLeft | Key::ArrowRight => {
                    let Some(last) = points.len().checked_sub(1) else {
                        continue;
                    };
                    let next = match (self.chosen.last(), key) {
                        (Some(i), Key::ArrowRight) => (i + 1).min(last),
                        (Some(i), _) => i.saturating_sub(1),
                        (None, Key::ArrowRight) => 0,
                        (None, _) => last,
                    };
                    self.chosen = vec![next];
                }
                Key::ArrowUp => self.nudge(points, (0.0, step), made),
                Key::ArrowDown => self.nudge(points, (0.0, -step), made),
                _ => {}
            }
        }
    }

    fn nudge(&self, points: &mut [Pair], by: (f64, f64), made: &mut Vec<Made>) {
        if self.chosen.is_empty() {
            return;
        }
        for i in &self.chosen {
            if let Some(p) = points.get_mut(*i) {
                *p = tidied(Pair {
                    x: p.x + by.0,
                    y: p.y + by.1,
                });
            }
        }
        made.push(Made::Points {
            points: points.to_vec(),
            drag: false,
        });
    }

    /// `points` with `change` made to the chosen ones.
    pub fn changed(&self, change: Change, points: &[Pair]) -> Vec<Pair> {
        let mut points = points.to_vec();
        rules::apply(change, &mut points, &self.chosen);
        points
    }

    fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        path: &FadePath,
        home: Option<Pair>,
        pointer: Option<Pos2>,
        alt: bool,
    ) {
        let view = View::of(rect, path, self.zoom, self.pan);
        painter.rect_filled(rect, 0, Color32::BLACK);
        paint_box(painter, path, &view);
        let track = rules::track(&path.points, path.smooth);
        if path.points.len() > 1 {
            let drawn = |p: &[f64; 2]| view.at(Pair { x: p[0], y: p[1] });
            let line: Vec<[f64; 2]> = track.points().iter().map(drawn).collect();
            for run in seen(&line, rect) {
                painter.add(Shape::line(run, Stroke::new(1.5, LINE)));
            }
            let mark = Stroke::new(1.2, LINE.gamma_multiply(0.75));
            for arrow in marks(&line, path.smooth && path.points.len() > 2, rect) {
                painter.add(Shape::line(arrow.map(point).to_vec(), mark));
            }
        }
        if let Some(home) = home {
            let at = view.at(home);
            if path.merge > 0.0 && path.points.len() > 1 {
                let [x, y] = track.at(path.merge);
                let line = [at, view.at(Pair { x, y })];
                dashed(painter, rect, &line, (5.0, 3.0), Stroke::new(1.2, MERGE));
            }
            let (at, stroke) = (point(at), Stroke::new(1.2, HOME));
            painter.circle_stroke(at, 5.0, stroke);
            for way in [
                vec2(0.0, 1.0),
                vec2(0.0, -1.0),
                vec2(1.0, 0.0),
                vec2(-1.0, 0.0),
            ] {
                painter.line_segment([at + way * 5.0, at + way * 8.0], stroke);
            }
        }
        let near = rect.expand(20.0);
        for (i, p) in path.points.iter().enumerate() {
            let at = point(view.at(*p));
            if near.contains(at) {
                let last = i > 0 && i + 1 == path.points.len();
                paint_point(painter, at, (i == 0, last), self.chosen.contains(&i));
            }
        }
        self.paint_drag(painter, rect, &view);
        self.paint_chosen(painter, rect, path, &view, pointer, alt);
    }

    fn paint_drag(&self, painter: &Painter, rect: Rect, view: &View) {
        match &self.drag {
            Some(Drag::Around { from, to, .. }) => {
                let around = Rect::from_two_pos(*from, *to);
                let stroke = Stroke::new(1.0, Color32::from_white_alpha(204));
                outline(painter, rect, around.min, around.max, stroke);
            }
            Some(Drag::Ring {
                from,
                to,
                from_centre,
            }) => {
                let ring = rules::ring(view.value(*from), view.value(*to), *from_centre);
                let ring: Vec<[f64; 2]> = ring.into_iter().map(|p| view.at(p)).collect();
                let stroke = Stroke::new(1.0, LINE.gamma_multiply(0.7));
                dashed(painter, rect, &ring, (3.0, 3.0), stroke);
            }
            _ => {}
        }
    }

    /// What is drawn over the points: the box round several chosen ones, the value of one alone,
    /// and under the pointer its place and, with Alt and the draw tool, where a point would go in.
    fn paint_chosen(
        &self,
        painter: &Painter,
        rect: Rect,
        path: &FadePath,
        view: &View,
        pointer: Option<Pos2>,
        alt: bool,
    ) {
        let points = &path.points;
        let boxes = (!self.chosen.is_empty()).then(|| fields_room(rect));
        let mut chosen = self.chosen.iter().filter_map(|i| points.get(*i).copied());
        let mut alone = None;
        if self.chosen.len() > 1 {
            if let Some((least, most)) = bounds(chosen) {
                let min = point(view.at(Pair {
                    x: least.x,
                    y: most.y,
                })) - vec2(8.0, 8.0);
                let max = point(view.at(Pair {
                    x: most.x,
                    y: least.y,
                })) + vec2(8.0, 8.0);
                let stroke = Stroke::new(1.0, SEVERAL.gamma_multiply(0.9));
                outline(painter, rect, min, max, stroke);
                for corner in [min, pos2(max.x, min.y), pos2(min.x, max.y), max] {
                    let square = Rect::from_center_size(corner, vec2(6.0, 6.0));
                    painter.rect_filled(square, 0, LINE);
                }
            }
        } else if let Some(p) = chosen.next() {
            let at = point(view.at(p));
            readout(painter, rect, boxes, p, at, vec2(12.0, -6.0));
            alone = Some(at);
        }
        // A lone chosen point under the pointer says the same.
        let Some(at) = pointer.filter(|at| alone.is_none_or(|p| p.distance(*at) >= 80.0)) else {
            return;
        };
        if self.tool == Tool::Draw
            && alt
            && let Some((place, _)) = rules::nearest(view.value(at), points, path.smooth)
        {
            let at = point(view.at(place));
            let stroke = Stroke::new(1.0, INSERT);
            painter.line_segment([at - vec2(6.0, 0.0), at + vec2(6.0, 0.0)], stroke);
            painter.line_segment([at - vec2(0.0, 6.0), at + vec2(0.0, 6.0)], stroke);
        }
        readout(painter, rect, boxes, view.value(at), at, vec2(14.0, -18.0));
    }
}

fn paint_box(painter: &Painter, path: &FadePath, view: &View) {
    let (c, w, h) = (view.centre, path.width / 2.0, path.height / 2.0);
    let top_right = Pair {
        x: c.x + w,
        y: c.y + h,
    };
    let bottom_left = Pair {
        x: c.x - w,
        y: c.y - h,
    };
    let area = Rect::from_two_pos(point(view.at(top_right)), point(view.at(bottom_left)));
    painter.rect_filled(area, 0, BOX_FILL);
    let edge = Stroke::new(1.5, BOX_EDGE);
    painter.rect_stroke(area, 0, edge, StrokeKind::Middle);
    let font = FontId::proportional(9.0);
    for (place, align, p) in [
        (
            area.right_top() + vec2(-4.0, 3.0),
            Align2::RIGHT_TOP,
            top_right,
        ),
        (
            area.left_bottom() + vec2(4.0, -3.0),
            Align2::LEFT_BOTTOM,
            bottom_left,
        ),
    ] {
        painter.text(place, align, coordinates(p), font.clone(), BOX_TEXT);
    }
    // The axes run a little past the box.
    let o = point(view.at(Pair { x: 0.0, y: 0.0 }));
    let axis = Stroke::new(1.5, Color32::WHITE);
    painter.hline(area.left() - 14.0..=area.right() + 14.0, o.y, axis);
    painter.vline(o.x, area.top() - 14.0..=area.bottom() + 14.0, axis);
}

/// A point: a triangle for the first, a square for the last, a ring for the others; filled while
/// it is chosen.
fn paint_point(painter: &Painter, at: Pos2, (first, last): (bool, bool), chosen: bool) {
    let colour = if last {
        END
    } else if first {
        START
    } else {
        LINE
    };
    let fill = if chosen { colour } else { Color32::TRANSPARENT };
    let stroke = Stroke::new(1.4, colour);
    if last {
        let square = Rect::from_center_size(at, vec2(9.0, 9.0));
        painter.rect(square, 0, fill, stroke, StrokeKind::Middle);
    } else if first {
        let corners = [vec2(-5.0, -4.0), vec2(5.0, -4.0), vec2(0.0, 5.0)];
        let corners = corners.map(|by| at + by).to_vec();
        painter.add(Shape::convex_polygon(corners, fill, stroke));
    } else {
        painter.circle(at, 4.5, fill, stroke);
    }
}

/// A place's values beside it, `by` away.
fn readout(painter: &Painter, rect: Rect, boxes: Option<Rect>, p: Pair, at: Pos2, by: egui::Vec2) {
    let galley = painter.layout_no_wrap(coordinates(p), theme::semibold(10.0), LINE);
    let mut at = label_at(at, galley.size(), rect, by);
    // Above the boxes where it would cross them.
    if let Some(boxes) = boxes.filter(|b| b.intersects(Rect::from_min_size(at, galley.size()))) {
        at.y = boxes.top() - galley.size().y - 2.0;
    }
    painter.galley(at, galley, LINE);
}

/// Where words of `size` go beside `at`, `by` away: on its other side where they would cross the
/// canvas's right edge, and never outside the canvas.
fn label_at(at: Pos2, size: egui::Vec2, rect: Rect, by: egui::Vec2) -> Pos2 {
    let mut x = at.x + by.x;
    if x + size.x > rect.right() - 2.0 {
        x = at.x - by.x - size.x;
    }
    let left = rect.left() + 2.0;
    let top = rect.top() + 1.0;
    pos2(
        x.clamp(left, (rect.right() - size.x - 2.0).max(left)),
        (at.y + by.y).clamp(top, (rect.bottom() - size.y - 1.0).max(top)),
    )
}

/// The box from `min` to `max` in dashes.
fn outline(painter: &Painter, rect: Rect, min: Pos2, max: Pos2, stroke: Stroke) {
    let at = |x: f32, y: f32| [f64::from(x), f64::from(y)];
    let line = [
        at(min.x, min.y),
        at(max.x, min.y),
        at(max.x, max.y),
        at(min.x, max.y),
        at(min.x, min.y),
    ];
    dashed(painter, rect, &line, (4.0, 3.0), stroke);
}

fn dashed(painter: &Painter, rect: Rect, line: &[[f64; 2]], dash: (f32, f32), stroke: Stroke) {
    for run in seen(line, rect) {
        painter.extend(Shape::dashed_line(&run, stroke, dash.0, dash.1));
    }
}

/// The parts of `line` in `rect` or just outside it: a piece can be a hundred million points
/// long, which would be as many dashes, and too long to draw straight.
fn seen(line: &[[f64; 2]], rect: Rect) -> Vec<Vec<Pos2>> {
    let near = rect.expand(10.0);
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut joined = false;
    for (a, b) in line.iter().zip(line.iter().skip(1)) {
        let Some((from, to)) = share_in(*a, *b, near) else {
            joined = false;
            continue;
        };
        let at = |t: f64| point([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        match runs.last_mut() {
            Some(run) if joined && from <= 0.0 => run.push(at(to)),
            _ => runs.push(vec![at(from), at(to)]),
        }
        joined = to >= 1.0;
    }
    runs
}

/// The share of the way from `a` to `b` that is inside `rect` (Liang-Barsky), if any is.
fn share_in(a: [f64; 2], b: [f64; 2], rect: Rect) -> Option<(f64, f64)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut from, mut to) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a[0] - f64::from(rect.left())),
        (dx, f64::from(rect.right()) - a[0]),
        (-dy, a[1] - f64::from(rect.top())),
        (dy, f64::from(rect.bottom()) - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            from = from.max(q / p);
        } else {
            to = to.min(q / p);
        }
    }
    (from <= to).then_some((from, to))
}

/// The small arrows that show the path's direction: a few to each straight piece by its length,
/// or one every 70 points along a curve. Only those in `rect` are worked out, and never more than
/// [`MOST_MARKS`].
fn marks(line: &[[f64; 2]], smooth: bool, rect: Rect) -> Vec<[[f64; 2]; 3]> {
    const APART: f64 = 70.0;
    let near = rect.expand(10.0);
    let mut out = Vec::new();
    // How far into the next piece of the curve its first arrow is.
    let mut next = APART / 2.0;
    for (a, b) in line.iter().zip(line.iter().skip(1)) {
        if out.len() >= MOST_MARKS {
            break;
        }
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx.hypot(dy);
        if !long.is_finite() || long <= 0.0 {
            continue;
        }
        let (ux, uy) = (dx / long, dy / long);
        let mut arrow = |share: f64| {
            let (x, y) = (a[0] + dx * share, a[1] + dy * share);
            out.push([
                [x - ux * 4.0 - uy * 3.5, y - uy * 4.0 + ux * 3.5],
                [x + ux, y + uy],
                [x - ux * 4.0 + uy * 3.5, y - uy * 4.0 - ux * 3.5],
            ]);
            out.len() < MOST_MARKS
        };
        let shown = share_in(*a, *b, near);
        if smooth {
            if let Some((from, to)) = shown {
                let mut at = next;
                if at < from * long {
                    at += ((from * long - at) / APART).ceil() * APART;
                }
                while at <= long.min(to * long) && arrow(at / long) {
                    at += APART;
                }
            }
            next = if next > long {
                next - long
            } else {
                APART - (long - next) % APART
            };
        } else if let Some((from, to)) = shown.filter(|_| long >= 16.0) {
            let count = (long / 80.0).round().max(1.0);
            // Arrow k is at (k + 0.5) / count.
            let mut k = (from * count - 0.5).ceil().max(0.0);
            let last = (to * count - 0.5).floor().min(count - 1.0);
            while k <= last && arrow((k + 0.5) / count) {
                k += 1.0;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        min: Pos2::ZERO,
        max: pos2(400.0, 200.0),
    };

    /// A path a hundred million points long on the screen is as cheap to draw as one in view.
    #[test]
    fn what_is_drawn_of_a_path_is_bounded_by_the_canvas() {
        let line: Vec<[f64; 2]> = (0..1000)
            .map(|i| {
                [
                    if i % 2 == 0 { -1e8 } else { 1e8 },
                    100.0 + f64::from(i) / 1e3,
                ]
            })
            .collect();
        for smooth in [false, true] {
            assert_eq!(marks(&line, smooth, RECT).len(), MOST_MARKS);
        }
        let runs = seen(&line, RECT);
        assert_eq!(runs.len(), 999);
        for p in runs.iter().flatten() {
            assert!(RECT.expand(11.0).contains(*p), "{p:?}");
        }
        assert!(seen(&[[-9.0, 900.0], [9.0, 900.0]], RECT).is_empty());
    }

    #[test]
    fn the_arrows_stand_evenly_and_point_along_the_path() {
        let line = [[0.0, 100.0], [240.0, 100.0]];
        let tips = |smooth| -> Vec<f64> {
            let made = marks(&line, smooth, RECT);
            made.iter().map(|m| m[1][0]).collect()
        };
        assert_eq!(tips(false), [41.0, 121.0, 201.0]);
        assert_eq!(tips(true), [36.0, 106.0, 176.0]);
        // The spacing goes on from one piece of a curve to the next.
        let bent = [[0.0, 100.0], [20.0, 100.0], [50.0, 100.0], [240.0, 100.0]];
        let made = marks(&bent, true, RECT);
        assert_eq!(
            made.iter().map(|m| m[1][0].round()).collect::<Vec<_>>(),
            [36.0, 106.0, 176.0]
        );
        // Too short a piece has none.
        assert!(marks(&[[0.0, 9.0], [15.0, 9.0]], false, RECT).is_empty());
    }

    /// A path that runs far past the box opens with the box and all of it in view, however far out
    /// that is, and the zoom buttons step in and out from there (Mac: `openIfReady`, `zoomBy`).
    #[test]
    fn a_path_opens_whole_and_zooms_from_there() {
        let mut path = FadePath::default();
        assert_eq!(whole(RECT, &path), (1.0, [0.0; 2]));
        path.points = vec![Pair { x: 0.0, y: 0.0 }, Pair { x: 9e4, y: 2e4 }];
        let (zoom, pan) = whole(RECT, &path);
        assert!(zoom < *ZOOM.start());
        let view = View::of(RECT, &path, zoom, pan);
        let corner = Pair {
            x: -960.0,
            y: -540.0,
        };
        for p in path.points.iter().copied().chain([corner]) {
            assert!(room(RECT).contains(point(view.at(p))), "{p:?}");
        }
        let mut canvas = Canvas {
            zoom,
            ..Canvas::default()
        };
        canvas.zoom_by(0.8);
        assert_eq!(canvas.zoom, zoom);
        canvas.zoom_by(1.25);
        assert!((canvas.zoom / zoom - 1.25).abs() < 1e-9);
    }

    /// The parts of one line that meet inside the canvas are drawn joined.
    #[test]
    fn a_line_out_of_the_canvas_and_back_is_two_lines() {
        let line = [
            [10.0, 10.0],
            [100.0, 10.0],
            [100.0, 900.0],
            [200.0, 900.0],
            [200.0, 10.0],
        ];
        let runs = seen(&line, RECT);
        let lengths: Vec<usize> = runs.iter().map(Vec::len).collect();
        assert_eq!(lengths, [3, 2]);
        assert_eq!(runs[0][2], pos2(100.0, 210.0));
    }

    #[test]
    fn a_label_stays_on_the_canvas() {
        let size = vec2(80.0, 12.0);
        let by = vec2(12.0, -6.0);
        assert_eq!(label_at(pos2(50.0, 50.0), size, RECT, by), pos2(62.0, 44.0));
        assert_eq!(
            label_at(pos2(380.0, 50.0), size, RECT, by),
            pos2(288.0, 44.0)
        );
        assert_eq!(label_at(pos2(9e9, -9e9), size, RECT, by).y, 1.0);
        let least = Rect::from_min_size(Pos2::ZERO, vec2(20.0, 5.0));
        assert_eq!(label_at(pos2(9.0, 9.0), size, least, by), pos2(2.0, 1.0));
    }

    /// A press takes the nearest point, of two in one place the one drawn on top, and a place
    /// read back is where the point was put.
    #[test]
    fn a_press_takes_the_point_under_it() {
        let mut path = FadePath::default();
        for origin in rules::ORIGINS {
            path.origin = origin;
            let view = View::of(RECT, &path, 2.0, [30.0, -5.0]);
            let p = Pair { x: 100.0, y: -50.0 };
            let at = point(view.at(p));
            assert!((view.value(at).x - 100.0).abs() < 0.2, "{origin:?}");
            assert!((view.value(at).y + 50.0).abs() < 0.2, "{origin:?}");
            let points = [p, Pair { x: 0.0, y: 0.0 }, p];
            assert_eq!(hit(&points, &view, at + vec2(5.0, 5.0)), Some(2));
            assert_eq!(hit(&points[..2], &view, at + vec2(5.0, 5.0)), Some(0));
            assert_eq!(hit(&points[..1], &view, at + vec2(7.0, 7.0)), None);
        }
    }
}
