// SPDX-License-Identifier: GPL-3.0-or-later

//! The strip across the top of a window on another computer's show (NET-06): whose show it is, so
//! it is never taken for one of this computer's, or that the link to it is down. Why something
//! asked for here was not done is said at its right end for a while.

use std::time::Duration;

use eframe::egui::{self, Color32, FontId, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use super::theme::semibold;
use super::window::View;
use crate::strings::collab as words;

pub const HEIGHT: f32 = 24.0;
/// How long a refusal stays up, seconds.
pub const REFUSAL_FOR: f64 = 12.0;
const SIDE: f32 = 12.0;
const GAP: f32 = 16.0;
const FONT: f32 = 12.0;
/// The strip's own colour, and the caution's while the link is down: the same in both looks, with
/// words that read on each.
const FACE: Color32 = Color32::from_rgb(51, 92, 120);
const DOWN: Color32 = Color32::from_rgb(255, 214, 0);

pub fn show(ui: &mut Ui, view: &View<'_>) {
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
    let state = words::strip(host, remote);
    let tip = remote.map_or_else(|| state.clone(), |r| format!("{state}\n{}", r.address));
    // Whose show it is gives way first: why something was not done is what the operator is after.
    let refusal = refusal(view);
    let wide = refusal.map_or(0.0, |text| {
        let font = FontId::proportional(FONT);
        let galley = ui.painter().layout_no_wrap(text.to_owned(), font, ink);
        (galley.size().x.ceil() + GAP).min(row.width() * 0.75)
    });
    line(
        ui,
        row.with_max_x(row.right() - wide),
        &state,
        semibold(FONT),
        ink,
        false,
    )
    .on_hover_text(tip);
    if let Some(text) = refusal {
        let cell = row.with_min_x(row.right() - wide + GAP);
        line(ui, cell, text, FontId::proportional(FONT), ink, true).on_hover_text(text);
        let left = REFUSAL_FOR - (view.now - view.win.refused_at);
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left.clamp(0.01, REFUSAL_FOR)));
    }
    ui.allocate_rect(whole, Sense::hover());
}

/// Why the last thing asked for was not done, while it is still to be read.
pub fn refusal<'a>(view: &View<'a>) -> Option<&'a str> {
    let fresh = view.now - view.win.refused_at < REFUSAL_FOR;
    view.doc.refused.as_deref().filter(|_| fresh)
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
