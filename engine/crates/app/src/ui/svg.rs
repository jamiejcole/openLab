// SPDX-License-Identifier: GPL-3.0-or-later

//! The icon drawings the macOS app shows, from the same SVG files (16 units square, lines one unit
//! wide), so both apps draw one picture. Each is read once, turned into outlines here, and drawn
//! into a texture at the size it is shown, in pixels, as a template: only its coverage counts, and
//! the colour is the caller's. Nothing in a file can panic this: what is not understood is left out.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};

use eframe::egui::{
    self, Color32, ColorImage, Context, Id, Painter, Rect, TextureHandle, TextureOptions, pos2,
    vec2,
};

/// The drawings' side, in their own units.
const SIDE: f32 = 16.0;
/// Samples a pixel is split into on each axis, for its coverage.
const SAMPLES: usize = 4;
/// Steps a curve is drawn with.
const CURVE_STEPS: usize = 16;

macro_rules! drawings {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../mac/openLab/Assets.xcassets/Icons/",
            $name, ".imageset/", $name, ".svg"
        )))),*]
    };
}

/// Every drawing, by its file name.
const FILES: &[(&str, &str)] = drawings![
    "active-cue-panic",
    "colour-locked",
    "colour-unlocked",
    "continue-auto",
    "continue-follow",
    "field-choose",
    "field-clear",
    "field-jump",
    "field-reveal",
    "flagged-inside",
    "flagged",
    "inspector-pop-in",
    "inspector-pop-out",
    "kind-arm",
    "kind-audio",
    "kind-devamp",
    "kind-disarm",
    "kind-fade",
    "kind-go-to",
    "kind-group-enter",
    "kind-group-next",
    "kind-group-playlist",
    "kind-group-random",
    "kind-group",
    "kind-load",
    "kind-memo",
    "kind-mic",
    "kind-midi",
    "kind-network",
    "kind-pause",
    "kind-reset",
    "kind-start",
    "kind-stop",
    "kind-target",
    "kind-text",
    "kind-timecode",
    "kind-video",
    "kind-wait",
    "layout-inspector",
    "layout-masthead",
    "layout-sidebar",
    "layout-toolbox",
    "list-cart",
    "output-overridden",
    "playhead",
    "preview",
    "audition",
    "settings",
    "state-broken",
    "state-crossfading",
    "state-loaded",
    "state-paused",
    "state-running",
    "state-stopping",
    "state-tailing",
    "status-alarm",
    "status-warning",
    "target-file-copying",
    "target-file",
    "time-toggle-up",
    "time-toggle",
    "transport-pause",
    "transport-reset",
    "transport-resume",
    "video-route",
    "video-stage",
    "warning-marker",
];

/// A point in the drawing's units.
type Point = (f32, f32);

/// One drawn part: outlines filled (non-zero winding), and lines stroked with round ends and
/// corners, `width` units wide.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub fill: Vec<Vec<Point>>,
    pub stroke: Vec<Vec<Point>>,
    pub width: f32,
}

/// A drawing: its parts in order.
pub type Drawing = Vec<Part>;

/// The names of every drawing there is.
pub fn names() -> impl Iterator<Item = &'static str> {
    FILES.iter().map(|(name, _)| *name)
}

fn parsed() -> &'static HashMap<&'static str, Drawing> {
    static ALL: OnceLock<HashMap<&'static str, Drawing>> = OnceLock::new();
    ALL.get_or_init(|| FILES.iter().map(|(n, text)| (*n, parse(text))).collect())
}

/// The drawing of this name; empty for a name there is none of.
pub fn drawing(name: &str) -> &'static [Part] {
    parsed().get(name).map_or(&[], Vec::as_slice)
}

/// A group's paint, which the elements inside it take unless they name their own.
#[derive(Clone, Copy)]
struct Paint<'t> {
    fill: Option<&'t str>,
    stroke: Option<&'t str>,
    width: Option<f32>,
}

impl<'t> Paint<'t> {
    fn within(self, tag: &'t str) -> Self {
        Self {
            fill: attribute(tag, "fill").or(self.fill),
            stroke: attribute(tag, "stroke").or(self.stroke),
            width: number_attribute(tag, "stroke-width").or(self.width),
        }
    }
}

