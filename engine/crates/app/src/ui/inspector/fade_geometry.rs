// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Geometry: which of its target's picture values it moves and to what, along the
//! Fade's curve or along a path (`fade_path`). On the left the switch between the two, a button taking the target's own values, the stop tick, how the values are read and Preview;
//! in the middle a tick and fields per value, each with a reset, and how the rotation turns; on
//! the right the target's picture on its stage as the Fade leaves it.

use eframe::egui::{self, Rect, Role, Sense, Ui, WidgetInfo, vec2};
use openlab_core::{Axis, Cue, CueKind, FadeGeometry, FadeMode};

use super::{Chosen, change, fade_path, geometry as picture, levels, pick, scrub, typed};
use crate::geometry::{self, Fade, Field};
use crate::store::Store;
use crate::strings;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::icons::Icon;
use crate::ui::theme::Look;
use crate::ui::window::View;

/// The middle column is a little wider than a Video cue's, for its ticks.
const MIDDLE: f32 = picture::MIDDLE_W + 14.0;
const TICKS: f32 = 78.0;
const BOX: f32 = picture::BOX;
/// A ticked value's boxes stand out on this.
const TICKED: egui::Color32 = egui::Color32::from_rgb(133, 130, 33);

fn values(cue: &Cue) -> FadeGeometry {
    match &cue.kind {
        CueKind::Fade { geometry, .. } => **geometry,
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

fn field(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, f: Field, width: f32, on: bool) {
    let name = match f {
        Field::Turn(_) if values(chosen.first()).rotation_type.axis().is_some() => {
            strings::TURN_DEGREES.to_owned()
        }
        _ => strings::geometry_field(f),
    };
    let fill = on.then_some(TICKED);
    let response = picture::flat(ui, fill, picture::FADE_BOX_H, false, |ui| {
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
                        **geometry = new;
                    }
                }))
            },
            |text| {
                let edit = picture::value_box(text, width, picture::FADE_BOX_H);
                if on {
                    edit.text_color(egui::Color32::WHITE)
                } else {
                    edit
                }
            },
        )
    });
    scrub::number(ui, view, chosen, &response, |kind, up| {
        let mut kind = kind.clone();
        if let CueKind::Fade { geometry, .. } = &mut kind {
            **geometry = geometry::fade_dragged(f, geometry, up);
        }
        kind
    });
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.edit_locked();
    let held = view.win.inspector.scrubbed(ui, chosen.first().id);
    let held = held.as_ref();
    let chosen = held.as_ref().map_or(chosen, Chosen::one);
    // With the path as the edits not answered yet leave it.
    let sent = view.win.sent.cue(view.out, chosen.first()).into_owned();
    let sent = &sent;
    let chosen = if chosen.many() {
        chosen
    } else {
        Chosen::one(&sent)
    };
    let along_path = crate::fade_path::on(&chosen.first().kind);
    let middle_width = (!along_path).then_some(MIDDLE);
    let preview_rect = picture::columns(ui, middle_width, |ui, board| {
        let room = picture::left_room(board);
        let top = picture::within(ui, room, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            ui.add_enabled_ui(free, |ui| {
                fade_path::switch(ui, view, chosen.first().id, along_path);
                if along_path {
                    fade_path::left(ui, view, chosen);
                }
            });
            if along_path {
                return ui.min_rect().bottom();
            }
            let has = !chosen.many() && target(&view.doc.store, chosen.first()).is_some();
            let take = ui
                .add_enabled_ui(free && has, |ui| {
                    ctl::Button::new(strings::TAKE_GEOMETRY)
                        .size(Size::Small)
                        .show(ui)
                })
                .inner;
            if take.clicked()
                && let Some(from) = target(&view.doc.store, chosen.first())
                    .and_then(|t| geometry::geometry(&t.kind))
                    .cloned()
            {
                edit(view, chosen, None, |f| geometry::take(f, &from));
            }
            ui.min_rect().bottom()
        });
        // The Fade's own settings pinned to the column's foot, clear of what is above them.
        let below = Size::Small.mark() + Size::Small.height() + 10.0;
        let foot = egui::Rect::from_min_max(
            egui::pos2(room.left(), (room.bottom() - below).max(top + 16.0)),
            egui::pos2(room.right(), room.bottom().max(top + 16.0 + below)),
        );
        picture::within(ui, foot, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.spacing_mut().interact_size.y = Size::Small.height();
            levels::foot(ui, view, chosen, (82.0, 75.0), 8.0);
        });
        if along_path {
            return;
        }
        picture::within(ui, picture::middle_room(board), |ui| {
            ui.add_enabled_ui(free, |ui| middle(ui, view, chosen));
        });
    });
    if along_path {
        ui.scope(|ui| fade_path::show(ui, view, chosen, preview_rect));
    } else if preview_rect.width() > 1.0 {
        let response = ui.interact(
            preview_rect,
            egui::Id::unique("fade geometry preview"),
            Sense::hover(),
        );
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, strings::FADE_PREVIEW));
        preview(ui, view, chosen, preview_rect);
    }
}

