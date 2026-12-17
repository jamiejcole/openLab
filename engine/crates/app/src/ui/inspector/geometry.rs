// SPDX-License-Identifier: GPL-3.0-or-later

//! Geometry: where a Video or Text cue's picture sits on its stage. On the left its placement
//! and layer, and in custom placement its crop; in the middle its opacity and smoothing, and the
//! fill style or its position, scale, rotation and anchor, each with a reset; on the right the
//! picture on its stage, which a drag moves and a scroll scales.

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, Response, RichText, Role, Sense, Shape, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{
    Axis, Cue, CueKind, FillStyle, MAX_SCALE, MAX_TRANSLATION, VideoGeometry, quad,
};

use super::{Chosen, change, label, pick, short, typed};
use crate::geometry::{self, Field, Reset};
use crate::store::Store;
use crate::strings;
use crate::ui::icons::{self, Icon};
use crate::ui::window::View;

const LEFT: f32 = 170.0;
const MIDDLE: f32 = 290.0;
const LABELS: f32 = 70.0;
const BOX: f32 = 56.0;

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
            let height = style.font_size * 1.2 * style.line_spacing * lines as f64;
            Some((
                width.clamp(1.0, 16384.0) as u32,
                height.clamp(1.0, 16384.0) as u32,
            ))
        }
        _ => None,
    }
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
    typed(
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
                        *g = new.clone();
                    }
                })),
            }
        },
        |text| {
            short(text)
                .desired_width(width)
                .align(Align2::CENTER_CENTER)
        },
    )
}

fn reset_button(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, what: Reset) {
    let name = strings::reset_what(what);
    if icons::button(ui, Icon::Reset, vec2(18.0, 18.0), &name, false).clicked() {
        edit(view, chosen, None, |g| geometry::reset(g, what));
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.show_mode();
    let g = shape(chosen.first());
    let custom = chosen.same(|c| shape(c).fill_stage) == Some(false);
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        // The columns keep their width; too short for them, they scroll.
        let columns = vec2(LEFT + MIDDLE + 24.0, height);
        ui.allocate_ui_with_layout(columns, egui::Layout::top_down(egui::Align::Min), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("geometry-fields")
                .max_height(height)
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(LEFT);
                            ui.add_enabled_ui(free, |ui| left(ui, view, chosen, custom));
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.set_width(MIDDLE);
                            ui.add_enabled_ui(free, |ui| middle(ui, view, chosen, custom));
                        });
                    });
                });
        });
        ui.separator();
        let size = vec2(ui.available_width(), height);
        if size.x > 60.0 {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            preview(ui, view, chosen, &g, rect, free && custom);
        }
    });
}

fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, custom: bool) {
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        label(ui, 50.0, strings::PLACEMENT);
        let items = [
            (true, strings::FULL_STAGE.to_owned()),
            (false, strings::CUSTOM_PLACE.to_owned()),
        ];
        let now = chosen.same(|c| shape(c).fill_stage);
        if let Some(fill) = pick(ui, strings::PLACEMENT, 100.0, now.as_ref(), &items) {
            edit(view, chosen, None, |g| g.fill_stage = fill);
        }
    });
    ui.horizontal(|ui| {
        label(ui, 50.0, strings::LAYER);
        field(ui, view, chosen, Field::Layer, 70.0);
    });
    if !custom {
        return;
    }
    ui.separator();
    ui.label(RichText::new(strings::CROP).size(11.5));
    // The four edges as a cross, the reset at the foot.
    ui.horizontal(|ui| {
        ui.add_space(BOX / 2.0 + 8.0);
        field(ui, view, chosen, Field::Crop(0), BOX);
    });
    ui.horizontal(|ui| {
        field(ui, view, chosen, Field::Crop(2), BOX);
        field(ui, view, chosen, Field::Crop(3), BOX);
    });
    ui.horizontal(|ui| {
        ui.add_space(BOX / 2.0 + 8.0);
        field(ui, view, chosen, Field::Crop(1), BOX);
        reset_button(ui, view, chosen, Reset::Crop);
    });
}

