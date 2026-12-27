// SPDX-License-Identifier: GPL-3.0-or-later

//! The strip across the top of a window on another computer's show (NET-06): whose show it is, so
//! it is never taken for one of this computer's, or that the link to it is down. Why something
//! asked for here was not done is said for a while, and at its right end stands what may be done
//! from here, with a menu to allow less of it.

use std::time::Duration;

use eframe::egui::{self, Color32, FontId, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};
use openlab_core::protocol::Request;
use openlab_core::{CollabRights, NEW_GUEST_RIGHTS};

use super::controls;
use super::icons::{self, Icon};
use super::theme::semibold;
use super::window::{Do, View};
use crate::strings::collab as words;

pub const HEIGHT: f32 = 24.0;
/// How long a refusal stays up, seconds.
pub const REFUSAL_FOR: f64 = 12.0;
/// How long one stays up at least, though what it rests on is over.
pub const REFUSAL_LEAST: f64 = 3.0;
const SIDE: f32 = 12.0;
const ICON: f32 = 13.0;
const ARROW: f32 = 7.0;
const GAP: f32 = 16.0;
const FONT: f32 = 12.0;
/// Less room than this says nothing: beside a lost link's message a refusal is then left out.
const LEAST_REFUSAL: f32 = 120.0;
/// The most of the strip a refusal takes while the link is up.
const REFUSAL_SHARE: f32 = 0.75;
/// How strongly cues and what stands by are drawn while the link is down: as they last were, not
/// as they are.
const STALE: f32 = 0.5;
/// The strip's own colour, and the caution's while the link is down: the same in both looks, with
/// words that read on each.
const FACE: Color32 = Color32::from_rgb(51, 92, 120);
const DOWN: Color32 = Color32::from_rgb(255, 214, 0);

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let doc = view.doc;
    let host = doc.store.host.as_deref().unwrap_or_default();
    let remote = doc.store.remote.as_ref();
    let down = remote.is_some() && doc.link_down();
    let (face, ink) = if down {
        (DOWN, Color32::BLACK)
    } else {
        (FACE, Color32::WHITE)
    };
    let whole = ui.max_rect();
    ui.painter().rect_filled(whole, 0, face);
    let row = whole.shrink2(vec2(SIDE, 0.0));
    let row = row.with_max_x(row.right() - rights(ui, view, row, ink));
    let state = words::strip(host, remote);
    let tip = remote.map_or_else(|| state.clone(), |r| words::strip_tip(&state, &r.address));
    let wide = |text: &str, font: FontId| {
        let galley = ui.painter().layout_no_wrap(text.to_owned(), font, ink);
        galley.size().x.ceil()
    };
    let refusal = refusal(view).and_then(|text| {
        let wanted = wide(text, FontId::proportional(FONT));
        let room = if down {
            // A lost link comes first: a refusal takes what room its message leaves, or none.
            let left = row.width() - GAP - wide(&state, semibold(FONT));
            (left >= wanted.min(LEAST_REFUSAL)).then_some(left)
        } else {
            Some((row.width() * REFUSAL_SHARE).floor())
        };
        room.map(|room| (text, wanted.min(room) + GAP))
    });
    let wide_refusal = refusal.map_or(0.0, |(_, room)| room);
    // A computer's name too long for the strip is cut in its middle, never the words after it.
    let room = row.width() - wide_refusal;
    let state = if wide(&state, semibold(FONT)) > room {
        let left = room - wide(&words::strip("", remote), semibold(FONT));
        let name = super::controls::middle_cut(ui.painter(), host, left.max(0.0), &semibold(FONT));
        words::strip(&name, remote)
    } else {
        state
    };
    line(
        ui,
        row.with_max_x(row.right() - wide_refusal),
        &state,
        semibold(FONT),
        ink,
        false,
    )
    .on_hover_text(tip);
    if let Some((text, room)) = refusal {
        let cell = row.with_min_x(row.right() - room + GAP);
        line(ui, cell, text, FontId::proportional(FONT), ink, true).on_hover_text(text);
        let left = refusal_left(view).clamp(0.01, REFUSAL_FOR);
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left));
    }
    ui.allocate_rect(whole, Sense::hover());
}