fn middle(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    // Rows 26 points apart, as the macOS app's grid sets them on their baselines.
    ui.spacing_mut().item_spacing.y = 10.0;
    ui.spacing_mut().interact_size.y = 16.0;
    let now = values(chosen.first());
    for which in Fade::ALL {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let on = chosen.same(|c| which.on(&values(c)));
            let name = strings::fade_value(which);
            let mark = match on {
                None => ctl::Tick::Mixed,
                Some(true) => ctl::Tick::On,
                Some(false) => ctl::Tick::Off,
            };
            let left = egui::Layout::left_to_right(egui::Align::Center);
            let tick = ui
                .allocate_ui_with_layout(vec2(TICKS, 16.0), left, |ui| {
                    ui.set_min_width(TICKS);
                    ctl::check(ui, mark, strings::fade_value_short(which), Size::Small)
                })
                .inner;
            let ticked = on == Some(true);
            tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, ticked, &name));
            if tick.clicked() {
                edit(view, chosen, None, move |f| which.set_on(f, !ticked));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = picture::LINE_GAP;
                match which {
                    Fade::Opacity => {
                        field(ui, view, chosen, Field::Opacity, BOX, ticked);
                        let look = Look::from(ui);
                        ctl::label(ui, "%", ctl::font(Size::Small), look.label_dim, None);
                    }
                    Fade::Position => {
                        field(ui, view, chosen, Field::X, BOX, ticked);
                        field(ui, view, chosen, Field::Y, BOX, ticked);
                    }
                    Fade::Scale => {
                        field(ui, view, chosen, Field::ScaleX, BOX, ticked);
                        let locked = now.scale_locked;
                        let icon = if locked { Icon::Locked } else { Icon::Unlocked };
                        if picture::glyph(ui, icon, strings::SCALE_LOCK, locked).clicked() {
                            edit(view, chosen, None, move |f| {
                                f.scale_locked = !locked;
                                if !locked {
                                    f.scale.y = f.scale.x;
                                }
                            });
                        }
                        field(ui, view, chosen, Field::ScaleY, BOX, ticked);
                    }
                    Fade::Rotation => match now.rotation_type.axis() {
                        Some(axis) => field(ui, view, chosen, Field::Turn(axis), BOX, ticked),
                        None => {
                            for axis in [Axis::X, Axis::Y, Axis::Z] {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                picture::axis_label(ui, axis);
                                field(
                                    ui,
                                    view,
                                    chosen,
                                    Field::Turn(axis),
                                    picture::TURN_BOX,
                                    ticked,
                                );
                                ui.add_space(6.0);
                            }
                            ui.spacing_mut().item_spacing.x = picture::LINE_GAP;
                        }
                    },
                }
                let reset = strings::fade_reset(which);
                if picture::reset_glyph(ui, &reset).clicked() {
                    edit(view, chosen, None, move |f| which.reset(f));
                }
            });
        });
    }
    ui.horizontal(|ui| {
        // The pop-up starts where the boxes do.
        ui.add_space(TICKS + 6.0);
        let items: Vec<_> = geometry::ROTATION_TYPES
            .iter()
            .map(|t| (*t, strings::rotation_type(*t).to_owned()))
            .collect();
        let kind = chosen.same(|c| values(c).rotation_type);
        if let Some(to) = pick(ui, strings::ROTATION_TYPE, 120.0, kind.as_ref(), &items) {
            edit(view, chosen, None, move |f| f.rotation_type = to);
        }
    });
}

fn preview(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, rect: Rect) {
    let store = &view.doc.store;
    let painter = ui.painter_at(rect);
    let fade = chosen.first();
    // No picture to aim at: a plain area, no stage.
    let Some(target) = target(store, fade) else {
        painter.rect_filled(rect, 0, picture::PLAIN);
        return;
    };
    painter.rect_filled(rect, 0, picture::SURROUND);
    let stage = picture::stage_size(store, target).unwrap_or((1920, 1080));
    let (area, fit) = picture::stage_area(rect, stage);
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
    let size = picture::shown_picture(&painter, store, target, stage);
    let name = crate::cues::label(store, target);
    let inside = picture::inside(&painter, view.doc, target);
    picture::draw(&painter, area, fit, stage, size, &shown, &name, &inside);
}

/// Whether a Fade shows this tab: aimed at a cue with a picture, or at none (not yet, or its
/// target was deleted).
pub fn shown(store: &Store, cue: &Cue) -> bool {
    match &cue.kind {
        CueKind::Fade { target: aim, .. } => {
            let none = aim.is_none_or(|id| store.cue(id).is_none());
            cue.kind.target_type().is_cue() && (none || target(store, cue).is_some())
        }
        _ => false,
    }
}
