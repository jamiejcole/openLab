// SPDX-License-Identifier: GPL-3.0-or-later

//! What a Network cue's Settings tab shows for its fade: a 1D fade's graph, with From, To and the
//! curve's shape down the right; a 2D fade's path, on a Fade's own canvas, with the live preview
//! switch at the foot. A graph or a canvas stands for every cue shown, so where theirs differ a
//! line says so instead.

use eframe::egui::{self, Align2, Rect, Sense, Ui, pos2, vec2};
use openlab_core::{Command, Cue, CurvePoint, CurveShape, CurveType, MAX_FADE_VALUE};

use super::geometry::within;
use super::network::{change_send, send};
use super::{Chosen, Entry, entry, fade_path, levels};
use crate::cues;
use crate::strings;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::curve::{Change, Graph, Phase};
use crate::ui::window::View;

/// The column's rows: under its top, their height, the room between, and the fields' width.
const TOP: f32 = 10.0;
const FIELD_H: f32 = 22.0;
const ROW_GAP: f32 = 8.0;
const FIELD_W: f32 = 94.0;
const IN: f32 = 10.0;

/// The line that stands where the cues' own curves or paths differ.
fn differ(ui: &mut Ui, view: &View<'_>, board: Rect, text: &str) {
    let room = board.shrink2(vec2(12.0, 0.0));
    let colour = view.look.label_dim;
    let galley = ui.painter().layout(
        text.to_owned(),
        ctl::font(Size::Regular),
        colour,
        room.width().max(1.0),
    );
    let at = Align2::CENTER_CENTER.anchor_size(room.center(), galley.size());
    ui.painter().galley(at.min, galley, colour);
    ui.interact(at, ui.scope_id().with("network differ"), Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// The value both bounds of every cue shown agree on.
fn common(chosen: Chosen<'_>, read: fn(&openlab_core::NetworkSend) -> f64) -> Option<f64> {
    chosen.same(|c| send(c).map(read)).flatten()
}

/// A 1D fade: the graph in `board`, From, To and the shape down `column`.
pub fn curve(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, board: Rect, column: Rect) {
    let line = view.look.line;
    ui.painter()
        .rect_filled(column.with_max_x(column.left() + 1.0), 0, line);
    let free = !view.doc.edit_locked();
    let shape = chosen.same(|c| send(c).map(|s| s.fade_curve.clone()));
    match shape.flatten() {
        Some(shape) => graph(ui, view, chosen, board, &shape, free),
        None => differ(ui, view, board, strings::NET_CURVES_DIFFER),
    }
    within(ui, column, |ui| {
        ui.set_clip_rect(column.intersect(ui.clip_rect()));
        ui.add_enabled_ui(free, |ui| side(ui, view, chosen, column));
    });
}

fn graph(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    board: Rect,
    shape: &CurveShape,
    free: bool,
) {
    let duration = common(chosen, |s| s.duration).unwrap_or(0.0);
    let ends = common(chosen, |s| s.fade_from).zip(common(chosen, |s| s.fade_to));
    let words = ends.map(|(from, to)| {
        move |t: f64, v: f64| {
            let at = (duration > 0.0).then(|| crate::times::running(t * duration));
            strings::network_readout(from + (to - from) * v, at.as_deref())
        }
    });
    let graph = Graph {
        // A drag stays with the cues it began on: others have a graph of their own.
        id: egui::Id::unique(("network curve", chosen.key)),
        shape,
        rising: true,
        duration,
        editable: free && shape.kind == CurveType::Custom,
        name: strings::NET_GRAPH,
        dark: view.look.dark,
        readout: words
            .as_ref()
            .map(|words| words as &dyn Fn(f64, f64) -> String),
        side: None,
    };
    view.win.inspector.take_keys(graph.id);
    if let Some((Change::Points(points), phase)) = graph.show(ui, board) {
        edited(view, chosen, &points, phase);
    }
}

fn edited(view: &mut View<'_>, chosen: Chosen<'_>, points: &[CurvePoint], phase: Phase) {
    if phase == Phase::Began {
        view.win.inspector.new_gesture();
    }
    let join = (phase != Phase::Once)
        .then(|| view.win.inspector.gesture_key())
        .flatten();
    change_send(view, chosen, join, |s| {
        s.fade_curve.points = points.to_vec();
    });
}

fn side(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, column: Rect) {
    let look = view.look;
    let field_left = column.right() - IN - FIELD_W;
    let rows = [
        (strings::NET_FROM, strings::NET_FROM_LABEL, true),
        (strings::NET_TO, strings::NET_TO_LABEL, false),
    ];
    let mut top = column.top() + TOP;
    for (name, label, is_from) in rows {
        let room = Rect::from_min_size(pos2(field_left, top), vec2(FIELD_W, FIELD_H));
        ui.painter().text(
            pos2(field_left - 6.0, room.center().y),
            Align2::RIGHT_CENTER,
            label,
            ctl::font(Size::Small),
            look.label,
        );
        within(ui, room, |ui| {
            entry(
                ui,
                view,
                chosen,
                name,
                move |c| value_text(c, is_from),
                move |_, cue, text| value_typed(cue, text, is_from),
                Entry::new(FIELD_W).small().high(FIELD_H),
            );
        });
        top += FIELD_H + ROW_GAP;
    }
    // At the column's foot, and never over the fields: a short tab cuts it off.
    let foot = column.bottom() - IN - Size::Small.height();
    let room = Rect::from_min_size(
        pos2(column.left() + IN, foot.max(top - ROW_GAP + 6.0)),
        vec2(column.width() - 2.0 * IN, Size::Small.height()),
    );
    within(ui, room, |ui| shapes(ui, view, chosen, room.width()));
}

/// The shape's pop-up: custom or a straight line, then the points' reset.
fn shapes(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, width: f32) {
    let now = chosen
        .same(|c| send(c).map(|s| s.fade_curve.kind))
        .flatten();
    let any_points = chosen
        .iter()
        .any(|c| send(c).is_some_and(|s| !s.fade_curve.points.is_empty()));
    let mixed = chosen
        .same(|c| send(c).map(|s| s.fade_curve.kind))
        .is_none();
    let text = match now {
        Some(kind) => strings::network_shape(kind),
        None if mixed => strings::MIXED,
        None => "",
    };
    let mut picked = None;
    let mut reset = false;
    let (response, _) = ctl::popup(ui, text, Some(width), Size::Small, false, |ui| {
        for kind in [CurveType::Custom, CurveType::Linear] {
            let on = now == Some(kind);
            if ctl::menu_choice(ui, on, strings::network_shape(kind)).clicked() && !on {
                picked = Some(kind);
            }
        }
        ctl::menu_separator(ui);
        ui.add_enabled_ui(any_points, |ui| {
            reset = ctl::menu_choice(ui, false, strings::NET_REMOVE_POINTS).clicked();
        });
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, strings::NET_SHAPE);
        info.current_text_value = Some(text.to_owned());
        info
    });
    if let Some(kind) = picked {
        change_send(view, chosen, None, |s| {
            s.fade_curve.kind = kind;
            // A straight line has no points of its own.
            if kind == CurveType::Linear {
                s.fade_curve.points.clear();
            }
        });
    }
    if reset {
        change_send(view, chosen, None, |s| s.fade_curve.points.clear());
    }
}

/// As few digits as read back as the same number.
fn value_text(cue: &Cue, from: bool) -> String {
    send(cue).map_or_else(String::new, |s| {
        let value = if from { s.fade_from } else { s.fade_to };
        value.to_string()
    })
}

fn value_typed(cue: &Cue, text: &str, from: bool) -> Result<Option<Command>, &'static str> {
    let text = text.trim();
    let value = text.parse::<f64>().ok();
    let Some(value) = value.filter(|v| v.is_finite() && v.abs() <= MAX_FADE_VALUE) else {
        let comma = text.contains(',') && text.replace(',', ".").parse::<f64>().is_ok();
        return Err(if comma {
            strings::NET_DECIMAL_COMMA
        } else {
            strings::NET_BAD_VALUE
        });
    };
    Ok(cues::change(cue, |kind| {
        if let openlab_core::CueKind::Network { send, .. } = kind {
            *(if from {
                &mut send.fade_from
            } else {
                &mut send.fade_to
            }) = value;
        }
    }))
}

/// A 2D fade: the path's canvas in `board`, its settings down `column`.
pub fn path(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, board: Rect, column: Rect) {
    let same = chosen.same(|c| send(c).map(|s| s.path.clone())).is_some();
    if !same {
        differ(ui, view, board, strings::NET_PATHS_DIFFER);
        return;
    }
    let line = view.look.line;
    ui.painter().rect_filled(
        column.with_max_x(column.left()).with_min_x(board.right()),
        0,
        line,
    );
    fade_path::network(ui, view, chosen, board, column);
}

/// The live preview switch, its right edge at `right`: where its left edge is.
pub fn preview(ui: &mut Ui, view: &mut View<'_>, right: f32, middle: f32) -> f32 {
    let width = ctl::text_width(ui, strings::PREVIEW, Size::Small).ceil() + 24.0;
    let room = Rect::from_min_size(
        pos2(right - width, middle - Size::Small.height() / 2.0),
        vec2(width, Size::Small.height()),
    );
    within(ui, room, |ui| {
        let tips = (strings::NET_PREVIEW_ON, strings::NET_PREVIEW_OFF);
        levels::preview_told(ui, view, width, tips);
    });
    room.left()
}
