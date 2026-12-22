// SPDX-License-Identifier: GPL-3.0-or-later

//! The Layout tab's canvas: the stage to scale with its regions, each in its colour, those that
//! blend hatched where they do. A drag moves a region or one of its sides, or draws a new one;
//! the arrow keys move the chosen one.

use eframe::egui::{
    self, Align2, Color32, Painter, Rect, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, vec2,
};
use openlab_core::{Command, MAX_REGIONS, Region, RegionId};

use super::part;
use super::stage_editor::{Editor, Scene, arrows, take_keys};
use super::stage_table;
use super::stage_tools::{self, Edges, Hold, Place};
use crate::strings::settings as words;
use crate::ui::controls::{self, Size};
use crate::ui::theme::{Look, bold};
use crate::ui::window::View;

/// The room round the stage, and how near a side a press takes it, in points.
const MARGIN: f32 = 12.0;
const GRAB: f32 = 5.0;

/// What a drag on the canvas is doing.
#[derive(Clone, Debug)]
pub enum Gesture {
    /// Moving a region (no edges) or its edges, from where it was and where the press was.
    Region {
        id: RegionId,
        start: Place,
        edges: Edges,
        from: egui::Pos2,
        key: String,
    },
    /// Drawing a new region, in stage pixels.
    Draw { from: (f64, f64), to: (f64, f64) },
}

/// The dark or light ground a canvas stands on, as AppKit's behind a page.
pub fn ground(look: &Look) -> Color32 {
    Color32::from_gray(if look.dark { 20 } else { 160 })
}

/// A canvas in `room`: fitted to it, or at the editor's scale and scrolled when it is larger.
/// `size` is what is drawn in pixels and `margin` the room round it.
pub fn scrolled(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    room: Rect,
    size: (u32, u32),
    margin: f32,
    draw: impl FnOnce(&mut Ui, &mut View<'_>, &mut Editor, Rect),
) {
    if !room.is_positive() {
        return;
    }
    ui.painter().rect_filled(room, 0, ground(&view.look));
    let mut inner = part(ui, room, room);
    let Some(scale) = editor.scale else {
        draw(&mut inner, view, editor, room);
        return;
    };
    let scale = f32::from(scale) / 100.0;
    let whole = (vec2(size.0 as f32, size.1 as f32) * scale).round() + vec2(margin, margin) * 2.0;
    let whole = whole.max(room.size());
    let mut area = ScrollArea::both()
        .id_salt(("stage canvas", editor.warping))
        .auto_shrink(false)
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
        );
    if std::mem::take(&mut editor.centre) {
        area = area.scroll_offset(((whole - room.size()) / 2.0).max(egui::Vec2::ZERO));
    }
    area.show(&mut inner, |ui| {
        let (rect, _) = ui.allocate_exact_size(whole, Sense::hover());
        draw(ui, view, editor, rect);
    });
}

/// A picture of `size` pixels fitted in `area` inside `margin`, its shape kept.
pub fn fitted(area: Rect, size: (u32, u32), margin: f32) -> Rect {
    let room = area.shrink(margin);
    let size = vec2(size.0 as f32, size.1 as f32);
    if !room.is_positive() || size.x <= 0.0 || size.y <= 0.0 {
        return Rect::NOTHING;
    }
    let scale = (room.width() / size.x).min(room.height() / size.y);
    let size = size * scale;
    Rect::from_min_size((room.center() - size / 2.0).round(), size)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, room: Rect) {
    let size = (scene.stage.width, scene.stage.height);
    scrolled(
        ui,
        view,
        editor,
        room,
        size,
        MARGIN,
        |ui, view, editor, area| {
            let frame = fitted(area, size, MARGIN);
            let response = ui.interact(
                area,
                ui.make_persistent_id("stage canvas"),
                Sense::click_and_drag(),
            );
            response.widget_info(|| WidgetInfo::labeled(Role::Image, true, words::CANVAS));
            if !frame.is_positive() {
                return;
            }
            let on = Mapped {
                frame,
                scale: frame.width() / scene.stage.width.max(1) as f32,
            };
            pointer(ui, view, editor, scene, on, &response);
            if take_keys(ui, editor, &response) {
                keys(ui, view, editor, scene);
            }
            draw(ui.painter(), &view.look, editor, scene, on);
        },
    );
}