/// What may be done from here, at the right of `row`: a click lets less be done, or again what the
/// show computer allows. Gives back the room it takes: none while that is not known.
fn rights(ui: &mut Ui, view: &mut View<'_>, row: Rect, ink: Color32) -> f32 {
    let doc = view.doc;
    let (Some(given), Some(chosen)) = (doc.rights_given(), doc.rights_chosen()) else {
        return 0.0;
    };
    let text = if doc.show_mode_there() {
        words::RIGHTS_SHOW_MODE
    } else {
        words::rights(chosen)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), semibold(FONT), ink);
    let size = galley.size();
    let wide = (ICON + 5.0 + size.x + 6.0 + ARROW).ceil();
    let rect = Rect::from_min_max(pos2(row.right() - wide, row.top()), row.max);
    let id = ui.scope_id().with("strip rights");
    let response = ui.interact(rect.expand2(vec2(6.0, 0.0)), id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    if response.hovered() {
        let face = Color32::from_white_alpha(28);
        ui.painter()
            .rect_filled(response.rect.shrink2(vec2(0.0, 2.0)), 4.0, face);
    }
    let middle = rect.center().y;
    let icon = Rect::from_center_size(pos2(rect.left() + ICON / 2.0, middle), Vec2::splat(ICON));
    icons::draw(ui.painter(), icon, Icon::Remote, ink);
    let at = pos2(icon.right() + 5.0, (middle - size.y / 2.0).round());
    ui.painter().galley(at, galley, ink);
    let (x, y) = (rect.right() - ARROW, middle - ARROW / 4.0);
    let arrow = vec![
        pos2(x, y),
        pos2(x + ARROW / 2.0, y + ARROW / 2.0),
        pos2(x + ARROW, y),
    ];
    ui.painter()
        .add(egui::Shape::line(arrow, egui::Stroke::new(1.5, ink)));
    egui::Popup::menu(&response).show(|ui| {
        controls::menu_rows(ui);
        for choice in choices(given) {
            let on = choice == chosen;
            if controls::menu_choice(ui, on, words::rights(choice)).clicked() && !on {
                view.out
                    .push(Do::Tell(Request::SetRemoteRights { rights: choice }));
            }
        }
    });
    response.on_hover_text(words::rights_tip(text));
    wide + GAP
}

/// What can be chosen of the rights `given`, the least first.
fn choices(given: CollabRights) -> Vec<CollabRights> {
    let edits = CollabRights {
        edit: true,
        ..NEW_GUEST_RIGHTS
    };
    let mut choices = vec![NEW_GUEST_RIGHTS, edits.and(given), given];
    choices.dedup();
    choices
}

/// Draws a part of the window that shows cues: while the link is down dimmed, with no colour of a
/// cue that plays or waits.
pub fn as_last_seen(ui: &mut Ui, view: &mut View<'_>, draw: impl FnOnce(&mut Ui, &mut View<'_>)) {
    if !view.doc.link_down() {
        return draw(ui, view);
    }
    let (look, opacity) = (view.look, ui.opacity());
    view.look = look.at_rest();
    ui.multiply_opacity(STALE);
    draw(ui, view);
    ui.set_opacity(opacity);
    view.look = look;
}

/// Why the last thing asked for was not done, while it is still to be read.
pub fn refusal<'a>(view: &View<'a>) -> Option<&'a str> {
    let fresh = refusal_left(view) > 0.0;
    view.doc.refused.as_deref().filter(|_| fresh)
}

/// How long the last refusal has yet to stay up, seconds.
fn refusal_left(view: &View<'_>) -> f64 {
    let stays = if view.doc.refusal_over {
        REFUSAL_LEAST
    } else {
        REFUSAL_FOR
    };
    stays - (view.now - view.win.refused_at)
}

/// The same reason in the foot of another window of the workspace's that takes its keys: the strip
/// may be behind it. `cell`: the room it has, taken from its right.
pub fn foot(ui: &Ui, view: &View<'_>, cell: Rect) {
    if let Some(text) = refusal(view) {
        let font = FontId::proportional(11.0);
        line(ui, cell, text, font, view.look.red, true).on_hover_text(text);
    }
}

fn line(
    ui: &Ui,
    cell: Rect,
    text: &str,
    font: FontId,
    ink: Color32,
    at_right: bool,
) -> egui::Response {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(cell.width().max(0.0));
    let galley = ui.painter().layout_job(job);
    let left = if at_right {
        cell.right() - galley.size().x
    } else {
        cell.left()
    };
    let rect = Rect::from_min_size(
        pos2(left, (cell.center().y - galley.size().y / 2.0).round()),
        galley.size(),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with(("strip", at_right)),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().galley(rect.min, galley, ink);
    response
}
