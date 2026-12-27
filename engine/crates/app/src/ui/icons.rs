// SPDX-License-Identifier: GPL-3.0-or-later

//! Every icon, drawn as shapes: our own, and sharp at any scale. Each fills the unit square of the
//! rectangle it is given.

use std::f32::consts::TAU;

use eframe::egui::{
    Color32, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};

use super::theme::Look;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// A cue type, by its wire name.
    Kind(&'static str),
    /// One of the macOS app's drawings, by its file name (`kind-audio`, `transport-pause`).
    Drawing(&'static str),
    Running,
    Paused,
    Loaded,
    Stopping,
    Broken,
    Warning,
    Flag,
    Preview,
    Continue,
    Follow,
    File,
    FileMissing,
    Inspector,
    Sidebar,
    Toolbar,
    Settings,
    Open,
    Closed,
    Stop,
    Close,
    /// A value put back as it was: a turning arrow.
    Reset,
    /// What may be done from here in another computer's show: a hand-held remote control.
    Remote,
    /// Two values kept equal: a padlock, shut or open.
    Locked,
    Unlocked,
    /// A view drawn smaller or larger: a magnifier with a minus or a plus.
    ZoomOut,
    ZoomIn,
    /// The same in a ring, for a canvas of its own.
    Less,
    More,
    /// Back to the beginning: a bar with a triangle pointing at it.
    ToStart,
    /// The tools of a Fade's path: a dashed box, a pencil, a ring, two halves one over the other
    /// and side by side with the way they change places, a clockwise arrow, and an arrow both
    /// ways.
    SelectBox,
    Pencil,
    Ring,
    FlipVertical,
    FlipHorizontal,
    Turn,
    Reverse,
}

struct Pen<'a> {
    painter: &'a Painter,
    rect: Rect,
    colour: Color32,
    stroke: Stroke,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        pos2(
            self.rect.left() + x * self.rect.width(),
            self.rect.top() + y * self.rect.height(),
        )
    }

    fn line(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|(x, y)| self.at(*x, *y)).collect();
        self.painter.add(Shape::line(points, self.stroke));
    }

    fn fill(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|(x, y)| self.at(*x, *y)).collect();
        self.painter
            .add(Shape::convex_polygon(points, self.colour, Stroke::NONE));
    }

    fn circle(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_stroke(self.at(x, y), r * self.rect.width(), self.stroke);
    }

    fn dot(&self, x: f32, y: f32, r: f32) {
        self.painter
            .circle_filled(self.at(x, y), r * self.rect.width(), self.colour);
    }

    fn frame(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.painter.rect_stroke(
            Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)),
            1.5,
            self.stroke,
            StrokeKind::Middle,
        );
    }

    fn solid(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.painter.rect_filled(
            Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)),
            0.5,
            self.colour,
        );
    }

    /// Part of a circle, in turns clockwise from the top.
    fn arc(&self, x: f32, y: f32, r: f32, from: f32, to: f32) {
        let steps = 20;
        let points = (0..=steps)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let turn = from + (to - from) * i as f32 / steps as f32;
                let angle = (turn - 0.25) * TAU;
                (x + r * angle.cos(), y + r * angle.sin())
            })
            .collect::<Vec<_>>();
        self.line(&points);
    }
}

/// The macOS app's drawing for this icon, where it has one.
pub fn drawing(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Drawing(name) => name,
        Icon::Kind(kind) => match kind {
            "audio" => "kind-audio",
            "mic" => "kind-mic",
            "video" => "kind-video",
            "text" => "kind-text",
            "timecode" => "kind-timecode",
            "midi" => "kind-midi",
            "group" => "kind-group",
            "memo" => "kind-memo",
            "wait" => "kind-wait",
            "fade" => "kind-fade",
            "start" => "kind-start",
            "stop" => "kind-stop",
            "pause" => "kind-pause",
            "load" => "kind-load",
            "reset" => "kind-reset",
            "devamp" => "kind-devamp",
            "go_to" => "kind-go-to",
            "target" => "kind-target",
            "arm" => "kind-arm",
            "disarm" => "kind-disarm",
            "network" => "kind-network",
            _ => return None,
        },
        Icon::Running => "state-running",
        Icon::Paused => "state-paused",
        Icon::Loaded => "state-loaded",
        Icon::Stopping => "state-stopping",
        Icon::Broken => "state-broken",
        Icon::Warning => "warning-marker",
        Icon::Flag => "flagged",
        Icon::Preview => "preview",
        Icon::Continue => "continue-auto",
        Icon::Follow => "continue-follow",
        Icon::File => "target-file",
        Icon::Inspector => "layout-inspector",
        Icon::Sidebar => "layout-sidebar",
        Icon::Toolbar => "layout-masthead",
        Icon::Settings => "settings",
        Icon::Close => "field-clear",
        Icon::Locked => "colour-locked",
        Icon::Unlocked => "colour-unlocked",
        Icon::FileMissing
        | Icon::Open
        | Icon::Closed
        | Icon::Stop
        | Icon::Reset
        | Icon::ZoomOut
        | Icon::ZoomIn
        | Icon::Less
        | Icon::More
        | Icon::SelectBox
        | Icon::Pencil
        | Icon::Ring
        | Icon::Remote
        | Icon::FlipVertical
        | Icon::FlipHorizontal
        | Icon::Turn
        | Icon::Reverse
        | Icon::ToStart => return None,
    })
}

