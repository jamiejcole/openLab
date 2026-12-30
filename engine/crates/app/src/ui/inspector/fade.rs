// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Curve tab: the shape, its strength, the scale levels move on and the duration on
//! the left, with the live preview's button at the foot; the graphs of a level going up and of one
//! going down on the right, with a lock between them that mirrors an edit of either onto the other.

use eframe::egui::{self, ScrollArea, Ui, vec2};
use openlab_core::{
    AudioDomain, CURVE_PARAMETER_RANGE, Command, Cue, CueKind, CurveShape, CurveType, FadeCueCurve,
};

use super::{Chosen, change, levels, pick, popup_width, short, tick, typed};
use crate::cues::{self, Field};
use crate::store::Store;
use crate::strings;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::curve::{self, Change, Graph, Phase};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::Look;
use crate::ui::window::View;

const SIDE: f32 = 170.0;
/// The room between the column and the graphs.
const GAP: f32 = 12.0;

fn curve_of(cue: &Cue) -> Option<&FadeCueCurve> {
    match &cue.kind {
        CueKind::Fade { curve, .. } => Some(curve),
        _ => None,
    }
}

fn edit_curve(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    edit: impl Fn(&mut FadeCueCurve),
) {
    change(view, chosen, join, |kind| {
        if let CueKind::Fade { curve, .. } = kind {
            edit(curve);
        }
    });
}

fn strength(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    let (low, high) = CURVE_PARAMETER_RANGE;
    (low..=high).contains(&value).then_some(value)
}

fn strength_text(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn set_strength(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let value = strength(text).ok_or(strings::BAD_STRENGTH)?;
    Ok(cues::change(cue, |kind| {
        if let CueKind::Fade { curve, .. } = kind {
            curve.rising.parameter = value;
            curve.falling.parameter = value;
        }
    }))
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let Some(now) = curve_of(chosen.first()).cloned() else {
        return;
    };
    let free = !view.doc.edit_locked();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        // The column scrolls when the tab is shorter than its controls, its bar in the gap beside it.
        ui.allocate_ui_with_layout(vec2(SIDE + GAP, height), column, |ui| {
            ui.set_min_width(SIDE + GAP);
            ScrollArea::vertical()
                .id_salt("curve side")
                .auto_shrink(false)
                .max_width(SIDE + GAP)
                .max_height(height)
                .show(ui, |ui| {
                    ui.set_width(SIDE);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    // Preview is the last of the column, and works in Show Mode.
                    let above = height - Size::Small.height() - 10.0;
                    ui.add_enabled_ui(free, |ui| side(ui, view, chosen, &now, above));
                    levels::preview(ui, view, SIDE);
                });
        });
        let room = ui.available_width();
        let gutter = 18.0;
        let width = ((room - gutter - 8.0) / 2.0).max(60.0);
        let size = vec2(width, height.max(60.0));
        let duration = match chosen.first().kind {
            CueKind::Fade { duration, .. } => duration,
            _ => 0.0,
        };
        let mirrors = !view.win.inspector.curves_apart;
        let (rising_rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.add_space(4.0);
        let (gutter_rect, _) = ui.allocate_exact_size(vec2(gutter, size.y), egui::Sense::hover());
        ui.add_space(4.0);
        let (falling_rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if lock(ui, gutter_rect, free, mirrors).clicked() {
            view.win.inspector.curves_apart = mirrors;
        }
        for (rising, rect) in [(true, rising_rect), (false, falling_rect)] {
            let shape = if rising { &now.rising } else { &now.falling };
            let graph = Graph {
                // A drag stays with the Fade it began on.
                id: egui::Id::unique(("curve", chosen.key, rising)),
                shape,
                rising,
                duration,
                editable: free && !chosen.many(),
                name: if rising {
                    strings::CURVE_RISING
                } else {
                    strings::CURVE_FALLING
                },
                dark: view.look.dark,
                readout: None,
                side: None,
            };
            view.win.inspector.take_keys(graph.id);
            if let Some((Change::Points(points), phase)) = graph.show(ui, rect) {
                edited(view, chosen, points, phase, rising, mirrors);
            }
        }
    });
}

fn edited(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    points: Vec<openlab_core::CurvePoint>,
    phase: Phase,
    rising: bool,
    mirrors: bool,
) {
    if phase == Phase::Began {
        view.win.inspector.new_gesture();
    }
    let join = (phase != Phase::Once)
        .then(|| view.win.inspector.gesture_key())
        .flatten();
    edit_curve(view, chosen, join, |curve| {
        let (own, other) = if rising {
            (&mut curve.rising, &mut curve.falling)
        } else {
            (&mut curve.falling, &mut curve.rising)
        };
        own.points.clone_from(&points);
        if mirrors {
            other.points = curve::mirrored(&points);
        }
    });
}

/// The lock between the graphs: a padlock with no bezel, shut while an edit of one graph is
/// made to the other too.
fn lock(ui: &mut Ui, gutter: egui::Rect, free: bool, mirrors: bool) -> egui::Response {
    let at = egui::Rect::from_center_size(gutter.center(), vec2(18.0, 18.0));
    let sense = if free {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(at, egui::Id::unique("fade curve lock"), sense);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, free, mirrors, strings::CURVE_LOCK)
    });
    let look = Look::from(ui);
    let icon = if mirrors {
        Icon::Locked
    } else {
        Icon::Unlocked
    };
    let colour = if free { look.label_dim } else { look.faint };
    icons::draw(
        ui.painter(),
        egui::Rect::from_center_size(at.center(), vec2(13.0, 13.0)),
        icon,
        colour,
    );
    response.on_hover_text(strings::CURVE_LOCK)
}

