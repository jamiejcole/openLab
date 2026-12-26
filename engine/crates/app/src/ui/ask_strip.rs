// SPDX-License-Identifier: GPL-3.0-or-later

//! The question whether a new computer may join this show (NET-06), as the macOS app's: a strip
//! over the footer of the show's window, and on the Collaboration page. It is no dialog: it takes
//! no key, nothing waits for it but that computer, and left alone it goes by itself, which lets
//! nobody in. It stands where nothing of the GO area moves as it comes and goes.

use std::time::Duration;

use eframe::egui::{
    Id, Layout, Rect, Response, Role, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{AskingGuest, ErrorCode, Request};
use openlab_core::{CollabKey, CollabRights, NEW_GUEST_RIGHTS};

use super::controls::{self, Button, Size};
use super::theme::{Look, semibold};
use super::window::{Do, View};
use crate::strings::{self, collab as words};

pub const HEIGHT: f32 = 36.0;
const SIDE: f32 = 12.0;
const GAP: f32 = 8.0;
const FONT: f32 = 12.0;
/// Its buttons do nothing for this long, seconds, after it came or another computer took the
/// place of the one before: a click meant for what was there answers nothing.
pub const SETTLES: f64 = 0.7;

/// The first computer that waits to be let in to this show, and how many more do.
fn first(view: &View<'_>) -> Option<(AskingGuest, usize)> {
    let asking = &view.doc.store.collaboration.as_ref()?.asking;
    Some((asking.first()?.clone(), asking.len() - 1))
}

pub fn is_shown(view: &View<'_>) -> bool {
    first(view).is_some()
}

/// Draws a strip's ground and the line over it; the row its text and buttons stand in.
pub(super) fn ground(ui: &Ui, look: &Look) -> Rect {
    let whole = ui.max_rect();
    ui.painter().rect_filled(whole, 0, look.bar);
    ui.painter()
        .hline(whole.x_range(), whole.top() + 0.5, (1.0, look.divider));
    whole.shrink2(vec2(SIDE, 0.0))
}

/// Draws a strip's button with its right edge at `x`, which moves on to the next one's. It never has
/// the keys, not even by Tab: Return and Space are the show's.
pub(super) fn button(
    ui: &mut Ui,
    row: Rect,
    x: &mut f32,
    id: Id,
    title: &str,
    on: bool,
) -> Response {
    let button = Button::new(title).size(Size::Small);
    let fit = button.fitting(ui);
    let at = pos2(*x - fit.x, (row.center().y - fit.y / 2.0).round());
    *x -= fit.x + GAP;
    let area = UiBuilder::new()
        .scope_id(id)
        .max_rect(Rect::from_min_size(at, fit))
        .layout(Layout::left_to_right(eframe::egui::Align::Min));
    let mut cell = ui.new_child(area);
    if !on {
        cell.disable();
    }
    let response = button.show(&mut cell);
    response.surrender_focus();
    response
}

/// Draws the question about the first computer that waits in `ui`'s area.
pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let Some((guest, more)) = first(view) else {
        return;
    };
    let look = view.look;
    let whole = ui.max_rect();
    let row = ground(ui, &look);

    let now = ui.input(|i| i.time);
    let since = match &view.win.asked {
        Some((key, since)) if *key == guest.key => *since,
        _ => {
            view.win.asked = Some((guest.key.clone(), now));
            now
        }
    };
    let left = since + SETTLES - now;
    if left > 0.0 {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left + 0.01));
    }

    let answers = [
        (words::LET_CONTROL, Some(CollabRights::ALL)),
        (words::LET_EDIT, Some(EDIT)),
        (words::LET_VIEW, Some(NEW_GUEST_RIGHTS)),
        (words::TURN_AWAY, None),
    ];
    let mut x = row.right();
    for (title, rights) in answers {
        // The computer's own: a press on one never answers for the next.
        let id = ui.scope_id().with((&guest.key, title));
        let response = button(ui, row, &mut x, id, title, left <= 0.0);
        let name = words::of_computer(title, &guest.name);
        let on = left <= 0.0;
        response.widget_info(|| WidgetInfo::labeled(Role::Button, on, &name));
        let response = response.on_hover_text(words::answer_tip(title));
        if response.clicked() {
            answer(view, guest.key.clone(), rights);
        }
    }

    let room = Rect::from_min_max(row.min, pos2((x - GAP).max(row.left()), row.bottom()));
    let font = semibold(FONT);
    let wide = |text: &str| {
        let ink = eframe::egui::Color32::WHITE;
        let galley = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font.clone(), ink);
        galley.size().x.ceil()
    };
    let whole_text = words::asks(&guest.name, &guest.address, more);
    // A long name is cut in its middle, never the words after it; the address goes first.
    let text = if wide(&whole_text) <= room.width() {
        whole_text.clone()
    } else {
        let left = room.width() - wide(&words::asks_short("", more));
        let name = controls::middle_cut(ui.painter(), &guest.name, left.max(0.0), &font);
        words::asks_short(&name, more)
    };
    super::cue_list::clipped(ui.painter(), room, 0.0, &text, &font, look.label);
    let id = ui.scope_id().with("who asks");
    let response = ui.interact(room, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &whole_text));
    response.on_hover_text(words::asks_tip(&whole_text));
    ui.allocate_rect(whole, Sense::hover());
}

const EDIT: CollabRights = CollabRights {
    view: true,
    edit: true,
    control: false,
};

fn answer(view: &mut View<'_>, key: CollabKey, rights: Option<CollabRights>) {
    view.out.push(Do::Ask(
        Request::AnswerGuest { key, rights },
        Box::new(|app, key, answer| {
            if let Err(why) = answer
                // It went meanwhile, and the question with it.
                && why.code() != Some(ErrorCode::NotFound)
            {
                app.say(key, strings::failure(&why));
            }
        }),
    ));
}