/// The list's mark of a cue on its way out: a ring of eight dots round one of four with a
/// brightness sweeping round them clockwise, one turn in 0.8 s, so a fade-out reads as something
/// happening. `time` is the app's clock, which every such row shares.
pub fn turning_dots(painter: &Painter, rect: Rect, colour: Color32, time: f64) {
    use std::f64::consts::TAU;
    const TURN: f64 = 0.8;
    const DIMMEST: f64 = 0.25;
    /// Dots in a ring, its radius and a dot's, as shares of half the mark.
    const RINGS: [(u8, f32, f32); 2] = [(8, 0.78, 0.17), (4, 0.36, 0.16)];
    let half = rect.width().min(rect.height()) / 2.0;
    let head = (time / TURN).rem_euclid(1.0);
    for (count, radius, dot) in RINGS {
        for k in 0..count {
            let place = f64::from(k) / f64::from(count);
            // How far the dot trails the sweep: 0 at its head, near 1 just ahead of it.
            let behind = (head - place).rem_euclid(1.0);
            let light = DIMMEST + (1.0 - DIMMEST) * (1.0 - behind).powi(2);
            #[allow(clippy::cast_possible_truncation)]
            let (x, y) = ((place * TAU).cos() as f32, (place * TAU).sin() as f32);
            #[allow(clippy::cast_possible_truncation)]
            let colour = colour.gamma_multiply(light as f32);
            let at = rect.center() + Vec2::new(x, y) * half * radius;
            painter.circle_filled(at, half * dot, colour);
        }
    }
}

