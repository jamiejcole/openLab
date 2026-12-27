// SPDX-License-Identifier: GPL-3.0-or-later

//! Geometry: where a Video or Text cue's picture sits on its stage. On the left its placement
//! and layer, and in custom placement its crop; in the middle its opacity and smoothing, and the
//! fill style or its position, scale, rotation and anchor, each with a reset; on the right the
//! picture on its stage, which a drag moves and a scroll scales.

use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Response, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2,
    vec2,
};
use openlab_core::protocol::{WireProblem, WireWarning};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{
    Axis, Cue, CueKind, FillStyle, MAX_SCALE, MAX_TRANSLATION, MediaRef, Quad, TextAlign,
    TextStyle, VideoGeometry, quad,
};

use super::basics::whole_path;
use super::{Chosen, Entry, change, entry, pick, scrub, short};
use crate::client::Doc;
use crate::geometry::{self, Field, Reset};
use crate::store::Store;
use crate::strings;
use crate::styled::Words;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::first_frames;
use crate::ui::icons::{self, Icon};
use crate::ui::remote_stills;
use crate::ui::styled_text::Draw;
use crate::ui::theme::Look;
use crate::ui::window::{Do, View};

/// The columns' widths, as the macOS app's: fixed, only the preview changes.
pub const LEFT_W: f32 = 185.0;
pub const MIDDLE_W: f32 = 300.0;
/// The room round the columns' controls.
const INSET: f32 = 12.0;
/// A value's box, and a turn's; a Video cue's boxes are taller than a Fade's.
pub const BOX: f32 = 56.0;
/// A value field's height: the Mac's small fields stand 24 points high in its grid (measured).
const FIELD_H: f32 = 24.0;
pub const FADE_BOX_H: f32 = 14.0;
pub const TURN_BOX: f32 = 50.0;
/// The words before the left column's rows and the middle's.
const LEFT_LABELS: f32 = 58.0;
const LABELS: f32 = 78.0;
/// Between rows (a pitch of 34 points, as the macOS app's grid sets its rows on their
/// baselines), between a row's words and its controls, and between the controls.
pub const ROW_GAP: f32 = 10.0;
const LABEL_GAP: f32 = 8.0;
const CROP_GAP: f32 = 4.0;
pub const LINE_GAP: f32 = 4.0;
/// The preview's colours: round the stage, the stage, its edge, the picture's edge and its
/// anchor.
pub const SURROUND: Color32 = Color32::from_rgb(0, 0, 14);
const STAGE_FILL: Color32 = Color32::from_rgb(16, 28, 50);
const STAGE_EDGE: Color32 = Color32::from_rgb(89, 125, 158);
const PICTURE_EDGE: Color32 = Color32::from_rgb(217, 204, 38);
const ANCHOR_MARK: Color32 = Color32::from_rgb(191, 252, 255);
/// Over what of a picture falls off the stage: black, 55 in 100.
const OFF_STAGE: Color32 = Color32::from_black_alpha(140);
/// A Fade with no target to show: a plain grey area.
pub const PLAIN: Color32 = Color32::from_rgb(92, 92, 92);

fn shape(cue: &Cue) -> VideoGeometry {
    geometry::geometry(&cue.kind).cloned().unwrap_or_default()
}

/// The stage's pixel size, if the cue is on one the workspace has.
pub fn stage_size(store: &Store, cue: &Cue) -> Option<(u32, u32)> {
    let id = match &cue.kind {
        CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => (*stage)?,
        _ => return None,
    };
    let stage = store.workspace().stages.iter().find(|s| s.id == id)?;
    Some((stage.width, stage.height))
}

/// What a preview says of a cue on no stage.
pub fn no_stage(painter: &egui::Painter, rect: Rect) {
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        strings::NO_STAGE,
        ctl::font(Size::Small),
        Color32::LIGHT_GRAY,
    );
}

