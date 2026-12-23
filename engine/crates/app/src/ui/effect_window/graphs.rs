// SPDX-License-Identifier: GPL-3.0-or-later

//! The graphs over the effect windows' settings, drawn as the macOS app's: dark in both
//! appearances, their line yellow.

use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use openlab_core::{Effect, EffectKind};

use crate::effects;
use crate::strings::effects as words;

const HANDLE: f32 = 9.0;
/// The decibels from the equaliser graph's middle to its edge.
const RANGE: f64 = 27.0;

/// A graph's colours, faded while it takes no drags.
struct Ink {
    alpha: f32,
}

impl Ink {
    fn white(&self, strength: f32) -> Color32 {
        Color32::WHITE.gamma_multiply(strength * self.alpha)
    }
    fn line(&self) -> Color32 {
        Color32::from_rgb(255, 209, 51).gamma_multiply(self.alpha)
    }
}

/// The dark ground and its edge; the painter that keeps inside them.
fn ground(ui: &Ui, rect: Rect, locked: bool) -> (Painter, Ink) {
    let ink = Ink {
        alpha: if locked { 0.6 } else { 1.0 },
    };
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 0.0, Color32::from_gray(28));
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0, ink.white(0.16)),
        StrokeKind::Inside,
    );
    (painter, ink)
}

/// A graph as a screen reader hears it.
fn named(ui: &mut Ui, rect: Rect, kind: EffectKind) {
    let response = ui.interact(rect, ui.scope_id().with("graph"), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, words::graph(kind)));
}

fn caption(painter: &Painter, at: Pos2, align: Align2, text: &str, ink: &Ink) {
    painter.text(at, align, text, FontId::proportional(9.0), ink.white(0.5));
}

fn across(painter: &Painter, rect: Rect, y: f32, colour: Color32) {
    painter.hline(rect.x_range(), y, Stroke::new(1.0, colour));
}

fn down(painter: &Painter, rect: Rect, x: f32, colour: Color32) {
    painter.vline(x, rect.y_range(), Stroke::new(1.0, colour));
}