pub fn draw(painter: &Painter, rect: Rect, icon: Icon, colour: Color32) {
    if let Some(name) = drawing(icon)
        && super::svg::paint(painter, rect, name, colour)
    {
        return;
    }
    let side = rect.width().min(rect.height());
    let rect = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let pen = Pen {
        painter,
        rect,
        colour,
        stroke: Stroke::new((side * 0.09).max(1.1), colour),
    };
    match icon {
        Icon::Kind(kind) => draw_kind(&pen, kind),
        Icon::Drawing(_) => pen.frame(0.14, 0.14, 0.86, 0.86),
        Icon::Running => pen.fill(&[(0.2, 0.1), (0.9, 0.5), (0.2, 0.9)]),
        Icon::Paused => {
            pen.solid(0.2, 0.14, 0.42, 0.86);
            pen.solid(0.58, 0.14, 0.8, 0.86);
        }
        Icon::Loaded => {
            pen.circle(0.5, 0.5, 0.36);
            pen.dot(0.5, 0.5, 0.17);
        }
        Icon::Stopping => {
            for x in [0.18, 0.5, 0.82] {
                pen.dot(x, 0.5, 0.1);
            }
        }
        Icon::Reset => turned(&pen, false),
        Icon::Remote => {
            pen.line(&[
                (0.28, 0.06),
                (0.72, 0.06),
                (0.72, 0.94),
                (0.28, 0.94),
                (0.28, 0.06),
                (0.72, 0.06),
            ]);
            pen.dot(0.5, 0.29, 0.1);
            for (x, y) in [(0.42, 0.56), (0.58, 0.56), (0.42, 0.74), (0.58, 0.74)] {
                pen.dot(x, y, 0.05);
            }
        }
        Icon::Locked | Icon::Unlocked => {
            pen.solid(0.22, 0.46, 0.78, 0.9);
            let lift = if icon == Icon::Locked { 0.0 } else { 0.12 };
            pen.arc(0.5, 0.42 - lift, 0.2, -0.25, 0.25);
            pen.line(&[(0.3, 0.42 - lift), (0.3, 0.48 - lift)]);
            if icon == Icon::Locked {
                pen.line(&[(0.7, 0.42), (0.7, 0.48)]);
            }
        }
        Icon::Broken | Icon::Close => {
            pen.line(&[(0.18, 0.18), (0.82, 0.82)]);
            pen.line(&[(0.82, 0.18), (0.18, 0.82)]);
        }
        Icon::Warning => {
            pen.line(&[
                (0.5, 0.12),
                (0.94, 0.88),
                (0.06, 0.88),
                (0.5, 0.12),
                (0.94, 0.88),
            ]);
            pen.line(&[(0.5, 0.4), (0.5, 0.63)]);
            pen.dot(0.5, 0.76, 0.055);
        }
        Icon::Flag => {
            pen.line(&[(0.25, 0.1), (0.25, 0.92)]);
            pen.fill(&[(0.25, 0.12), (0.85, 0.34), (0.25, 0.56)]);
        }
        Icon::Preview => {
            pen.arc(0.5, 0.55, 0.36, -0.25, 0.25);
            pen.solid(0.06, 0.52, 0.26, 0.86);
            pen.solid(0.74, 0.52, 0.94, 0.86);
        }
        Icon::Continue => {
            pen.line(&[(0.5, 0.1), (0.5, 0.86)]);
            pen.line(&[(0.24, 0.6), (0.5, 0.88), (0.76, 0.6)]);
        }
        Icon::Follow => {
            pen.circle(0.5, 0.24, 0.14);
            pen.line(&[(0.5, 0.38), (0.5, 0.88)]);
            pen.line(&[(0.26, 0.64), (0.5, 0.9), (0.74, 0.64)]);
        }
        Icon::FileMissing => {
            // A waste bin: lid and handle over a tapering body with two ribs.
            pen.line(&[(0.14, 0.24), (0.86, 0.24)]);
            pen.line(&[(0.38, 0.24), (0.38, 0.1), (0.62, 0.1), (0.62, 0.24)]);
            pen.line(&[(0.22, 0.24), (0.28, 0.92), (0.72, 0.92), (0.78, 0.24)]);
            pen.line(&[(0.42, 0.38), (0.43, 0.78)]);
            pen.line(&[(0.58, 0.38), (0.57, 0.78)]);
        }
        Icon::File => {
            pen.line(&[
                (0.24, 0.08),
                (0.6, 0.08),
                (0.78, 0.28),
                (0.78, 0.92),
                (0.24, 0.92),
                (0.24, 0.08),
                (0.6, 0.08),
            ]);
            pen.line(&[(0.36, 0.5), (0.66, 0.5)]);
            pen.line(&[(0.36, 0.7), (0.66, 0.7)]);
        }
        Icon::Inspector => {
            pen.frame(0.08, 0.14, 0.92, 0.86);
            pen.solid(0.08, 0.58, 0.92, 0.86);
        }
        Icon::Sidebar => {
            pen.frame(0.08, 0.14, 0.92, 0.86);
            pen.solid(0.64, 0.14, 0.92, 0.86);
        }
        Icon::Toolbar => {
            pen.frame(0.08, 0.14, 0.92, 0.86);
            pen.solid(0.08, 0.14, 0.92, 0.38);
        }
        Icon::Settings => {
            // Three sliders.
            for (y, x) in [(0.22, 0.68), (0.5, 0.3), (0.78, 0.58)] {
                pen.line(&[(0.08, y), (0.92, y)]);
                pen.dot(x, y, 0.12);
            }
        }
        Icon::Open => pen.fill(&[(0.15, 0.3), (0.85, 0.3), (0.5, 0.78)]),
        Icon::Closed => pen.fill(&[(0.3, 0.15), (0.78, 0.5), (0.3, 0.85)]),
        Icon::Stop => pen.solid(0.2, 0.2, 0.8, 0.8),
        Icon::ZoomOut | Icon::ZoomIn => {
            pen.circle(0.42, 0.42, 0.3);
            pen.line(&[(0.64, 0.64), (0.9, 0.9)]);
            pen.line(&[(0.28, 0.42), (0.56, 0.42)]);
            if icon == Icon::ZoomIn {
                pen.line(&[(0.42, 0.28), (0.42, 0.56)]);
            }
        }
        Icon::Less | Icon::More => {
            pen.circle(0.5, 0.5, 0.45);
            pen.line(&[(0.28, 0.5), (0.72, 0.5)]);
            if icon == Icon::More {
                pen.line(&[(0.5, 0.28), (0.5, 0.72)]);
            }
        }
        Icon::SelectBox => {
            for (a, b) in [(0.08, 0.2), (0.32, 0.44), (0.56, 0.68), (0.8, 0.92)] {
                for edge in [0.08, 0.92] {
                    pen.line(&[(a, edge), (b, edge)]);
                    pen.line(&[(edge, a), (edge, b)]);
                }
            }
        }
        Icon::Pencil => {
            pen.fill(&[
                (0.07, 0.97),
                (0.13, 0.8),
                (0.66, 0.25),
                (0.76, 0.35),
                (0.22, 0.9),
            ]);
            pen.dot(0.82, 0.19, 0.075);
        }
        Icon::Ring => pen.circle(0.5, 0.5, 0.41),
        Icon::FlipVertical => flipped(&pen, |along, across| (across, along)),
        Icon::FlipHorizontal => flipped(&pen, |along, across| (along, across)),
        Icon::Turn => turned(&pen, true),
        Icon::Reverse => {
            pen.line(&[(0.05, 0.5), (0.95, 0.5)]);
            pen.line(&[(0.34, 0.09), (0.05, 0.5), (0.34, 0.91)]);
            pen.line(&[(0.66, 0.09), (0.95, 0.5), (0.66, 0.91)]);
        }
        Icon::ToStart => {
            pen.solid(0.14, 0.18, 0.28, 0.82);
            pen.fill(&[(0.86, 0.18), (0.86, 0.82), (0.3, 0.5)]);
        }
    }
}