/// The picture's pixel size: a file's as its probe read it; a Text cue's from its font size and
/// lines (the stage host lays the text out itself).
pub fn picture_size(store: &Store, cue: &Cue) -> Option<(u32, u32)> {
    match &cue.kind {
        CueKind::Video { .. } => match store.durations.get(&cue.id)?.picture.as_ref()? {
            ProbeReport::Video { width, height, .. } | ProbeReport::Still { width, height, .. } => {
                Some((*width, *height))
            }
            _ => None,
        },
        CueKind::Text { style, .. } => {
            let lines = style.text.lines().count().max(1);
            let longest = style
                .text
                .lines()
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(1)
                .max(1);
            let width = style
                .width
                .unwrap_or(style.font_size * 0.55 * longest as f64);
            // Each line is as tall as the largest of its parts.
            let height = if style.runs.is_empty() {
                style.font_size * lines as f64
            } else {
                line_sizes(style).iter().sum()
            } * 1.2
                * style.line_spacing;
            Some((
                width.clamp(1.0, f64::from(u32::MAX)) as u32,
                height.clamp(1.0, f64::from(u32::MAX)) as u32,
            ))
        }
        _ => None,
    }
}

/// The size of the largest letters of each line.
fn line_sizes(style: &TextStyle) -> Vec<f64> {
    let words = Words::new(style.text.as_str(), &style.runs);
    let mut runs = words.stretches(0, words.units()).into_iter().peekable();
    let mut at = 0_u32;
    let mut out = Vec::new();
    for line in style.text.lines() {
        let units = u32::try_from(line.encode_utf16().count()).unwrap_or(u32::MAX);
        let end = at.saturating_add(units);
        let mut most = if units == 0 { style.font_size } else { 0.0 };
        while let Some(run) = runs.peek() {
            let to = run.start.saturating_add(run.length);
            if run.start < end && to > at {
                most = f64::max(most, run.font_size.unwrap_or(style.font_size));
            }
            // The line's end is a character of its own.
            if to > end.saturating_add(1) {
                break;
            }
            runs.next();
        }
        out.push(most);
        at = end.saturating_add(1);
    }
    if out.is_empty() {
        out.push(style.font_size);
    }
    out
}

fn edit(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    apply: impl Fn(&mut VideoGeometry),
) {
    change(view, chosen, join, |kind| {
        if let Some(g) = geometry::geometry_mut(kind) {
            apply(g);
        }
    });
}

fn field(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, f: Field, width: f32) -> Response {
    let name = strings::geometry_field(f);
    // A small text field, its number at the right (InspectorGeometry.swift:217-221).
    let response = entry(
        ui,
        view,
        chosen,
        &name,
        move |c| f.text(&shape(c)),
        move |_, cue, text| {
            let g = shape(cue);
            match f.typed(&g, text)? {
                None => Ok(None),
                Some(new) => Ok(crate::cues::change(cue, |kind| {
                    if let Some(g) = geometry::geometry_mut(kind) {
                        *g = new;
                    }
                })),
            }
        },
        Entry::new(width).small().right().high(FIELD_H),
    );
    if f != Field::Layer {
        scrub::number(ui, view, chosen, (&response, &name), |kind, up| {
            let mut kind = kind.clone();
            if let Some(g) = geometry::geometry_mut(&mut kind) {
                *g = f.dragged(g, up);
            }
            kind
        });
    }
    response
}

/// A value's text box `height` high: flat, its number at the right in the small font.
pub fn value_box(text: &mut String, width: f32, height: f32) -> egui::TextEdit<'_> {
    let line = Size::Small.line();
    short(text)
        .desired_width(width)
        .margin(vec2(4.0, ((height - line) / 2.0).max(0.0)))
        .frame(egui::Frame::NONE)
        .font(ctl::font(Size::Small))
        .align(Align2::RIGHT_CENTER)
}

/// A flat value box `height` high drawn by `add`, on `fill` (the window's own colour when none)
/// and with an edge (`faint` for a Video cue's) so it still reads as a box.
pub fn flat(
    ui: &mut Ui,
    fill: Option<Color32>,
    height: f32,
    faint: bool,
    add: impl FnOnce(&mut Ui) -> Response,
) -> Response {
    let under = ui.painter().add(Shape::Noop);
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = height;
            add(ui)
        })
        .inner;
    let look = Look::from(ui);
    let rect = response.rect;
    if let Some(fill) = fill {
        ui.painter().set(under, Shape::rect_filled(rect, 2, fill));
    }
    let edge = if faint {
        look.line.gamma_multiply(0.4)
    } else {
        look.line
    };
    ui.painter()
        .rect_stroke(rect, 2, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    response
}