/// Reads an SVG's `path`, `circle` and `rect` elements, with the paint of the `g` groups round
/// them.
pub fn parse(text: &str) -> Drawing {
    let mut parts = Vec::new();
    let mut rest = text;
    let none = Paint {
        fill: None,
        stroke: None,
        width: None,
    };
    let mut groups: Vec<Paint<'_>> = Vec::new();
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        rest = &rest[end..];
        let name = tag.split_whitespace().next().unwrap_or("");
        let around = groups.last().copied().unwrap_or(none);
        if name == "g" {
            if !tag.ends_with('/') {
                groups.push(around.within(tag));
            }
            continue;
        }
        if name == "/g" {
            groups.pop();
            continue;
        }
        let outline = match name {
            "path" => attribute(tag, "d").map(path).unwrap_or_default(),
            "circle" => {
                let n = |k| number_attribute(tag, k);
                match (n("cx"), n("cy"), n("r")) {
                    (Some(x), Some(y), Some(r)) => vec![ellipse(x, y, r, r)],
                    _ => Vec::new(),
                }
            }
            "rect" => {
                let n = |k| number_attribute(tag, k);
                match (n("width"), n("height")) {
                    (Some(w), Some(h)) => {
                        let (x, y) = (n("x").unwrap_or(0.0), n("y").unwrap_or(0.0));
                        let r = n("rx").or_else(|| n("ry")).unwrap_or(0.0);
                        vec![rounded(x, y, w, h, r.min(w / 2.0).min(h / 2.0))]
                    }
                    _ => Vec::new(),
                }
            }
            _ => continue,
        };
        // SVG's defaults: filled black, not stroked.
        let paint = around.within(tag);
        let fill = paint.fill.is_none_or(|f| f != "none");
        let stroke = paint.stroke.is_some_and(|s| s != "none");
        let width = paint.width.unwrap_or(1.0);
        parts.push(Part {
            fill: if fill {
                outline.iter().filter(|o| o.len() > 2).cloned().collect()
            } else {
                Vec::new()
            },
            stroke: if stroke { outline } else { Vec::new() },
            width,
        });
    }
    parts
}

fn attribute<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let mut from = 0;
    while let Some(at) = tag.get(from..)?.find(name) {
        let start = from + at;
        let before = tag[..start].chars().next_back();
        let after = &tag[start + name.len()..];
        if before.is_some_and(char::is_whitespace) && after.starts_with("=\"") {
            let value = &after[2..];
            return Some(&value[..value.find('"')?]);
        }
        from = start + name.len();
    }
    None
}

fn number_attribute(tag: &str, name: &str) -> Option<f32> {
    attribute(tag, name)?.trim().parse().ok()
}

