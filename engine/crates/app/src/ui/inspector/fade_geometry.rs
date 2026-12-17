// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Geometry: which of its target's picture values it moves and to what. On the left
//! a button taking the target's own values, the stop tick, how the values are read and Preview;
//! in the middle a tick and fields per value, each with a reset, and how the rotation turns; on
//! the right the target's picture on its stage as the Fade leaves it.

use eframe::egui::{self, Rect, RichText, Role, Sense, Ui, WidgetInfo, vec2};
use openlab_core::{Axis, Cue, CueKind, FadeGeometry, FadeMode};

use super::{Chosen, change, geometry as picture, label, levels, pick, short, typed};
use crate::geometry::{self, Fade, Field};
use crate::store::Store;
use crate::strings;
use crate::ui::icons::{self, Icon};
use crate::ui::window::View;

const LEFT: f32 = 170.0;
const MIDDLE: f32 = 300.0;
const TICKS: f32 = 82.0;
const BOX: f32 = 62.0;

fn values(cue: &Cue) -> FadeGeometry {
    match &cue.kind {
        CueKind::Fade { geometry, .. } => (**geometry).clone(),
        _ => FadeGeometry::default(),
    }
}

/// The Fade's target, when it has a picture.
pub fn target<'a>(store: &'a Store, cue: &Cue) -> Option<&'a Cue> {
    let CueKind::Fade {
        target: Some(id), ..
    } = &cue.kind
    else {
        return None;
    };
    store
        .cue(*id)
        .filter(|t| geometry::geometry(&t.kind).is_some())
}

fn edit(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    apply: impl Fn(&mut FadeGeometry),
) {
    change(view, chosen, join, |kind| {
        if let CueKind::Fade { geometry, .. } = kind {
            apply(geometry);
        }
    });
}

fn field(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, f: Field, width: f32) {
    let name = match f {
        Field::Turn(_) if values(chosen.first()).rotation_type.axis().is_some() => {
            strings::TURN_DEGREES.to_owned()
        }
        _ => strings::geometry_field(f),
    };
    typed(
        ui,
        view,
        chosen,
        &name,
        move |c| geometry::fade_text(f, &values(c)),
        move |_, cue, text| {
            let Some(new) = geometry::fade_typed(f, &values(cue), text)? else {
                return Ok(None);
            };
            Ok(crate::cues::change(cue, |kind| {
                if let CueKind::Fade { geometry, .. } = kind {
                    **geometry = new.clone();
                }
            }))
        },
        |text| {
            short(text)
                .desired_width(width)
                .align(egui::Align2::CENTER_CENTER)
        },
    );
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.show_mode();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(LEFT);
            ui.set_min_height(height);
            ui.add_space(4.0);
            let has = !chosen.many() && target(&view.doc.store, chosen.first()).is_some();
            let take = ui.add_enabled(
                free && has,
                egui::Button::new(RichText::new(strings::TAKE_GEOMETRY).size(11.5)),
            );
            if take.clicked()
                && let Some(from) = target(&view.doc.store, chosen.first())
                    .and_then(|t| geometry::geometry(&t.kind))
                    .cloned()
            {
                edit(view, chosen, None, |f| geometry::take(f, &from));
            }
            ui.add_space((ui.available_height() - 70.0).max(8.0));
            levels::foot(ui, view, chosen);
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.set_width(MIDDLE);
            ui.add_enabled_ui(free, |ui| middle(ui, view, chosen));
        });
        ui.separator();
        let size = vec2(ui.available_width(), height);
        if size.x > 60.0 {
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            response.widget_info(|| WidgetInfo::labeled(Role::Image, true, strings::FADE_PREVIEW));
            preview(ui, view, chosen, rect);
        }
    });
}