/// A row's words, small and in the secondary colour, at the right of `width` (or as wide as
/// they are, if more).
pub fn row_label(ui: &mut Ui, width: f32, text: &str) {
    let look = Look::from(ui);
    let natural = ctl::text_width(ui, text, Size::Small).ceil();
    let height = Size::Small.field_height();
    let (rect, response) = ui.allocate_exact_size(vec2(width.max(natural), height), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let galley = ctl::truncated(ui, text, Size::Small, rect.width(), look.label_dim);
    let at = pos2(
        rect.right() - galley.size().x,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at.round(), galley, look.label_dim);
}

/// The two columns of a Geometry tab at their widths and, beyond them, the preview: `add` lays
/// out the columns in a board `LEFT_W + 1 + middle` wide (the left one alone with no `middle`)
/// and at least the tab's height (it scrolls when the columns need more). Returns where the
/// preview goes.
pub fn columns(ui: &mut Ui, middle: Option<f32>, add: impl FnOnce(&mut Ui, Rect)) -> Rect {
    let whole = ui.available_rect_before_wrap();
    let look = Look::from(ui);
    let board_width = LEFT_W + middle.map_or(0.0, |m| 1.0 + m);
    let width = board_width.min(whole.width());
    let fields = Rect::from_min_size(whole.min, vec2(width, whole.height()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(fields), |ui| {
        egui::ScrollArea::both()
            .id_salt("geometry-fields")
            .auto_shrink(false)
            .show(ui, |ui| {
                let (board, _) =
                    ui.allocate_exact_size(vec2(board_width, whole.height()), Sense::hover());
                let rule = Rect::from_x_y_ranges(
                    board.left() + LEFT_W..=board.left() + LEFT_W + 1.0,
                    board.y_range(),
                );
                ui.painter().rect_filled(rule, 0, look.line);
                // In a part of its own: below the board nothing is left over to scroll to.
                ui.scope_builder(egui::UiBuilder::new().max_rect(board), |ui| add(ui, board));
            });
    });
    let edge = Rect::from_x_y_ranges(fields.right()..=fields.right() + 1.0, whole.y_range());
    ui.painter().rect_filled(edge, 0, look.line);
    ui.advance_cursor_after_rect(whole);
    Rect::from_x_y_ranges(edge.right()..=whole.right(), whole.y_range())
}

/// The left column's room in a board, inside its insets.
pub fn left_room(board: Rect) -> Rect {
    Rect::from_min_max(
        board.min + vec2(INSET, INSET),
        pos2(board.left() + LEFT_W - 8.0, board.bottom() - 10.0),
    )
}

/// The middle column's room in a board.
pub fn middle_room(board: Rect) -> Rect {
    Rect::from_min_max(
        pos2(board.left() + LEFT_W + 1.0 + INSET, board.top() + INSET),
        pos2(board.right() - 6.0, board.bottom() - 10.0),
    )
}

/// Lays out `add` top-down in `room`.
pub fn within<R>(ui: &mut Ui, room: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(room)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        add,
    )
    .inner
}

fn reset_button(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, what: Reset) {
    let name = strings::reset_what(what);
    if reset_glyph(ui, &name).clicked() {
        edit(view, chosen, None, |g| geometry::reset(g, what));
    }
}

/// A reset: its arrow alone, with no bezel.
pub fn reset_glyph(ui: &mut Ui, name: &str) -> Response {
    glyph(ui, Icon::Reset, name, false)
}

/// A borderless glyph button in the secondary colour, as AppKit's inline image buttons.
pub fn glyph(ui: &mut Ui, icon: Icon, name: &str, on: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, on, name));
    let look = Look::from(ui);
    let colour = if !enabled {
        look.faint
    } else if response.is_pointer_button_down_on() {
        look.text
    } else {
        look.label_dim
    };
    icons::draw(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
        icon,
        colour,
    );
    response.on_hover_text(name)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.edit_locked();
    let held = view.win.inspector.scrubbed(ui, chosen.first().id);
    let held = held.as_ref();
    let chosen = held.as_ref().map_or(chosen, Chosen::one);
    let g = shape(chosen.first());
    let custom = chosen.same(|c| shape(c).fill_stage) == Some(false);
    let preview_rect = columns(ui, Some(MIDDLE_W), |ui, board| {
        ui.add_enabled_ui(free, |ui| {
            within(ui, left_room(board), |ui| left(ui, view, chosen, custom));
            within(ui, middle_room(board), |ui| {
                middle(ui, view, chosen, custom)
            });
        });
    });
    if preview_rect.width() > 1.0 {
        preview(ui, view, chosen, &g, preview_rect, free && custom);
    }
}

fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, custom: bool) {
    ui.spacing_mut().item_spacing.y = ROW_GAP;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LABEL_GAP;
        row_label(ui, LEFT_LABELS, strings::PLACEMENT);
        let items = [
            (true, strings::FULL_STAGE.to_owned()),
            (false, strings::CUSTOM_PLACE.to_owned()),
        ];
        let now = chosen.same(|c| shape(c).fill_stage);
        if let Some(fill) = pick(ui, strings::PLACEMENT, 94.0, now.as_ref(), &items) {
            edit(view, chosen, None, |g| g.fill_stage = fill);
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LABEL_GAP;
        row_label(ui, LEFT_LABELS, strings::LAYER);
        // The field and its small stepper, 4 apart (InspectorGeometry.swift:580, :775).
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            field(ui, view, chosen, Field::Layer, 70.0);
            let step = ctl::stepper_sized(ui, "geometry-layer", strings::LAYER, Size::Small);
            let now = shape(chosen.first()).layer;
            let to = geometry::stepped_layer(now, step);
            if to != now {
                edit(view, chosen, None, |g| g.layer = to);
            }
        });
    });
    if !custom {
        return;
    }
    let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rule, 0, Look::from(ui).line);
    // The crop's four edges as a cross: top and bottom over and under the gap between left and
    // right, the reset beside the bottom box; its words at its left, half way down.
    ui.horizontal(|ui| {
        // The Mac's cross stands 6 points after the word's ink (measured), closer than its rows'
        // label gap.
        ui.spacing_mut().item_spacing.x = CROP_GAP;
        let line = FIELD_H;
        let tall = 3.0 * line + 2.0 * 3.0;
        let (words, _) = ui.allocate_exact_size(
            vec2(ctl::text_width(ui, strings::CROP, Size::Small).ceil(), tall),
            Sense::hover(),
        );
        within(
            ui,
            Rect::from_center_size(words.center(), vec2(words.width(), line)),
            |ui| row_label(ui, 0.0, strings::CROP),
        );
        let (cross, _) = ui.allocate_exact_size(vec2(2.0 * BOX + 6.0 + 20.0, tall), Sense::hover());
        let at = |x: f32, row: f32, w: f32| {
            Rect::from_min_size(cross.min + vec2(x, row * (line + 3.0)), vec2(w, line))
        };
        let mid = BOX + 3.0 - BOX / 2.0;
        for (f, rect) in [
            (Field::Crop(0), at(mid, 0.0, BOX)),
            (Field::Crop(2), at(0.0, 1.0, BOX)),
            (Field::Crop(3), at(BOX + 6.0, 1.0, BOX)),
            (Field::Crop(1), at(mid, 2.0, BOX)),
        ] {
            within(ui, rect, |ui| field(ui, view, chosen, f, BOX));
        }
        let reset = at(mid + BOX + 4.0, 2.0, 16.0);
        within(
            ui,
            Rect::from_center_size(reset.center(), vec2(16.0, 16.0)),
            |ui| {
                reset_button(ui, view, chosen, Reset::Crop);
            },
        );
    });
}