/// Reads path data: every command SVG has, absolute and relative.
fn path(data: &str) -> Vec<Vec<Point>> {
    let mut scan = Scan { s: data, at: 0 };
    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut line: Vec<Point> = Vec::new();
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    let mut start = (0.0, 0.0);
    // The last control point, for S and T.
    let mut last_cubic: Option<Point> = None;
    let mut last_quad: Option<Point> = None;
    let mut command = 'M';
    loop {
        if let Some(c) = scan.command() {
            command = c;
        } else if scan.done() {
            break;
        } else if command == 'Z' || command == 'z' {
            // Numbers after a close: nothing they could mean.
            break;
        }
        let relative = command.is_ascii_lowercase();
        let (ox, oy) = if relative { (x, y) } else { (0.0, 0.0) };
        match command.to_ascii_uppercase() {
            'M' => {
                let Some((px, py)) = scan.pair() else { break };
                if line.len() > 1 {
                    out.push(std::mem::take(&mut line));
                }
                line.clear();
                (x, y) = (ox + px, oy + py);
                start = (x, y);
                line.push((x, y));
                // Pairs after a move are lines.
                command = if relative { 'l' } else { 'L' };
                last_cubic = None;
                last_quad = None;
                continue;
            }
            'L' => {
                let Some((px, py)) = scan.pair() else { break };
                (x, y) = (ox + px, oy + py);
                line.push((x, y));
                last_cubic = None;
                last_quad = None;
            }
            'H' => {
                let Some(px) = scan.number() else { break };
                x = ox + px;
                line.push((x, y));
                last_cubic = None;
                last_quad = None;
            }
            'V' => {
                let Some(py) = scan.number() else { break };
                y = oy + py;
                line.push((x, y));
                last_cubic = None;
                last_quad = None;
            }
            'C' | 'S' => {
                let first = if command.eq_ignore_ascii_case(&'C') {
                    let Some((ax, ay)) = scan.pair() else { break };
                    (ox + ax, oy + ay)
                } else {
                    last_cubic.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy))
                };
                let (Some((bx, by)), Some((ex, ey))) = (scan.pair(), scan.pair()) else {
                    break;
                };
                let second = (ox + bx, oy + by);
                let end = (ox + ex, oy + ey);
                cubic(&mut line, (x, y), first, second, end);
                (x, y) = end;
                last_cubic = Some(second);
                last_quad = None;
            }
            'Q' | 'T' => {
                let control = if command.eq_ignore_ascii_case(&'Q') {
                    let Some((ax, ay)) = scan.pair() else { break };
                    (ox + ax, oy + ay)
                } else {
                    last_quad.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy))
                };
                let Some((ex, ey)) = scan.pair() else { break };
                let end = (ox + ex, oy + ey);
                let first = (
                    x + (control.0 - x) * 2.0 / 3.0,
                    y + (control.1 - y) * 2.0 / 3.0,
                );
                let second = (
                    end.0 + (control.0 - end.0) * 2.0 / 3.0,
                    end.1 + (control.1 - end.1) * 2.0 / 3.0,
                );
                cubic(&mut line, (x, y), first, second, end);
                (x, y) = end;
                last_quad = Some(control);
                last_cubic = None;
            }
            'A' => {
                let (Some((rx, ry)), Some(turn), Some(large), Some(sweep), Some((ex, ey))) = (
                    scan.pair(),
                    scan.number(),
                    scan.flag(),
                    scan.flag(),
                    scan.pair(),
                ) else {
                    break;
                };
                let end = (ox + ex, oy + ey);
                arc(&mut line, (x, y), (rx, ry), turn, large, sweep, end);
                (x, y) = end;
                last_cubic = None;
                last_quad = None;
            }
            'Z' => {
                if line.len() > 1 {
                    line.push(start);
                    out.push(std::mem::take(&mut line));
                }
                (x, y) = start;
                line.push(start);
                last_cubic = None;
                last_quad = None;
            }
            _ => break,
        }
    }
    if line.len() > 1 {
        out.push(line);
    }
    out
}

struct Scan<'s> {
    s: &'s str,
    at: usize,
}

impl Scan<'_> {
    fn skip(&mut self) {
        let rest = self.s.get(self.at..).unwrap_or("");
        let skipped = rest.len() - rest.trim_start_matches([' ', ',', '\n', '\t', '\r']).len();
        self.at += skipped;
    }

    fn done(&mut self) -> bool {
        self.skip();
        self.at >= self.s.len()
    }

    fn command(&mut self) -> Option<char> {
        self.skip();
        let c = self.s.get(self.at..)?.chars().next()?;
        if c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E') {
            self.at += 1;
            Some(c)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let rest = self.s.get(self.at..)?;
        let bytes = rest.as_bytes();
        let mut end = 0;
        let mut dot = false;
        let mut digits = false;
        if matches!(bytes.first(), Some(b'-' | b'+')) {
            end = 1;
        }
        while let Some(&b) = bytes.get(end) {
            match b {
                b'0'..=b'9' => digits = true,
                b'.' if !dot => dot = true,
                b'e' | b'E' if digits => {
                    end += 1;
                    if matches!(bytes.get(end), Some(b'-' | b'+')) {
                        end += 1;
                    }
                    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                        end += 1;
                    }
                    break;
                }
                _ => break,
            }
            end += 1;
        }
        let value = rest.get(..end)?.parse::<f32>().ok()?;
        self.at += end;
        value.is_finite().then_some(value)
    }

    /// An arc's flag: one digit, which may run into the next number.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = self.s.get(self.at..)?.chars().next()?;
        let flag = match c {
            '0' => false,
            '1' => true,
            _ => return None,
        };
        self.at += 1;
        Some(flag)
    }

    fn pair(&mut self) -> Option<Point> {
        Some((self.number()?, self.number()?))
    }
}