/// Three quarters of a ring, its arrow at the top.
fn turned(pen: &Pen, clockwise: bool) {
    let x = |x: f32| if clockwise { x } else { 1.0 - x };
    if clockwise {
        pen.arc(0.46, 0.585, 0.39, 0.24, 1.07);
    } else {
        pen.arc(0.54, 0.585, 0.39, -0.07, 0.76);
    }
    pen.line(&[(x(0.44), 0.05), (x(0.68), 0.25), (x(0.44), 0.46)]);
}

/// Two triangles back to back and an arrow both ways beside them; `at` gives a place along the
/// arrow and across it.
fn flipped(pen: &Pen, at: impl Fn(f32, f32) -> (f32, f32)) {
    let thin = Pen {
        stroke: Stroke::new(pen.stroke.width * 0.7, pen.colour),
        ..*pen
    };
    for first in [true, false] {
        let along = |a: f32| if first { a } else { 1.0 - a };
        thin.line(&[
            at(along(0.42), 0.36),
            at(along(0.42), 0.9),
            at(along(0.04), 0.9),
            at(along(0.42), 0.36),
            at(along(0.42), 0.9),
        ]);
        pen.fill(&[
            at(along(0.24), 0.03),
            at(along(0.06), 0.14),
            at(along(0.24), 0.25),
        ]);
    }
    thin.line(&[at(0.15, 0.14), at(0.85, 0.14)]);
}