fn middle(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, custom: bool) {
    ui.spacing_mut().item_spacing.y = ROW_GAP;
    let row = |ui: &mut Ui, name: &str, add: &mut dyn FnMut(&mut Ui)| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = LABEL_GAP;
            row_label(ui, LABELS, name);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = LINE_GAP;
                add(ui);
            });
        });
    };
    row(ui, strings::OPACITY, &mut |ui| {
        field(ui, view, chosen, Field::Opacity, BOX);
        let look = Look::from(ui);
        ctl::label(ui, "%", ctl::font(Size::Small), look.label_dim, None);
        reset_button(ui, view, chosen, Reset::Opacity);
        let smooth = chosen.same(|c| shape(c).smooth);
        let mark = match smooth {
            None => ctl::Tick::Mixed,
            Some(true) => ctl::Tick::On,
            Some(false) => ctl::Tick::Off,
        };
        if ctl::check(ui, mark, strings::SMOOTH, Size::Small).clicked() {
            let on = smooth != Some(true);
            edit(view, chosen, None, |g| g.smooth = on);
        }
    });
    if !custom {
        if chosen.same(|c| shape(c).fill_stage) == Some(true) {
            row(ui, strings::FILL_STYLE, &mut |ui| {
                let items: Vec<_> = [FillStyle::Fit, FillStyle::Fill, FillStyle::Stretch]
                    .into_iter()
                    .map(|s| (s, strings::fill_style(s).to_owned()))
                    .collect();
                let now = chosen.same(|c| shape(c).fill_style);
                if let Some(style) = pick(ui, strings::FILL_STYLE, 88.0, now.as_ref(), &items) {
                    edit(view, chosen, None, |g| g.fill_style = style);
                }
            });
        }
        return;
    }
    row(ui, strings::POSITION, &mut |ui| {
        field(ui, view, chosen, Field::X, BOX);
        field(ui, view, chosen, Field::Y, BOX);
        reset_button(ui, view, chosen, Reset::Position);
    });
    row(ui, strings::SCALE, &mut |ui| {
        field(ui, view, chosen, Field::ScaleX, BOX);
        let locked = chosen.same(|c| shape(c).scale_locked);
        let on = locked == Some(true);
        let icon = if on { Icon::Locked } else { Icon::Unlocked };
        if glyph(ui, icon, strings::SCALE_LOCK, on).clicked() {
            // Locking makes the height the width, as typing in either would.
            edit(view, chosen, None, |g| {
                g.scale_locked = !on;
                if !on {
                    g.scale.y = g.scale.x;
                }
            });
        }
        field(ui, view, chosen, Field::ScaleY, BOX);
        reset_button(ui, view, chosen, Reset::Scale);
    });
    row(ui, strings::ROTATION, &mut |ui| {
        for axis in [Axis::X, Axis::Y, Axis::Z] {
            ui.spacing_mut().item_spacing.x = 0.0;
            axis_label(ui, axis);
            field(ui, view, chosen, Field::Turn(axis), TURN_BOX);
            ui.add_space(2.0);
        }
        ui.spacing_mut().item_spacing.x = LINE_GAP;
        reset_button(ui, view, chosen, Reset::Rotation);
    });
    row(ui, strings::ANCHOR, &mut |ui| {
        field(ui, view, chosen, Field::AnchorX, BOX);
        field(ui, view, chosen, Field::AnchorY, BOX);
        reset_button(ui, view, chosen, Reset::Anchor);
    });
}

/// An axis's letter right before its turn's box, as wide as it is.
pub fn axis_label(ui: &mut Ui, axis: Axis) {
    let look = Look::from(ui);
    let text = strings::axis(axis);
    let galley = ctl::truncated(ui, text, Size::Small, f32::INFINITY, look.label_dim);
    let (rect, response) = ui.allocate_exact_size(
        vec2(galley.size().x.ceil(), Size::Small.line()),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let at = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at.round(), galley, look.label_dim);
}

/// The stage with the picture on it, as the stage host draws it. In custom placement a drag
/// moves the picture (one undo step per drag) and a scroll scales it.
fn preview(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    g: &VideoGeometry,
    rect: Rect,
    movable: bool,
) {
    let doc = view.doc;
    let store = &doc.store;
    let cue = chosen.first();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0, SURROUND);
    let Some(stage) = stage_size(store, cue) else {
        no_stage(&painter, rect);
        return;
    };
    let (area, fit) = stage_area(rect, stage);
    let id = egui::Id::unique(("geometry-preview", cue.id.0));
    let response = if movable {
        scrub::picture(ui, view, chosen, (id, rect), |kind, way| {
            let mut kind = kind.clone();
            if let Some(g) = geometry::geometry_mut(&mut kind) {
                let by = |points: f32| f64::from(points) / f64::from(fit);
                let held = |v: f64| v.round().clamp(-MAX_TRANSLATION, MAX_TRANSLATION);
                g.translation.x = held(g.translation.x + by(way.x));
                g.translation.y = held(g.translation.y - by(way.y));
            }
            kind
        })
    } else {
        scrub::end(view, id);
        ui.interact(rect, id, Sense::hover())
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Image, movable, strings::STAGE_PREVIEW));
    if movable {
        let lines: f64 = ui.input(|i| i.events.iter().map(wheel_lines).sum());
        if response.hovered() && lines != 0.0 {
            // As the Mac's: up is smaller, a little for each line.
            let by = 0.987_f64.powf(lines).clamp(0.5, 2.0);
            let key = Some(format!("geometry-scroll-{}-{}", cue.id.0, burst(ui, id)));
            edit(view, chosen, key, move |g| {
                g.scale.x = (g.scale.x * by).clamp(-MAX_SCALE, MAX_SCALE);
                g.scale.y = (g.scale.y * by).clamp(-MAX_SCALE, MAX_SCALE);
            });
        }
    }
    let picture = shown_picture(&painter, store, cue, stage);
    let name = picture_name(doc, cue);
    let inside = inside(&painter, doc, cue, view.out);
    draw(&painter, area, fit, stage, picture, g, &name, &inside);
}