fn cubic(line: &mut Vec<Point>, from: Point, a: Point, b: Point, to: Point) {
    for i in 1..=CURVE_STEPS {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / CURVE_STEPS as f32;
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        line.push((
            w[0] * from.0 + w[1] * a.0 + w[2] * b.0 + w[3] * to.0,
            w[0] * from.1 + w[1] * a.1 + w[2] * b.1 + w[3] * to.1,
        ));
    }
}

/// An elliptical arc from its ends (SVG's own description), as SVG's appendix turns it into a
/// centre and angles.
fn arc(
    line: &mut Vec<Point>,
    from: Point,
    radii: Point,
    turn: f32,
    large: bool,
    sweep: bool,
    to: Point,
) {
    let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        line.push(to);
        return;
    }
    let phi = turn.to_radians();
    let (sin, cos) = phi.sin_cos();
    let dx = (from.0 - to.0) / 2.0;
    let dy = (from.1 - to.1) / 2.0;
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let grow = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if grow > 1.0 {
        rx *= grow.sqrt();
        ry *= grow.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut k = if den == 0.0 {
        0.0
    } else {
        (num / den).max(0.0).sqrt()
    };
    if large == sweep {
        k = -k;
    }
    let cx1 = k * rx * y1 / ry;
    let cy1 = -k * ry * x1 / rx;
    let cx = cos * cx1 - sin * cy1 + (from.0 + to.0) / 2.0;
    let cy = sin * cx1 + cos * cy1 + (from.1 + to.1) / 2.0;
    let angle = |ux: f32, uy: f32| uy.atan2(ux);
    let start = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut delta = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry) - start;
    if sweep && delta < 0.0 {
        delta += TAU;
    } else if !sweep && delta > 0.0 {
        delta -= TAU;
    }
    for i in 1..=CURVE_STEPS {
        #[allow(clippy::cast_precision_loss)]
        let a = start + delta * i as f32 / CURVE_STEPS as f32;
        let (s, c) = a.sin_cos();
        line.push((
            cx + cos * rx * c - sin * ry * s,
            cy + sin * rx * c + cos * ry * s,
        ));
    }
    if let Some(last) = line.last_mut() {
        *last = to;
    }
}

