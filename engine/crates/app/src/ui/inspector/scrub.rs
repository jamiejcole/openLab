// SPDX-License-Identifier: GPL-3.0-or-later

//! A drag that changes a cue's picture as it goes: up and down on a number of a Geometry tab, or of
//! the picture in its preview. Every move is sent at once, so the stage follows it, and the moves of
//! one drag are one undo step. The tab shows what the drag made, not the answers to its earlier
//! moves.

use eframe::egui::{CursorIcon, Id, Pos2, Rect, Response, Sense, Ui, Vec2};
use openlab_core::{Cue, CueId, CueKind};

use super::{Chosen, State};
use crate::ui::window::{Do, View};

/// A press on a number that stays within this many points is a click.
const SLOP: f32 = 3.0;

/// The drag under way.
pub struct Scrub {
    by: Id,
    from: Pos2,
    began: CueKind,
    /// The cue as its moves leave it.
    cue: Cue,
    key: String,
    moved: bool,
}

impl State {
    /// The cue as a drag under way leaves it, if one is of `cue`. One whose release was lost ends.
    pub fn scrubbed(&mut self, ui: &Ui, cue: CueId) -> Option<Cue> {
        let over = ui.input(|i| !i.pointer.any_down() && !i.pointer.any_released());
        if over {
            self.scrub = None;
        }
        let scrub = self.scrub.as_ref().filter(|s| s.cue.id == cue)?;
        Some(scrub.cue.clone())
    }
}

/// A number's field takes drags: up raises it, down lowers it, by `dragged` of the cue as it was at
/// the press and the points moved up. A press that does not move edits its text, all of it
/// selected; so does one made while another field is typed in, which ends that typing. `name` is
/// its tooltip.
pub fn number(
    ui: &Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    (field, name): (&Response, &str),
    dragged: impl Fn(&CueKind, f64) -> CueKind,
) {
    if !ui.is_enabled() || field.has_focus() {
        end(view, field.id.with("drag"));
        return;
    }
    let id = field.id.with("drag");
    let over = ui.interact(field.rect, id, Sense::click_and_drag());
    let over = over.on_hover_cursor(CursorIcon::Text).on_hover_text(name);
    if over.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed())
        && view.win.inspector.draft.is_none()
    {
        begin(ui, view, chosen, id);
    }
    let moved = go_on(ui, view, id, SLOP, |began, by| {
        dragged(began, -f64::from(by.y))
    });
    if over.clicked() && moved != Some(true) || moved == Some(false) {
        field.request_focus();
        crate::ui::cue_list::select_all(ui.ctx(), field.id);
    }
}

/// The picture in `rect` is dragged: `dragged` of the cue as it was at the press and the way moved.
pub fn picture(
    ui: &Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    (id, rect): (Id, Rect),
    dragged: impl Fn(&CueKind, Vec2) -> CueKind,
) -> Response {
    let over = ui.interact(rect, id, Sense::drag());
    if over.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        begin(ui, view, chosen, id);
    }
    go_on(ui, view, id, 0.0, dragged);
    over
}

fn begin(ui: &Ui, view: &mut View<'_>, chosen: Chosen<'_>, by: Id) {
    let Some(from) = ui.input(|i| i.pointer.press_origin()) else {
        return;
    };
    let cue = chosen.first().clone();
    view.win.inspector.scrub = Some(Scrub {
        by,
        from,
        began: cue.kind.clone(),
        cue,
        key: format!("geometry-scrub-{}", uuid::Uuid::new_v4()),
        moved: false,
    });
}

/// Its control cannot be dragged any more: the drag ends where it is.
pub fn end(view: &mut View<'_>, by: Id) {
    view.win.inspector.scrub.take_if(|s| s.by == by);
}

/// Sends what the pointer's move makes of the cue, if it makes another. Whether it moved, once the
/// button is let go.
fn go_on(
    ui: &Ui,
    view: &mut View<'_>,
    by: Id,
    slop: f32,
    dragged: impl Fn(&CueKind, Vec2) -> CueKind,
) -> Option<bool> {
    let mut scrub = view.win.inspector.scrub.take_if(|s| s.by == by)?;
    let (at, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down()));
    let way = at.map_or(Vec2::ZERO, |at| at - scrub.from);
    // Only up and down counts on a number, as it is all that changes it.
    let far = if slop > 0.0 {
        way.y.abs()
    } else {
        way.length()
    };
    scrub.moved |= far > slop;
    if scrub.moved && at.is_some() {
        let to = dragged(&scrub.began, way);
        if let Some(command) = crate::cues::change(&scrub.cue, |kind| kind.clone_from(&to)) {
            scrub.cue.kind = to;
            view.out.push(Do::Edit(command, Some(scrub.key.clone())));
        }
    }
    if down {
        view.win.inspector.scrub = Some(scrub);
        return None;
    }
    Some(scrub.moved)
}