/// The burst of scrolling over preview `id` that this frame's is part of, by when it began: one
/// undo step, as the Mac's. A pause of half a second ends it.
fn burst(ui: &Ui, id: egui::Id) -> f64 {
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| {
        let last = d.get_temp_mut_or(id.with("scroll-burst"), (now, now));
        if now - last.1 > 0.5 {
            last.0 = now;
        }
        last.1 = now;
        last.0
    })
}

/// How many lines a wheel was turned up: a notch is one, ten of a trackpad's points are one.
fn wheel_lines(event: &egui::Event) -> f64 {
    match event {
        egui::Event::MouseWheel { unit, delta, .. } => {
            let up = f64::from(delta.y);
            if *unit == egui::MouseWheelUnit::Point {
                up / 10.0
            } else {
                up
            }
        }
        _ => 0.0,
    }
}

/// What a picture in a preview holds.
pub enum Inside<'a> {
    /// A Text cue's lines.
    Words(&'a TextStyle),
    /// A file's still or first frame.
    Frame(egui::TextureHandle),
    /// Nothing to draw (no file, missing, unreadable, not read yet): it is named.
    Nothing,
}

/// What a picture not drawn is called: its cue, and in another computer's show its file, whose
/// place there is not told.
pub fn picture_name(doc: &Doc, cue: &Cue) -> String {
    match cue.kind.media().filter(|_| doc.is_remote()) {
        Some(media) => {
            let file = crate::collab::file_name(media.as_str());
            let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
            name.to_owned()
        }
        None => crate::cues::label(&doc.store, cue).into_owned(),
    }
}

/// What `cue`'s picture holds. A file is read only once the engine has read it to be a picture,
/// and never while the engine reports it missing or a disk not answering. One on another computer
/// is asked for there, by what goes to `out`.
pub fn inside<'a>(
    painter: &egui::Painter,
    doc: &Doc,
    cue: &'a Cue,
    out: &mut Vec<Do>,
) -> Inside<'a> {
    let store = &doc.store;
    let file = match &cue.kind {
        CueKind::Text { style, .. } => return Inside::Words(style),
        CueKind::Video { media, .. } => media.as_ref().map(MediaRef::as_str),
        _ => None,
    };
    let probe = (store.durations.get(&cue.id)).and_then(|d| d.picture.as_ref());
    let missing =
        (store.problems(cue.id).iter()).any(|p| matches!(p, WireProblem::MediaMissing { .. }));
    let stalled = (store.warnings.iter().chain(&store.runtime_warnings)).any(|w| {
        matches!(w, WireWarning::Notice { code, .. }
            if code == "media_volume_not_responding" || code == "media_watch_stopped")
    });
    // Another computer's file is not here, and a file of the same path would be another.
    if doc.is_remote() {
        let picture = file.zip(probe).and_then(|file| {
            let kept_back = (missing, stalled);
            remote_stills::picture(painter.ctx(), doc, cue.id, file, kept_back, out)
        });
        return picture.map_or(Inside::Nothing, Inside::Frame);
    }
    first_frames::picture(
        painter.ctx(),
        egui::Id::unique(("geometry-picture", doc.id)),
        file.zip(probe)
            .map(|(file, probe)| (whole_path(store, file), probe)),
        missing || stalled,
    )
    .map_or(Inside::Nothing, Inside::Frame)
}

/// The picture the preview places: a Text cue's as its lines measure in its font, a file's as
/// its probe read it, and the stage's own shape when neither is known (no file, missing, not
/// read yet), as the macOS app draws it.
pub fn shown_picture(
    painter: &egui::Painter,
    store: &Store,
    cue: &Cue,
    stage: (u32, u32),
) -> Option<(u32, u32)> {
    match cue.kind {
        CueKind::Text { .. } => super::text::picture_size(painter, store, cue),
        _ => picture_size(store, cue),
    }
    .or(Some(stage))
}