fn ellipse(x: f32, y: f32, rx: f32, ry: f32) -> Vec<Point> {
    let steps = CURVE_STEPS * 2;
    (0..=steps)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let a = TAU * i as f32 / steps as f32;
            (x + rx * a.cos(), y + ry * a.sin())
        })
        .collect()
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Point> {
    if r <= 0.0 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    }
    let mut out = Vec::new();
    let corners = [
        (x + w - r, y + r, -0.25),
        (x + w - r, y + h - r, 0.0),
        (x + r, y + h - r, 0.25),
        (x + r, y + r, 0.5),
    ];
    for (cx, cy, from) in corners {
        for i in 0..=CURVE_STEPS / 2 {
            #[allow(clippy::cast_precision_loss)]
            let a = (from + 0.25 * i as f32 / (CURVE_STEPS / 2) as f32) * TAU;
            out.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    if let Some(&first) = out.first() {
        out.push(first);
    }
    out
}

/// The drawing's coverage at `px` pixels square, one value from 0 to 255 a pixel, rows from the
/// top.
pub fn coverage(drawing: &[Part], px: usize) -> Vec<u8> {
    let grid = px * SAMPLES;
    let mut hit = vec![false; grid * grid];
    #[allow(clippy::cast_precision_loss)]
    let scale = grid as f32 / SIDE;
    for part in drawing {
        fill(&mut hit, grid, scale, &part.fill);
        for line in &part.stroke {
            stroke(&mut hit, grid, scale, line, part.width * scale / 2.0);
        }
    }
    let mut out = vec![0u8; px * px];
    for (i, value) in out.iter_mut().enumerate() {
        let (row, col) = (i / px, i % px);
        let mut count = 0usize;
        for sy in 0..SAMPLES {
            let at = (row * SAMPLES + sy) * grid + col * SAMPLES;
            count += hit
                .get(at..at + SAMPLES)
                .map_or(0, |s| s.iter().filter(|h| **h).count());
        }
        // At most SAMPLES² of 16 samples: 255 for all.
        *value = u8::try_from(count * 255 / (SAMPLES * SAMPLES)).unwrap_or(255);
    }
    out
}

/// Marks the samples inside the outlines, by the non-zero rule, a row at a time.
fn fill(hit: &mut [bool], grid: usize, scale: f32, outlines: &[Vec<Point>]) {
    if outlines.is_empty() {
        return;
    }
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for row in 0..grid {
        #[allow(clippy::cast_precision_loss)]
        let y = row as f32 + 0.5;
        crossings.clear();
        for outline in outlines {
            for pair in outline.windows(2) {
                let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
                    continue;
                };
                let (ay, by) = (a.1 * scale, b.1 * scale);
                if (ay <= y) != (by <= y) {
                    let t = (y - ay) / (by - ay);
                    let x = (a.0 + (b.0 - a.0) * t) * scale;
                    crossings.push((x, if by > ay { 1 } else { -1 }));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0;
        let mut from = 0.0;
        for &(x, dir) in &crossings {
            if winding != 0 {
                mark_span(hit, grid, row, from, x);
            }
            winding += dir;
            from = x;
        }
    }
}

fn mark_span(hit: &mut [bool], grid: usize, row: usize, from: f32, to: f32) {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation
    )]
    let (start, end) = (
        (from - 0.5).ceil().max(0.0) as usize,
        ((to - 0.5).floor().max(-1.0) + 1.0).min(grid as f32) as usize,
    );
    for col in start..end {
        if let Some(h) = hit.get_mut(row * grid + col) {
            *h = true;
        }
    }
}

/// Marks the samples within `half` of the line: round ends and round corners, as the files ask.
fn stroke(hit: &mut [bool], grid: usize, scale: f32, line: &[Point], half: f32) {
    for pair in line.windows(2) {
        let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let (ax, ay, bx, by) = (a.0 * scale, a.1 * scale, b.0 * scale, b.1 * scale);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_sign_loss,
            clippy::cast_possible_truncation
        )]
        let clamp = |v: f32| v.clamp(0.0, grid as f32) as usize;
        let (x0, x1) = (
            clamp(ax.min(bx) - half - 1.0),
            clamp(ax.max(bx) + half + 1.0),
        );
        let (y0, y1) = (
            clamp(ay.min(by) - half - 1.0),
            clamp(ay.max(by) + half + 1.0),
        );
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx * dx + dy * dy;
        for row in y0..y1 {
            for col in x0..x1 {
                #[allow(clippy::cast_precision_loss)]
                let (px, py) = (col as f32 + 0.5, row as f32 + 0.5);
                let t = if length > 0.0 {
                    (((px - ax) * dx + (py - ay) * dy) / length).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (ax + dx * t - px, ay + dy * t - py);
                if ex * ex + ey * ey <= half * half
                    && let Some(h) = hit.get_mut(row * grid + col)
                {
                    *h = true;
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct Textures(Arc<std::sync::Mutex<HashMap<(&'static str, usize), TextureHandle>>>);

/// The drawing of this name at `px` pixels square, as a white texture to tint.
fn texture(ctx: &Context, name: &'static str, px: usize) -> Option<TextureHandle> {
    let cache = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Textures>(Id::unique("svg icons"))
            .clone()
    });
    let mut map = cache.0.lock().ok()?;
    if let Some(found) = map.get(&(name, px)) {
        return Some(found.clone());
    }
    let alpha = coverage(drawing(name), px);
    let image = ColorImage::from_rgba_premultiplied(
        [px, px],
        &alpha
            .iter()
            .flat_map(|a| [*a, *a, *a, *a])
            .collect::<Vec<u8>>(),
    );
    let handle = ctx.load_texture(format!("icon {name} {px}"), image, TextureOptions::NEAREST);
    map.insert((name, px), handle.clone());
    Some(handle)
}

/// Draws the drawing named `name` filling `rect` (made square about its centre and put on whole
/// pixels, as AppKit draws an image at whole points), in `colour`. False if there is no such
/// drawing.
pub fn paint(painter: &Painter, rect: Rect, name: &str, colour: Color32) -> bool {
    let Some(&(name, _)) = FILES.iter().find(|(n, _)| *n == name) else {
        return false;
    };
    let ppp = painter.ctx().pixels_per_point();
    let side = rect.width().min(rect.height());
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = (side * ppp).round().max(1.0) as usize;
    let Some(texture) = texture(painter.ctx(), name, px) else {
        return false;
    };
    #[allow(clippy::cast_precision_loss)]
    let size = px as f32 / ppp;
    let min = rect.center() - vec2(size, size) / 2.0;
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.image(
        texture.id(),
        Rect::from_min_size(min, vec2(size, size)),
        uv,
        colour,
    );
    true
}

/// For a test or a picture: the egui context's own cache is not needed.
pub fn image(name: &str, px: usize) -> Option<egui::ColorImage> {
    let drawing = parsed().get(name)?;
    let alpha = coverage(drawing, px);
    Some(ColorImage::from_rgba_premultiplied(
        [px, px],
        &alpha
            .iter()
            .flat_map(|a| [*a, *a, *a, *a])
            .collect::<Vec<u8>>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_reads_into_something_drawn() {
        for name in names() {
            let d = drawing(name);
            assert!(
                d.iter().any(|p| !p.fill.is_empty() || !p.stroke.is_empty()),
                "{name} drew nothing"
            );
            let alpha = coverage(d, 16);
            assert!(alpha.iter().any(|a| *a > 0), "{name} covers nothing");
        }
    }

    /// A group's fill and stroke reach the shapes in it: the cart's mark is four outlined
    /// squares, not four filled ones.
    #[test]
    fn a_groups_paint_reaches_its_shapes() {
        let d = drawing("list-cart");
        assert_eq!(d.len(), 4);
        assert!(d.iter().all(|p| p.fill.is_empty() && !p.stroke.is_empty()));
        let own = parse(
            r##"<g fill="none"><rect width="2" height="2" fill="#000"/></g><rect width="1" height="1"/>"##,
        );
        assert!(own.iter().all(|p| !p.fill.is_empty()));
    }

    #[test]
    fn a_one_unit_line_at_sixteen_pixels_covers_one_pixel() {
        let d = parse(r##"<path fill="none" stroke="#000" stroke-width="1" d="M2 8.5h12"/>"##);
        let alpha = coverage(&d, 16);
        let row = |r: usize| alpha[r * 16 + 8];
        assert_eq!(row(8), 255);
        assert_eq!(row(7), 0);
        assert_eq!(row(9), 0);
    }

    #[test]
    fn relative_moves_arcs_and_flags_that_run_together_read() {
        // As the files write them: "a.8.8 0 0 1-.7 1.2" and flags with no space after.
        let d = parse(
            r##"<path fill="none" stroke="#000" d="M 8.7 3.2l4.75 8.3a.8.8 0 0 1-.7 1.2h-9.5a.8.8 0 0 1-.7-1.2z"/>"##,
        );
        let line = d[0].stroke.concat();
        let last = line.last().copied().unwrap();
        assert!(
            (last.0 - 8.7).abs() < 1e-3 && (last.1 - 3.2).abs() < 1e-3,
            "{last:?}"
        );
        assert!(
            line.iter()
                .any(|p| (p.0 - 3.25).abs() < 1e-3 && (p.1 - 12.7).abs() < 1e-3)
        );
    }

    #[test]
    fn a_damaged_file_draws_what_it_can_and_never_panics() {
        for text in [
            "",
            "<",
            "<path d=\"M",
            "<path d=\"M1 1 L\"/>",
            "<path d=\"A1 1 0 2 1 4 4\"/>",
            "<circle r=\"x\"/>",
            "<rect width=\"1e40\" height=\"-3\"/>",
            "<path d=\"M1e999 0 L 1 1\"/>",
            "<path d=\"Z 1 2 3\"/>",
            "<path d=\"M0 0 a0 0 0 1 1 0 0\"/>",
        ] {
            let d = parse(text);
            let _ = coverage(&d, 8);
        }
    }
}