fn draw_kind(pen: &Pen, kind: &str) {
    match kind {
        "audio" => {
            // Level bars, as a sound's envelope.
            for (x, h) in [
                (0.1, 0.12),
                (0.3, 0.3),
                (0.5, 0.42),
                (0.7, 0.24),
                (0.9, 0.1),
            ] {
                pen.line(&[(x, 0.5 - h), (x, 0.5 + h)]);
            }
        }
        "video" => {
            pen.frame(0.06, 0.2, 0.94, 0.8);
            pen.fill(&[(0.4, 0.35), (0.66, 0.5), (0.4, 0.65)]);
        }
        "text" => {
            pen.line(&[(0.16, 0.3), (0.16, 0.16), (0.84, 0.16), (0.84, 0.3)]);
            pen.line(&[(0.5, 0.16), (0.5, 0.86)]);
            pen.line(&[(0.36, 0.86), (0.64, 0.86)]);
        }
        "timecode" => {
            pen.frame(0.06, 0.24, 0.94, 0.76);
            for x in [0.28, 0.5, 0.72] {
                pen.dot(x, 0.4, 0.05);
                pen.dot(x, 0.6, 0.05);
            }
        }
        "group" => {
            pen.line(&[(0.3, 0.1), (0.1, 0.1), (0.1, 0.9), (0.3, 0.9)]);
            pen.line(&[(0.7, 0.1), (0.9, 0.1), (0.9, 0.9), (0.7, 0.9)]);
            pen.line(&[(0.32, 0.36), (0.68, 0.36)]);
            pen.line(&[(0.32, 0.64), (0.68, 0.64)]);
        }
        "memo" => {
            pen.frame(0.14, 0.1, 0.86, 0.9);
            for y in [0.34, 0.52, 0.7] {
                pen.line(&[(0.3, y), (0.7, y)]);
            }
        }
        "wait" => {
            pen.line(&[(0.22, 0.1), (0.78, 0.1)]);
            pen.line(&[(0.22, 0.9), (0.78, 0.9)]);
            pen.line(&[(0.28, 0.1), (0.72, 0.9)]);
            pen.line(&[(0.72, 0.1), (0.28, 0.9)]);
        }
        "fade" => {
            pen.line(&[(0.08, 0.14), (0.34, 0.14), (0.66, 0.84), (0.92, 0.84)]);
            pen.dot(0.5, 0.49, 0.11);
        }
        "start" => {
            pen.circle(0.5, 0.5, 0.42);
            pen.fill(&[(0.4, 0.3), (0.72, 0.5), (0.4, 0.7)]);
        }
        "stop" => {
            pen.circle(0.5, 0.5, 0.42);
            pen.solid(0.35, 0.35, 0.65, 0.65);
        }
        "pause" => {
            pen.circle(0.5, 0.5, 0.42);
            pen.solid(0.35, 0.32, 0.45, 0.68);
            pen.solid(0.55, 0.32, 0.65, 0.68);
        }
        "load" => {
            pen.line(&[(0.5, 0.08), (0.5, 0.6)]);
            pen.line(&[(0.28, 0.4), (0.5, 0.62), (0.72, 0.4)]);
            pen.line(&[(0.12, 0.62), (0.12, 0.9), (0.88, 0.9), (0.88, 0.62)]);
        }
        "reset" => {
            pen.solid(0.12, 0.16, 0.22, 0.84);
            pen.fill(&[(0.86, 0.16), (0.86, 0.84), (0.32, 0.5)]);
        }
        "devamp" => {
            pen.arc(0.4, 0.5, 0.32, 0.12, 0.86);
            pen.line(&[(0.5, 0.5), (0.94, 0.5)]);
            pen.line(&[(0.78, 0.34), (0.95, 0.5), (0.78, 0.66)]);
        }
        "go_to" => {
            pen.line(&[(0.06, 0.5), (0.72, 0.5)]);
            pen.line(&[(0.5, 0.26), (0.74, 0.5), (0.5, 0.74)]);
            pen.line(&[(0.9, 0.12), (0.9, 0.88)]);
        }
        "target" => {
            pen.circle(0.5, 0.5, 0.4);
            pen.circle(0.5, 0.5, 0.18);
            pen.dot(0.5, 0.5, 0.05);
        }
        "arm" | "disarm" => {
            pen.circle(0.5, 0.5, 0.4);
            if kind == "arm" {
                pen.dot(0.5, 0.5, 0.22);
            } else {
                pen.line(&[(0.22, 0.78), (0.78, 0.22)]);
            }
        }
        "network" => {
            pen.line(&[(0.5, 0.26), (0.2, 0.76)]);
            pen.line(&[(0.5, 0.26), (0.8, 0.76)]);
            for (x, y) in [(0.5, 0.2), (0.17, 0.78), (0.83, 0.78)] {
                pen.dot(x, y, 0.13);
            }
        }
        "midi" => {
            // A five-pin DIN socket seen from the front.
            pen.circle(0.5, 0.5, 0.4);
            for (x, y) in [
                (0.22, 0.52),
                (0.3, 0.3),
                (0.5, 0.22),
                (0.7, 0.3),
                (0.78, 0.52),
            ] {
                pen.dot(x, y, 0.06);
            }
        }
        _ => pen.frame(0.14, 0.14, 0.86, 0.86),
    }
}

/// A table row's remove button: a ringed cross 13 points wide, as the Mac's.
pub fn remove(ui: &mut Ui, size: Vec2, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let look = Look::from(ui);
        let style = ui.style().interact(&response);
        let lit = response.hovered() || response.is_pointer_button_down_on();
        if lit {
            ui.painter().rect_filled(rect, 4.0, style.bg_fill);
        }
        let colour = if !enabled {
            look.dim.gamma_multiply(0.5)
        } else {
            look.text
        };
        draw(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            Icon::Close,
            colour,
        );
    }
    response.on_hover_text(label)
}