/// The largest text the preview draws, in points; past it the picture is drawn as its outline.
const MOST_TEXT: f32 = 400.0;

/// A Text cue's lines drawn in the picture's place, in its font, colours and alignment, as the
/// stage host draws them. False when they are not drawn: the picture is turned (the preview
/// does not draw turned text) or would be drawn too small or too large to read.
fn draw_text(
    painter: &egui::Painter,
    style: &TextStyle,
    picture: (u32, u32),
    [tl, tr, bl, br]: [Pos2; 4],
) -> bool {
    let level = (tl.y - tr.y).abs() < 0.5 && (bl.y - br.y).abs() < 0.5;
    let upright = (tl.x - bl.x).abs() < 0.5 && (tr.x - br.x).abs() < 0.5;
    if !level || !upright {
        return false;
    }
    let rect = Rect::from_two_pos(tl, br);
    #[allow(clippy::cast_precision_loss)]
    let scale = rect.height() / picture.1.max(1) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let size = style.font_size as f32 * scale;
    if !(1.0..=MOST_TEXT).contains(&size) {
        return false;
    }
    if let Some(back) = style.background.as_deref() {
        painter.rect_filled(rect, 0, super::text::colour(back));
    }
    // The lines are drawn into the picture, so nothing of them shows past its frame.
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let ctx = painter.ctx().clone();
    let mut draw = Draw::cue(&ctx, style, scale);
    draw.spacing = 1.0;
    // Behind the whole picture already.
    draw.behind = None;
    #[allow(clippy::cast_possible_truncation)]
    let spacing = style.line_spacing as f32;
    let words = Words::new(style.text.as_str(), &style.runs);
    let mut top = rect.top();
    let mut at = 0_u32;
    for (n, line) in style.text.lines().enumerate() {
        if top > rect.bottom() {
            break;
        }
        let units = u32::try_from(line.encode_utf16().count()).unwrap_or(u32::MAX);
        let end = at.saturating_add(units);
        let galley = painter.layout_job(draw.job(&ctx, &words.piece(at, end)));
        at = end.saturating_add(1);
        let natural = match draw.natural() {
            Some(line) if words.runs.is_empty() => line,
            _ => galley.size().y,
        };
        // As the stage lays them out: what a line gains or loses with its spacing stands above
        // its glyphs, and a spacing under 1 moves the first line down by what it takes off, as
        // the picture is that much taller.
        if n == 0 && spacing < 1.0 {
            top += (1.0 - spacing) * natural;
        }
        let left = match style.align {
            TextAlign::Centre => rect.center().x - galley.size().x / 2.0,
            TextAlign::Right => rect.right() - galley.size().x,
            _ => rect.left(),
        };
        let glyphs = top + natural * spacing - natural + draw.drop();
        painter.galley(pos2(left, glyphs), galley, draw.ink);
        top += natural * spacing;
    }
    true
}

/// Where the stage sits in the preview: as large as fits in four fifths of it, centred, with
/// its points a pixel.
pub fn stage_area(rect: Rect, stage: (u32, u32)) -> (Rect, f32) {
    let (sw, sh) = (stage.0.max(1) as f32, stage.1.max(1) as f32);
    let fit = ((rect.width() / sw).min(rect.height() / sh) * 0.8).max(0.0001);
    (
        Rect::from_center_size(rect.center(), vec2(sw * fit, sh * fit)),
        fit,
    )
}

/// A picture turned towards or away from the eye is drawn as this many strips each way, since a
/// flat piece of a texture has no perspective of its own.
const STRIPS: u16 = 24;