fn middle(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, custom: bool) {
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::OPACITY);
        field(ui, view, chosen, Field::Opacity, BOX);
        ui.label("%");
        reset_button(ui, view, chosen, Reset::Opacity);
        let smooth = chosen.same(|c| shape(c).smooth);
        let mut on = smooth == Some(true);
        if ui
            .checkbox(&mut on, RichText::new(strings::SMOOTH).size(11.5))
            .changed()
        {
            edit(view, chosen, None, |g| g.smooth = on);
        }
    });
    if !custom {
        if chosen.same(|c| shape(c).fill_stage) == Some(true) {
            ui.horizontal(|ui| {
                label(ui, LABELS, strings::FILL_STYLE);
                let items: Vec<_> = [FillStyle::Fit, FillStyle::Fill, FillStyle::Stretch]
                    .into_iter()
                    .map(|s| (s, strings::fill_style(s).to_owned()))
                    .collect();
                let now = chosen.same(|c| shape(c).fill_style);
                if let Some(style) = pick(ui, strings::FILL_STYLE, 100.0, now.as_ref(), &items) {
                    edit(view, chosen, None, |g| g.fill_style = style);
                }
            });
        }
        return;
    }
    let pair = |ui: &mut Ui, view: &mut View<'_>, name: &str, a: Field, b: Field, reset: Reset| {
        ui.horizontal(|ui| {
            label(ui, LABELS, name);
            field(ui, view, chosen, a, BOX + 10.0);
            if a == Field::ScaleX {
                let locked = chosen.same(|c| shape(c).scale_locked);
                let on = locked == Some(true);
                let icon = if on { Icon::Locked } else { Icon::Unlocked };
                let response = icons::button(ui, icon, vec2(18.0, 18.0), strings::SCALE_LOCK, on);
                if response.clicked() {
                    // Locking makes the height the width, as typing in either would.
                    edit(view, chosen, None, |g| {
                        g.scale_locked = !on;
                        if !on {
                            g.scale.y = g.scale.x;
                        }
                    });
                }
            }
            field(ui, view, chosen, b, BOX + 10.0);
            reset_button(ui, view, chosen, reset);
        });
    };
    pair(
        ui,
        view,
        strings::POSITION,
        Field::X,
        Field::Y,
        Reset::Position,
    );
    pair(
        ui,
        view,
        strings::SCALE,
        Field::ScaleX,
        Field::ScaleY,
        Reset::Scale,
    );
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::ROTATION);
        for axis in [Axis::X, Axis::Y, Axis::Z] {
            ui.label(RichText::new(strings::axis(axis)).size(10.5));
            field(ui, view, chosen, Field::Turn(axis), 40.0);
        }
        reset_button(ui, view, chosen, Reset::Rotation);
    });
    pair(
        ui,
        view,
        strings::ANCHOR,
        Field::AnchorX,
        Field::AnchorY,
        Reset::Anchor,
    );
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
    let store = &view.doc.store;
    let cue = chosen.first();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0, Color32::from_rgb(4, 4, 16));
    let Some(stage) = stage_size(store, cue) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            strings::NO_STAGE,
            FontId::proportional(13.0),
            Color32::from_gray(150),
        );
        return;
    };
    let (sw, sh) = (stage.0 as f32, stage.1 as f32);
    let fit = ((rect.width() - 40.0) / sw)
        .min((rect.height() - 40.0) / sh)
        .max(0.001);
    let area = Rect::from_center_size(rect.center(), vec2(sw * fit, sh * fit));
    let response = ui.interact(
        area,
        egui::Id::unique(("geometry-preview", cue.id.0)),
        Sense::drag(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Image, movable, strings::STAGE_PREVIEW));
    // A drag shows where the picture goes until it is let go.
    let held = egui::Id::unique(("geometry-drag", cue.id.0));
    let mut shown = g.clone();
    if movable {
        if response.dragged() {
            let delta = response.drag_delta() / fit;
            let mut moved: (f64, f64) = ui
                .data(|d| d.get_temp(held))
                .unwrap_or((g.translation.x, g.translation.y));
            moved.0 = (moved.0 + f64::from(delta.x))
                .round()
                .clamp(-MAX_TRANSLATION, MAX_TRANSLATION);
            moved.1 = (moved.1 - f64::from(delta.y))
                .round()
                .clamp(-MAX_TRANSLATION, MAX_TRANSLATION);
            ui.data_mut(|d| d.insert_temp(held, moved));
        }
        if let Some(moved) = ui.data(|d| d.get_temp::<(f64, f64)>(held)) {
            shown.translation.x = moved.0;
            shown.translation.y = moved.1;
        }
        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<(f64, f64)>(held));
            let (x, y) = (shown.translation.x, shown.translation.y);
            if (x, y) != (g.translation.x, g.translation.y) {
                edit(view, chosen, None, move |g| {
                    g.translation.x = x;
                    g.translation.y = y;
                });
            }
        }
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if response.hovered() && scroll != 0.0 {
            let by = (1.0 + f64::from(scroll) / 400.0).clamp(0.5, 2.0);
            let key = Some(format!("geometry-scroll-{}", cue.id.0));
            edit(view, chosen, key, move |g| {
                g.scale.x = (g.scale.x * by).clamp(-MAX_SCALE, MAX_SCALE);
                g.scale.y = (g.scale.y * by).clamp(-MAX_SCALE, MAX_SCALE);
            });
        }
    }
    let picture = picture_size(&view.doc.store, cue);
    draw(&painter, area, fit, stage, picture, &shown);
}

/// Where a stage would show the picture: the stage's outline fitted in `area` at `fit` points a
/// pixel, the picture's outline at its opacity, and in custom placement its anchor.
pub fn draw(
    painter: &egui::Painter,
    area: Rect,
    fit: f32,
    stage: (u32, u32),
    picture: Option<(u32, u32)>,
    shown: &VideoGeometry,
) {
    painter.rect_filled(area, 0, Color32::BLACK);
    painter.rect_stroke(
        area,
        0,
        Stroke::new(1.5, Color32::from_gray(220)),
        egui::StrokeKind::Outside,
    );
    let at = |p: [f64; 2]| {
        pos2(
            area.left() + p[0] as f32 * fit,
            area.top() + p[1] as f32 * fit,
        )
    };
    match picture.and_then(|p| quad(shown, p, stage)) {
        Some(q) => {
            let [tl, tr, bl, br] = q.corners.map(at);
            let fill = Color32::from_rgba_unmultiplied(
                70,
                112,
                150,
                (shown.opacity * 255.0).round() as u8,
            );
            painter.add(Shape::convex_polygon(
                vec![tl, tr, br, bl],
                fill,
                Stroke::new(1.0, Color32::from_gray(230)),
            ));
            if !shown.fill_stage {
                let centre = area.center()
                    + vec2(
                        shown.translation.x as f32 * fit,
                        -shown.translation.y as f32 * fit,
                    );
                painter.line_segment(
                    [centre - vec2(5.0, 0.0), centre + vec2(5.0, 0.0)],
                    Stroke::new(1.0, Color32::WHITE),
                );
                painter.line_segment(
                    [centre - vec2(0.0, 5.0), centre + vec2(0.0, 5.0)],
                    Stroke::new(1.0, Color32::WHITE),
                );
            }
        }
        None => {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                strings::NO_PICTURE,
                FontId::proportional(12.0),
                Color32::from_gray(150),
            );
        }
    }
}