fn middle(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.spacing_mut().item_spacing.y = 10.0;
    ui.add_space(4.0);
    let now = values(chosen.first());
    for which in Fade::ALL {
        ui.horizontal(|ui| {
            let mut on = chosen.same(|c| which.on(&values(c))) == Some(true);
            let name = strings::fade_value(which);
            let left = egui::Layout::left_to_right(egui::Align::Center);
            let tick = ui
                .allocate_ui_with_layout(vec2(TICKS, 18.0), left, |ui| {
                    ui.set_min_width(TICKS);
                    let text = RichText::new(strings::fade_value_short(which)).size(11.5);
                    ui.checkbox(&mut on, text)
                })
                .inner;
            tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &name));
            if tick.changed() {
                edit(view, chosen, None, move |f| which.set_on(f, on));
            }
            match which {
                Fade::Opacity => {
                    field(ui, view, chosen, Field::Opacity, BOX);
                    ui.label("%");
                }
                Fade::Position => {
                    field(ui, view, chosen, Field::X, BOX);
                    field(ui, view, chosen, Field::Y, BOX);
                }
                Fade::Scale => {
                    field(ui, view, chosen, Field::ScaleX, BOX - 8.0);
                    let locked = now.scale_locked;
                    let icon = if locked { Icon::Locked } else { Icon::Unlocked };
                    if icons::button(ui, icon, vec2(18.0, 18.0), strings::SCALE_LOCK, locked)
                        .clicked()
                    {
                        edit(view, chosen, None, move |f| {
                            f.scale_locked = !locked;
                            if !locked {
                                f.scale.y = f.scale.x;
                            }
                        });
                    }
                    field(ui, view, chosen, Field::ScaleY, BOX - 8.0);
                }
                Fade::Rotation => match now.rotation_type.axis() {
                    Some(axis) => field(ui, view, chosen, Field::Turn(axis), BOX * 2.0),
                    None => {
                        for axis in [Axis::X, Axis::Y, Axis::Z] {
                            ui.label(RichText::new(strings::axis(axis)).size(10.5));
                            field(ui, view, chosen, Field::Turn(axis), 36.0);
                        }
                    }
                },
            }
            let reset = strings::fade_reset(which);
            if icons::button(ui, Icon::Reset, vec2(18.0, 18.0), &reset, false).clicked() {
                edit(view, chosen, None, move |f| which.reset(f));
            }
        });
    }
    ui.horizontal(|ui| {
        label(ui, TICKS, "");
        let items: Vec<_> = geometry::ROTATION_TYPES
            .iter()
            .map(|t| (*t, strings::rotation_type(*t).to_owned()))
            .collect();
        let kind = chosen.same(|c| values(c).rotation_type);
        if let Some(to) = pick(ui, strings::ROTATION_TYPE, 130.0, kind.as_ref(), &items) {
            edit(view, chosen, None, move |f| f.rotation_type = to);
        }
    });
}

fn preview(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, rect: Rect) {
    let store = &view.doc.store;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0, egui::Color32::from_rgb(4, 4, 16));
    let fade = chosen.first();
    let Some(target) = target(store, fade) else {
        return;
    };
    let Some(stage) = picture::stage_size(store, target) else {
        return;
    };
    let (sw, sh) = (stage.0 as f32, stage.1 as f32);
    let fit = ((rect.width() - 40.0) / sw)
        .min((rect.height() - 40.0) / sh)
        .max(0.001);
    let area = Rect::from_center_size(rect.center(), vec2(sw * fit, sh * fit));
    let from = geometry::geometry(&target.kind)
        .cloned()
        .unwrap_or_default();
    let relative = matches!(
        fade.kind,
        CueKind::Fade {
            mode: FadeMode::Relative,
            ..
        }
    );
    let shown = geometry::applied(&values(fade), &from, relative);
    picture::draw(
        &painter,
        area,
        fit,
        stage,
        picture::picture_size(store, target),
        &shown,
    );
}

/// Whether a Fade shows this tab: aimed at a cue with a picture, or at nothing yet.
pub fn shown(store: &Store, cue: &Cue) -> bool {
    match &cue.kind {
        CueKind::Fade { target: None, .. } => true,
        CueKind::Fade { .. } => target(store, cue).is_some(),
        _ => false,
    }
}