/// The stage's rectangle on the canvas and the points a stage pixel takes.
#[derive(Clone, Copy)]
struct Mapped {
    frame: Rect,
    scale: f32,
}

impl Mapped {
    fn rect(&self, p: Place) -> Rect {
        Rect::from_min_size(
            self.frame.min + vec2(p.x as f32, p.y as f32) * self.scale,
            vec2(p.width as f32, p.height as f32) * self.scale,
        )
    }

    fn stage(&self, p: egui::Pos2) -> (f64, f64) {
        let at = (p - self.frame.min) / self.scale;
        (at.x.into(), at.y.into())
    }
}

/// The sides of a region drawn at `rect` a press at `p` takes; none inside it or away from it.
fn edges(rect: Rect, p: egui::Pos2) -> Edges {
    if !rect.expand(GRAB).contains(p) {
        return Edges::default();
    }
    // A region too small to have an inside is moved, not resized, by its middle.
    let near = GRAB.min(rect.width() / 3.0).min(rect.height() / 3.0);
    Edges {
        left: (p.x - rect.left()).abs() <= near,
        right: (p.x - rect.right()).abs() <= near,
        top: (p.y - rect.top()).abs() <= near,
        bottom: (p.y - rect.bottom()).abs() <= near,
    }
}

fn pointer(
    ui: &Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    on: Mapped,
    response: &egui::Response,
) {
    let (pressed, down, at, origin, free) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
            i.pointer.press_origin(),
            i.modifiers.command,
        )
    });
    let regions = &scene.stage.regions;
    if pressed
        && response.contains_pointer()
        && let Some(p) = origin.or(at)
    {
        editor.gesture = None;
        if editor.drawing() {
            let from = on.stage(p);
            editor.gesture = Some(Gesture::Draw { from, to: from });
        } else {
            // The chosen region's sides first: they can lie under a region drawn over it.
            let rect = |r: &Region| on.rect(Place::of(r));
            let sides = scene
                .chosen
                .and_then(|i| regions.get(i))
                .filter(|r| edges(rect(r), p).any());
            let hit = sides.or_else(|| regions.iter().rev().find(|r| rect(r).contains(p)));
            if let Some(region) = hit {
                editor.choose(region.id);
                editor.gesture = Some(Gesture::Region {
                    id: region.id,
                    start: Place::of(region),
                    edges: edges(rect(region), p),
                    from: p,
                    key: uuid::Uuid::new_v4().to_string(),
                });
            }
        }
    }
    let Some(p) = at else {
        return;
    };
    match editor.gesture.take() {
        Some(Gesture::Region {
            id,
            start,
            edges,
            from,
            key,
        }) => {
            // Its region went while it was dragged: the drag ends.
            let Some(region) = regions.iter().find(|r| r.id == id) else {
                return;
            };
            let others: Vec<Place> = regions
                .iter()
                .filter(|r| r.id != id)
                .map(Place::of)
                .collect();
            let hold = Hold {
                stage: scene.size(),
                others: &others,
                snap: (!free).then_some(f64::from(GRAB / on.scale)),
            };
            let by = (p - from) / on.scale;
            let (dx, dy) = (f64::from(by.x), f64::from(by.y));
            let to = match (p == from, edges.any()) {
                // A press alone moves nothing, whatever it could snap to.
                (true, _) => start,
                (_, true) => stage_tools::resized(start, edges, dx, dy, hold),
                (_, false) => stage_tools::moved(start, dx, dy, hold),
            };
            if to != Place::of(region)
                && let Some(property) = to.property()
            {
                let command = Command::SetRegionProperty {
                    stage: scene.stage.id,
                    id,
                    property,
                };
                editor.drag(view, command, &key);
            }
            if down {
                editor.gesture = Some(Gesture::Region {
                    id,
                    start,
                    edges,
                    from,
                    key,
                });
            }
        }
        Some(Gesture::Draw { from, .. }) => {
            let to = on.stage(p);
            if down {
                editor.gesture = Some(Gesture::Draw { from, to });
            } else if let Some(place) = stage_tools::drawn(from, to, scene.size()) {
                draw_region(view, editor, scene, place);
            }
        }
        None => {}
    }
}