/// A file's picture, its part `uv` in the quad's four corners (drawn at `corners`), in the
/// quad's perspective.
fn draw_frame(painter: &egui::Painter, frame: &egui::TextureHandle, q: &Quad, corners: [Pos2; 4]) {
    let flat = q.w.iter().all(|w| (w - q.w[0]).abs() < 1e-9);
    let strips = if flat { 1 } else { STRIPS };
    let [u0, v0, u1, v1] = q.uv;
    let mut mesh = egui::Mesh::with_texture(frame.id());
    for row in 0..=strips {
        for column in 0..=strips {
            let (s, t) = (
                f64::from(column) / f64::from(strips),
                f64::from(row) / f64::from(strips),
            );
            let shares = [(1.0 - s) * (1.0 - t), s * (1.0 - t), (1.0 - s) * t, s * t];
            let (mut x, mut y, mut depth) = (0.0, 0.0, 0.0);
            for ((share, w), corner) in shares.into_iter().zip(q.w).zip(corners) {
                x += share * w * f64::from(corner.x);
                y += share * w * f64::from(corner.y);
                depth += share * w;
            }
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pos2((x / depth) as f32, (y / depth) as f32),
                uv: pos2((u0 + (u1 - u0) * s) as f32, (v0 + (v1 - v0) * t) as f32),
                color: Color32::WHITE,
            });
        }
    }
    let (across, strips) = (u32::from(strips) + 1, u32::from(strips));
    for first in (0..strips).flat_map(|row| (0..strips).map(move |c| row * across + c)) {
        mesh.add_triangle(first, first + 1, first + across);
        mesh.add_triangle(first + 1, first + across, first + across + 1);
    }
    painter.add(mesh);
}

/// Darkens what of the picture falls off the stage at `area`, as the stage does not show it.
fn shade_outside(painter: &egui::Painter, area: Rect, corners: [Pos2; 4]) {
    let mut mesh = egui::Mesh::default();
    for corner in corners {
        mesh.colored_vertex(corner, OFF_STAGE);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    let all = painter.clip_rect();
    for part in [
        Rect::from_min_max(all.min, pos2(all.max.x, area.top())),
        Rect::from_min_max(pos2(all.min.x, area.bottom()), all.max),
        Rect::from_min_max(pos2(all.min.x, area.top()), area.left_bottom()),
        Rect::from_min_max(area.right_top(), pos2(all.max.x, area.bottom())),
    ] {
        if part.is_positive() {
            painter
                .with_clip_rect(part.intersect(all))
                .add(mesh.clone());
        }
    }
}

/// Where a stage would show the picture: the stage fitted in `area` at `fit` points a pixel, the
/// picture with what is `inside` it, else its outline named `name`, and in custom placement its
/// anchor.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    painter: &egui::Painter,
    area: Rect,
    fit: f32,
    stage: (u32, u32),
    picture: Option<(u32, u32)>,
    shown: &VideoGeometry,
    name: &str,
    inside: &Inside<'_>,
) {
    painter.rect_filled(area, 0, STAGE_FILL);
    let at = |p: [f64; 2]| {
        pos2(
            area.left() + p[0] as f32 * fit,
            area.top() + p[1] as f32 * fit,
        )
    };
    if let Some((p, q)) = picture.and_then(|p| Some((p, quad(shown, p, stage)?))) {
        let corners = q.corners.map(at);
        let [tl, tr, bl, br] = corners;
        let drawn = match inside {
            Inside::Words(style) => draw_text(painter, style, p, corners),
            Inside::Frame(frame) => {
                draw_frame(painter, frame, &q, corners);
                true
            }
            Inside::Nothing => false,
        };
        if drawn {
            shade_outside(painter, area, corners);
        } else {
            let mid = pos2(
                (tl.x + tr.x + bl.x + br.x) / 4.0,
                (tl.y + tr.y + bl.y + br.y) / 4.0,
            );
            painter.text(
                mid,
                Align2::CENTER_CENTER,
                name,
                ctl::font(Size::Small),
                PICTURE_EDGE,
            );
        }
        // A drawn picture filling the stage needs no outline; an outline alone always has one.
        if !shown.fill_stage || !drawn {
            painter.add(Shape::closed_line(
                vec![tl, tr, br, bl],
                Stroke::new(1.0, PICTURE_EDGE),
            ));
        }
        if !shown.fill_stage {
            let (sw, sh) = (stage.0 as f32, stage.1 as f32);
            let anchor = pos2(
                area.left() + (sw / 2.0 + (shown.anchor.x + shown.translation.x) as f32) * fit,
                area.top() + (sh / 2.0 - (shown.anchor.y + shown.translation.y) as f32) * fit,
            );
            let mark = Stroke::new(1.0, ANCHOR_MARK);
            painter.line_segment([anchor - vec2(5.0, 0.0), anchor + vec2(5.0, 0.0)], mark);
            painter.line_segment([anchor - vec2(0.0, 5.0), anchor + vec2(0.0, 5.0)], mark);
        }
    }
    painter.rect_stroke(
        area.shrink(0.75),
        0,
        Stroke::new(1.5, STAGE_EDGE),
        egui::StrokeKind::Middle,
    );
}