/// A row's words before its control: small, in the secondary colour, as wide as they are.
fn lead(ui: &mut Ui, text: &str) {
    let look = Look::from(ui);
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
}

fn side(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &FadeCueCurve, height: f32) {
    let top = ui.min_rect().top();
    let kinds = [
        CurveType::SCurve,
        CurveType::Custom,
        CurveType::Parametric,
        CurveType::Linear,
    ]
    .map(|k| (k, strings::curve_type(k).to_owned()));
    let kind = chosen
        .same(|c| curve_of(c).map(|c| c.rising.kind))
        .flatten();
    if let Some(to) = pick(ui, strings::CURVE_SHAPE, SIDE, kind.as_ref(), &kinds) {
        edit_curve(view, chosen, None, |curve| {
            curve.rising.kind = to;
            curve.falling.kind = to;
        });
    }
    if kind == Some(CurveType::Parametric) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            lead(ui, strings::CURVE_STRENGTH);
            typed(
                ui,
                view,
                chosen,
                strings::CURVE_STRENGTH,
                |cue| {
                    curve_of(cue)
                        .map(|c| strength_text(c.rising.parameter))
                        .unwrap_or_default()
                },
                set_strength,
                |text| short(text).desired_width(90.0),
            );
        });
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        lead(ui, strings::CURVE_DOMAIN);
        let domains = [
            AudioDomain::Slider,
            AudioDomain::Decibel,
            AudioDomain::Linear,
        ]
        .map(|d| (d, strings::audio_domain(d).to_owned()));
        let now = chosen
            .same(|c| curve_of(c).map(|c| c.audio_domain))
            .flatten();
        let width = popup_width(ui, domains.iter().map(|d| d.1.as_str()), Size::Small);
        if let Some(to) = pick(ui, strings::CURVE_DOMAIN, width, now.as_ref(), &domains) {
            edit_curve(view, chosen, None, |curve| curve.audio_domain = to);
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        lead(ui, strings::DURATION);
        let store = &view.doc.store;
        typed(
            ui,
            view,
            chosen,
            strings::DURATION,
            |cue| Field::Duration.text(store, cue),
            |store, cue, text| Field::Duration.command(store, cue, text),
            |text| short(text).desired_width(90.0),
        );
    });
    // Reset and the stop tick at the foot of the column.
    let points = |c: &CurveShape| curve::has_points(c.kind) && !c.points.is_empty();
    let resets = curve::has_points(now.rising.kind);
    let below = Size::Small.check()
        + if resets {
            Size::Small.height() + 10.0
        } else {
            0.0
        };
    let used = ui.min_rect().bottom() - top;
    ui.add_space((height - used - below - 10.0).max(0.0));
    if resets
        && ctl::Button::new(strings::CURVE_RESET)
            .size(Size::Small)
            .show(ui)
            .clicked()
        && (points(&now.rising) || points(&now.falling))
    {
        edit_curve(view, chosen, None, |curve| {
            curve.rising.points.clear();
            curve.falling.points.clear();
        });
    }
    let stops = |c: &Cue| {
        matches!(
            c.kind,
            CueKind::Fade {
                stop_target_when_done: true,
                ..
            }
        )
    };
    if let Some(on) = tick(ui, chosen, strings::STOP_TARGET, stops) {
        change(view, chosen, None, |kind| {
            if let CueKind::Fade {
                stop_target_when_done,
                ..
            } = kind
            {
                *stop_target_when_done = on;
            }
        });
    }
}