/// A rectangle drawn becomes a region on no route.
fn draw_region(view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, place: Place) {
    if scene.stage.regions.len() >= MAX_REGIONS {
        editor.refuse(words::too_many_regions(MAX_REGIONS));
        return;
    }
    let side = |v: i64| u32::try_from(v).unwrap_or(0);
    let id = RegionId(uuid::Uuid::new_v4());
    let mut region = Region::whole(id, None, side(place.width), side(place.height));
    (region.x, region.y) = (side(place.x), side(place.y));
    stage_table::add(view, editor, scene, region);
}

/// The arrow keys move the chosen region a pixel, ten with Shift; with Alt they size it.
fn keys(ui: &Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>) {
    let Some(region) = scene.chosen.and_then(|i| scene.stage.regions.get(i)) else {
        return;
    };
    let mut at = Place::of(region);
    for (dx, dy, modifiers) in arrows(ui) {
        let to = stage_tools::nudged(at, dx, dy, modifiers.alt, scene.size());
        if to != at
            && let Some(property) = to.property()
        {
            editor.set_region(view, region.id, property);
            at = to;
        }
    }
}

fn draw(painter: &Painter, look: &Look, editor: &Editor, scene: &Scene<'_>, on: Mapped) {
    let stage = on.frame;
    painter.rect_filled(stage, 0, Color32::from_gray(245));
    // Eighths of the stage each way, the middle ones darker.
    for i in 1..8u8 {
        let part = f32::from(i) / 8.0;
        let x = (stage.left() + stage.width() * part).round() + 0.5;
        let y = (stage.top() + stage.height() * part).round() + 0.5;
        let line = Stroke::new(1.0, Color32::from_gray(if i == 4 { 158 } else { 204 }));
        painter.line_segment([pos2(x, stage.top()), pos2(x, stage.bottom())], line);
        painter.line_segment([pos2(stage.left(), y), pos2(stage.right(), y)], line);
    }
    painter.rect_stroke(
        stage,
        0,
        Stroke::new(1.0, Color32::from_gray(77)),
        StrokeKind::Inside,
    );
    let rects: Vec<Rect> = scene
        .stage
        .regions
        .iter()
        .map(|r| on.rect(Place::of(r)))
        .collect();
    let routed = |r: &Region| scene.route(r.route);
    for (i, (region, rect)) in scene.stage.regions.iter().zip(&rects).enumerate() {
        let chosen = scene.chosen == Some(i);
        let colour = stage_tools::colour(i);
        // One on no route is lighter, and dashed.
        let (alpha, dashed) = match (routed(region).is_some(), chosen) {
            (true, true) => (0.62, false),
            (true, false) => (0.3, false),
            (false, true) => (0.4, true),
            (false, false) => (0.16, true),
        };
        painter.rect_filled(*rect, 0, colour.gamma_multiply(alpha));
        let stroke = Stroke::new(if chosen { 2.5 } else { 1.5 }, colour);
        outline(painter, rect.shrink(1.0), stroke, dashed);
    }
    if !scene.hard {
        hatch(painter, stage, &blended(scene, &rects, on));
    }
    let ink = if scene.light {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    for (region, rect) in scene.stage.regions.iter().zip(&rects) {
        if !scene.grids.contains(&region.id) {
            continue;
        }
        let clipped = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        for bar in stage_tools::grid_bars(scene.size(), Place::of(region)) {
            let bar = Rect::from_min_size(
                stage.min + bar.min.to_vec2() * on.scale,
                (bar.size() * on.scale).max(vec2(1.0, 1.0)),
            );
            clipped.rect_filled(bar, 0, ink);
        }
    }
    if let Some(Gesture::Draw { from, to }) = editor.gesture
        && let Some(place) = stage_tools::drawn(from, to, scene.size())
    {
        let rect = on.rect(place);
        painter.rect_filled(rect, 0, look.accent.gamma_multiply(0.15));
        outline(
            painter,
            rect.shrink(0.5),
            Stroke::new(1.0, look.accent),
            true,
        );
    }
    labels(painter, scene, &rects, stage);
}

/// The stage's name and size at its middle, and each region's letter and route at its own.
fn labels(painter: &Painter, scene: &Scene<'_>, rects: &[Rect], stage: Rect) {
    let medium = controls::font(Size::Small);
    let room = stage.width() - 12.0;
    let name = cut(painter, &scene.stage.name, room, &medium);
    let size = words::pixel_size(scene.stage.width, scene.stage.height);
    tag(
        painter,
        &format!("{name}\n{size}"),
        stage.center(),
        stage,
        &medium,
    );
    for (i, (region, rect)) in scene.stage.regions.iter().zip(rects).enumerate() {
        let letter = stage_tools::letter(i);
        let text = scene
            .route(region.route)
            .map_or(letter.clone(), |r| words::region_on(&letter, &r.name));
        // One over the stage's middle has its label under the stage's own; where two meet in the
        // middle, the one right of it or under it does.
        let mut at = rect.center();
        let middle = stage.center();
        let over = rect.contains(middle) && middle.x < rect.right() && middle.y < rect.bottom();
        if over && rect.height() > 60.0 {
            at.y += 26.0;
        }
        let font = if scene.chosen == Some(i) {
            bold(Size::Small.font())
        } else {
            medium.clone()
        };
        tag(painter, &text, at, *rect, &font);
    }
}

/// `text` with its end cut and an ellipsis put, to be `width` at most.
fn cut(painter: &Painter, text: &str, width: f32, font: &egui::FontId) -> String {
    let wide = |t: String| {
        painter
            .layout_no_wrap(t, font.clone(), Color32::BLACK)
            .size()
            .x
    };
    if wide(text.to_owned()) <= width {
        return text.to_owned();
    }
    let mut kept: Vec<char> = text.chars().collect();
    while !kept.is_empty() {
        kept.pop();
        let shown: String = kept.iter().chain(&['\u{2026}']).collect();
        if wide(shown.clone()) <= width {
            return shown;
        }
    }
    "\u{2026}".to_owned()
}

/// Words on a small white tag centred on `at`; nothing where it does not fit in `room`.
fn tag(painter: &Painter, text: &str, at: egui::Pos2, room: Rect, font: &egui::FontId) {
    let mut job =
        egui::text::LayoutJob::simple(text.to_owned(), font.clone(), Color32::BLACK, f32::INFINITY);
    job.halign = egui::Align::Center;
    let galley = painter.layout_job(job);
    let size = galley.size().ceil() + vec2(10.0, 4.0);
    if size.x > room.width() - 2.0 || size.y > room.height() - 2.0 {
        return;
    }
    let rect = Rect::from_min_size((at - size / 2.0).round(), size);
    painter.rect_filled(rect, 0, Color32::from_white_alpha(235));
    painter.rect_stroke(
        rect,
        0,
        Stroke::new(1.0, Color32::from_gray(64)),
        StrokeKind::Inside,
    );
    let top = Align2::CENTER_CENTER
        .align_size_within_rect(galley.size(), rect)
        .top();
    painter.galley(pos2(rect.center().x, top), galley, Color32::BLACK);
}

/// A rectangle's outline, whole or in dashes.
fn outline(painter: &Painter, rect: Rect, stroke: Stroke, dashed: bool) {
    if !dashed {
        painter.rect_stroke(rect, 0, stroke, StrokeKind::Middle);
        return;
    }
    let path = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    painter.extend(Shape::dashed_line(&path, stroke, 6.0, 4.0));
}

/// Where the regions blend on the canvas: an automatic one where another that blends covers it, a
/// typed one across its own widths.
fn blended(scene: &Scene<'_>, rects: &[Rect], on: Mapped) -> Vec<Rect> {
    let blends = |i: usize| {
        scene
            .widths
            .get(i)
            .is_some_and(|w| w.iter().any(|side| *side > 0))
    };
    let mut out: Vec<Rect> = Vec::new();
    for (i, (region, rect)) in scene.stage.regions.iter().zip(rects).enumerate() {
        if !blends(i) {
            continue;
        }
        if region.blend.auto {
            for (j, other) in rects.iter().enumerate() {
                let both = rect.intersect(*other);
                if j != i && blends(j) && both.is_positive() && !out.contains(&both) {
                    out.push(both);
                }
            }
            continue;
        }
        let [top, left, right, bottom] = scene
            .widths
            .get(i)
            .copied()
            .unwrap_or_default()
            .map(|w| w as f32 * on.scale);
        let (min, max) = (rect.min, rect.max);
        out.extend(
            [
                (top, Rect::from_min_max(min, pos2(max.x, min.y + top))),
                (left, Rect::from_min_max(min, pos2(min.x + left, max.y))),
                (right, Rect::from_min_max(pos2(max.x - right, min.y), max)),
                (bottom, Rect::from_min_max(pos2(min.x, max.y - bottom), max)),
            ]
            .into_iter()
            .filter_map(|(width, band)| (width > 0.0).then_some(band)),
        );
    }
    out
}

/// Slanted lines every 8 points across the areas, from the stage's corner so they line up, each
/// drawn once where two areas cross.
fn hatch(painter: &Painter, stage: Rect, areas: &[Rect]) {
    let Some(whole) = areas.iter().copied().reduce(|a, b| a.union(b)) else {
        return;
    };
    let stroke = Stroke::new(1.0, HATCH);
    let mut x = stage.left() + ((whole.left() - whole.height() - stage.left()) / 8.0).floor() * 8.0;
    while x < whole.right() {
        for (from, to) in crossings(x, whole.top(), areas) {
            let at = |t: f32| pos2(x + t, whole.top() + t);
            painter.line_segment([at(from), at(to)], stroke);
        }
        x += 8.0;
    }
}

/// The hatch's colour: a dark grey, under half of it opaque.
const HATCH: Color32 = Color32::from_rgba_premultiplied(17, 17, 17, 115);

/// The stretches of the line that starts at `(x, top)` and falls one point for each across that
/// lie in any of `areas`, joined where they meet.
fn crossings(x: f32, top: f32, areas: &[Rect]) -> Vec<(f32, f32)> {
    let mut parts: Vec<(f32, f32)> = areas
        .iter()
        .map(|r| {
            (
                (r.left() - x).max(r.top() - top),
                (r.right() - x).min(r.bottom() - top),
            )
        })
        .filter(|(from, to)| to > from)
        .collect();
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (from, to) in parts {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Areas that cross are hatched once where they do.
    #[test]
    fn hatched_areas_that_cross_share_their_lines() {
        let a = Rect::from_min_max(pos2(0.0, 0.0), pos2(10.0, 40.0));
        let b = Rect::from_min_max(pos2(5.0, 0.0), pos2(20.0, 40.0));
        assert_eq!(crossings(0.0, 0.0, &[b, a]), vec![(0.0, 20.0)]);
        let c = Rect::from_min_max(pos2(30.0, 0.0), pos2(40.0, 40.0));
        assert_eq!(
            crossings(0.0, 0.0, &[a, c]),
            vec![(0.0, 10.0), (30.0, 40.0)]
        );
    }

    /// A press near a side takes it, and a region a few points wide is moved by its middle.
    #[test]
    fn a_press_near_a_side_takes_it() {
        let rect = Rect::from_min_max(pos2(100.0, 100.0), pos2(300.0, 200.0));
        let corner = edges(rect, pos2(297.0, 203.0));
        assert!(corner.right && corner.bottom && !corner.left && !corner.top);
        assert!(!edges(rect, pos2(200.0, 150.0)).any());
        assert!(!edges(rect, pos2(310.0, 150.0)).any());
        let thin = Rect::from_min_max(pos2(0.0, 0.0), pos2(6.0, 200.0));
        assert!(!edges(thin, pos2(3.0, 100.0)).any());
    }
}