/// A line with the faint fill between it and `foot`.
fn curve(painter: &Painter, points: Vec<Pos2>, foot: f32, ink: &Ink) {
    let fill = ink.line().gamma_multiply(0.12);
    let mut mesh = egui::Mesh::default();
    for pair in points.windows(2) {
        if let [a, b] = pair {
            let base = u32::try_from(mesh.vertices.len()).unwrap_or(0);
            for p in [*a, *b, pos2(b.x, foot), pos2(a.x, foot)] {
                mesh.colored_vertex(p, fill);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(points, Stroke::new(2.0, ink.line())));
}

#[allow(clippy::cast_possible_truncation)]
fn level_y(rect: Rect, db: f64) -> f32 {
    let part = 0.5 - db / (2.0 * RANGE);
    rect.top() + rect.height() * part as f32
}

/// The decibels at `y` of the equaliser's graph.
pub fn db_at(rect: Rect, y: f32) -> f64 {
    (0.5 - f64::from((y - rect.top()) / rect.height())) * 2.0 * RANGE
}

#[allow(clippy::cast_possible_truncation)]
fn freq_x(rect: Rect, freq: f64) -> f32 {
    rect.left() + rect.width() * effects::place(freq) as f32
}

/// Where a filter's handle is: at its frequency and, where it has one, its gain.
fn handle(rect: Rect, effect: &Effect, filter: &str) -> Pos2 {
    let freq = effects::number(effect, &format!("{filter}.freq"));
    let gain = effects::number(effect, &format!("{filter}.gain"));
    let room = rect.shrink(HANDLE);
    pos2(freq_x(rect, freq), level_y(rect, gain)).clamp(room.min, room.max)
}

fn is_on(effect: &Effect, filter: &str) -> bool {
    effects::ticked(effect, &format!("{filter}.on"))
}

/// The filter whose handle a press at `at` takes: the nearest, one that is on before one off.
pub fn hit(rect: Rect, effect: &Effect, at: Pos2) -> Option<&'static str> {
    effects::FILTERS
        .into_iter()
        .filter_map(|filter| {
            let distance = handle(rect, effect, filter).distance(at);
            (distance <= HANDLE + 2.0).then_some((!is_on(effect, filter), distance, filter))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .map(|(_, _, filter)| filter)
}

pub fn equaliser(ui: &mut Ui, rect: Rect, effect: &Effect, held: Option<&str>, locked: bool) {
    let (painter, ink) = ground(ui, rect, locked);
    for decade in [10.0, 100.0, 1000.0, 10_000.0] {
        for n in 1..10 {
            let freq = f64::from(n) * decade;
            if freq > effects::LOWEST && freq < effects::HIGHEST {
                let strength = if n == 1 { 0.24 } else { 0.10 };
                down(&painter, rect, freq_x(rect, freq), ink.white(strength));
            }
        }
    }
    for db in [-24_i32, -18, -12, -6, 0, 6, 12, 18, 24] {
        let y = level_y(rect, f64::from(db));
        let strength = if db == 0 { 0.24 } else { 0.10 };
        across(&painter, rect, y, ink.white(strength));
        if db != 0 && db.abs() < 24 {
            let text = if db > 0 {
                format!("+{db}")
            } else {
                format!("\u{2212}{}", -db)
            };
            caption(
                &painter,
                pos2(rect.left() + 4.0, y),
                Align2::LEFT_CENTER,
                &text,
                &ink,
            );
        }
    }
    for (freq, text) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        caption(
            &painter,
            pos2(freq_x(rect, freq) + 4.0, rect.bottom() - 3.0),
            Align2::LEFT_BOTTOM,
            text,
            &ink,
        );
    }
    let response = effects::Response::of(effect);
    let steps = (rect.width() / 2.0).max(2.0) as usize;
    let points = (0..=steps)
        .map(|i| {
            let part = i as f32 / steps as f32;
            let freq = effects::freq_at(f64::from(part));
            // A cut's curve goes on far below the graph.
            let db = response.db(freq).clamp(-2.0 * RANGE, 2.0 * RANGE);
            pos2(rect.left() + rect.width() * part, level_y(rect, db))
        })
        .collect();
    curve(&painter, points, level_y(rect, 0.0), &ink);
    // The filters that are on lie over those off.
    for wanted in [false, true] {
        for filter in effects::FILTERS {
            let on = is_on(effect, filter);
            if on != wanted {
                continue;
            }
            let at = handle(rect, effect, filter);
            let fill = if !on {
                Color32::from_gray(61).gamma_multiply(0.9 * ink.alpha)
            } else if held == Some(filter) {
                ink.white(1.0)
            } else {
                ink.line()
            };
            let edge = if on {
                Color32::BLACK.gamma_multiply(0.6)
            } else {
                ink.white(0.4)
            };
            painter.circle(at, HANDLE, fill, Stroke::new(1.0, edge));
            painter.text(
                at,
                Align2::CENTER_CENTER,
                words::filter(filter).1,
                crate::ui::theme::bold(9.0),
                if on { Color32::BLACK } else { ink.white(0.7) },
            );
        }
    }
}

pub fn compressor(ui: &mut Ui, rect: Rect, effect: &Effect, kind: EffectKind, locked: bool) {
    named(ui, rect, kind);
    let (painter, ink) = ground(ui, rect, locked);
    #[allow(clippy::cast_possible_truncation)]
    let at = |level: f64, out: f64| {
        pos2(
            rect.left() + rect.width() * ((level + 60.0) / 60.0) as f32,
            rect.bottom() - rect.height() * ((out + 60.0) / 60.0) as f32,
        )
    };
    for level in [-48, -36, -24, -12] {
        let point = at(f64::from(level), f64::from(level));
        down(&painter, rect, point.x, ink.white(0.10));
        across(&painter, rect, point.y, ink.white(0.10));
        caption(
            &painter,
            pos2(point.x + 3.0, rect.bottom() - 3.0),
            Align2::LEFT_BOTTOM,
            &format!("\u{2212}{}", -level),
            &ink,
        );
    }
    painter.extend(Shape::dashed_line(
        &[at(-60.0, -60.0), at(0.0, 0.0)],
        Stroke::new(1.0, ink.white(0.24)),
        3.0,
        3.0,
    ));
    let threshold = at(effects::number(effect, "threshold"), 0.0).x;
    down(&painter, rect, threshold, ink.white(0.45));
    let steps = 120;
    let points = (0..=steps)
        .map(|i| {
            let level = -60.0 + 60.0 * f64::from(i) / f64::from(steps);
            at(level, effects::compressed(effect, level).clamp(-70.0, 6.0))
        })
        .collect();
    curve(&painter, points, rect.bottom(), &ink);
}

/// The time rules of the delay's and reverb's graphs: the room they draw in, and where `seconds`
/// falls in it.
fn timeline(painter: &Painter, rect: Rect, seconds: f64, ink: &Ink) -> Rect {
    let room = rect.shrink2(vec2(10.0, 0.0));
    let step = effects::time_step(seconds);
    let mut n = 0.0;
    while n * step <= seconds + 1e-9 {
        let time = n * step;
        #[allow(clippy::cast_possible_truncation)]
        let x = room.left() + room.width() * (time / seconds) as f32;
        down(painter, rect, x, ink.white(0.10));
        if time > 0.0 && time < seconds - 1e-9 {
            let text = format!("{} s", (time * 100.0).round() / 100.0);
            caption(
                painter,
                pos2(x + 4.0, rect.top() + 4.0),
                Align2::LEFT_TOP,
                &text,
                ink,
            );
        }
        n += 1.0;
    }
    room
}

fn bar(painter: &Painter, x: f32, from: f32, to: f32, colour: Color32) {
    let rect = Rect::from_two_pos(pos2(x - 1.5, from), pos2(x + 1.5, to));
    painter.rect_filled(rect, 1.5, colour);
}

pub fn delay(ui: &mut Ui, rect: Rect, effect: &Effect, kind: EffectKind, locked: bool) {
    named(ui, rect, kind);
    let (painter, ink) = ground(ui, rect, locked);
    let seconds = effects::delay_seconds(effect);
    let room = timeline(&painter, rect, seconds, &ink);
    let middle = rect.center().y;
    across(&painter, rect, middle, ink.white(0.24));
    let most = (rect.height() / 2.0 - 8.0).max(0.0);
    #[allow(clippy::cast_possible_truncation)]
    let dry = most * (2.0 - effects::number(effect, "mix") / 50.0).clamp(0.0, 1.0) as f32;
    bar(
        &painter,
        room.left(),
        middle - dry,
        middle + dry,
        ink.white(0.75),
    );
    let sides = effects::ticked(effect, "ping_pong");
    for (i, (at, level)) in effects::echoes(effect).into_iter().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let (x, high) = (
            room.left() + room.width() * (at / seconds) as f32,
            most * level as f32,
        );
        let (above, below) = if !sides {
            (high, high)
        } else if i % 2 == 0 {
            (high, 0.0)
        } else {
            (0.0, high)
        };
        bar(&painter, x, middle - above, middle + below, ink.line());
    }
}

pub fn reverb(ui: &mut Ui, rect: Rect, effect: &Effect, kind: EffectKind, locked: bool) {
    named(ui, rect, kind);
    let (painter, ink) = ground(ui, rect, locked);
    let seconds = effects::reverb_seconds(effect);
    let room = timeline(&painter, rect, seconds, &ink);
    let most = (rect.height() - 12.0).max(0.0);
    let foot = rect.bottom() - 1.0;
    let mix = effects::number(effect, "mix");
    let wet = (mix / 50.0).min(1.0);
    let before = effects::number(effect, "pre_delay") / 1000.0;
    let decay = effects::number(effect, "decay").max(0.01);
    #[allow(clippy::cast_possible_truncation)]
    let x_of = |time: f64| room.left() + room.width() * (time / seconds) as f32;
    let first = x_of(before);
    let mut points = vec![pos2(first, foot)];
    let mut x = first;
    while x <= room.right() {
        let time = f64::from((x - first) / room.width().max(1.0)) * seconds;
        let left = (1.0 - time / decay).max(0.0);
        #[allow(clippy::cast_possible_truncation)]
        let high = if wet > 0.0 {
            most * (left * (0.25 + 0.75 * wet)) as f32
        } else {
            0.0
        };
        points.push(pos2(x, foot - high));
        x += 2.0;
    }
    curve(&painter, points, foot, &ink);
    #[allow(clippy::cast_possible_truncation)]
    let dry = most * (2.0 - mix / 50.0).clamp(0.0, 1.0) as f32;
    bar(&painter, room.left(), foot - dry, foot, ink.white(0.75));
}
