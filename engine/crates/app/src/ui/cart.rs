// SPDX-License-Identifier: GPL-3.0-or-later

//! A cart (CL-04; QLab 5 manual pp. 136-137) drawn in the cue list's place, as the macOS app's:
//! its grid of tiles, row by row, the columns sharing the width down to the tile size's least and
//! the grid scrolling past it. A tile holds one cue: its number and name, colour, type, state,
//! time and progress, and a start button at its upper right (a broken cue's red mark in its
//! place, the reason in the tooltip). The window's selection is the tiles chosen, so the
//! inspector, the Edit menu and the keys act on them; a cart has no playhead, and GO starts the
//! selected tiles.

use eframe::egui::{
    self, Color32, FontId, Id, PointerButton, Pos2, Rect, Response, Role, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{CartGrid, CartPosition, Command, Cue, CueColor, CueId, CueListId, RowSize};

use super::actions::Action;
use super::carry::{self, Cargo};
use super::cue_list::{cue_mark, duration_shown, kind_icon, progress_colour, state_detail};
use super::icons::{self, Icon};
use super::spoken;
use super::theme::{self, Look};
use super::window::{Do, SIDEWAYS_BAR, View};
use crate::strings::spoken as words;
use crate::{cues, strings, times};

/// The room round the grid and between its tiles.
const INSET: f32 = 6.0;
const GAP: f32 = 6.0;
/// A tile's room inside its edge.
const MARGIN: f32 = 8.0;

/// A tile size's height, least width, text size and start button side, as the Mac's.
pub fn tile_height(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 56.0,
        RowSize::Medium => 110.0,
        RowSize::Large => 160.0,
    }
}

/// The height a cart's area asks for at the least, as the Mac's: one whole row of its tiles, of
/// medium ones where its tiles are large, and the sideways scroll bar under it, so the least
/// window still shows a row whole.
pub fn least_height(size: RowSize) -> f32 {
    let size = match size {
        RowSize::Large => RowSize::Medium,
        other => other,
    };
    tile_height(size) + 2.0 * INSET + SIDEWAYS_BAR
}

pub fn tile_least_width(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 104.0,
        RowSize::Medium => 150.0,
        RowSize::Large => 220.0,
    }
}

fn tile_font(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 11.0,
        RowSize::Medium => 13.0,
        RowSize::Large => 17.0,
    }
}

fn tile_button(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 16.0,
        RowSize::Medium => 22.0,
        RowSize::Large => 28.0,
    }
}

/// The tiles' width for a view `room` wide: the columns share it, down to the size's least.
pub fn tile_width(grid: CartGrid, size: RowSize, room: f32) -> f32 {
    let columns = f32::from(grid.columns.max(1));
    ((room - 2.0 * INSET - GAP * (columns - 1.0)) / columns)
        .floor()
        .max(tile_least_width(size))
}

/// The tiles' height for a view `room` high: the size's, but a view too short for one row of them
/// shrinks them, to the small size's at least, rather than cut the row.
fn fitted_height(size: RowSize, room: f32) -> f32 {
    tile_height(size)
        .min(room - 2.0 * INSET)
        .max(tile_height(RowSize::Small))
}

/// A tile's place in a grid whose top left is `origin`, each of its tiles `tile_size`.
fn tile_rect(origin: Pos2, tile: CartPosition, tile_size: Vec2) -> Rect {
    let step = tile_size + Vec2::splat(GAP);
    let x = INSET + f32::from(tile.column.saturating_sub(1)) * step.x;
    let y = INSET + f32::from(tile.row.saturating_sub(1)) * step.y;
    Rect::from_min_size(origin + vec2(x, y), tile_size)
}

/// The whole grid's size with each of its tiles `tile_size`.
fn grid_size(grid: CartGrid, tile_size: Vec2) -> Vec2 {
    let (rows, columns) = (f32::from(grid.rows), f32::from(grid.columns));
    vec2(
        2.0 * INSET + columns * tile_size.x + (columns - 1.0).max(0.0) * GAP,
        2.0 * INSET + rows * tile_size.y + (rows - 1.0).max(0.0) * GAP,
    )
}

/// The label colour (white on a dark window, black on a light one) at an alpha: a fill of it at
/// a low strength lifts a tile off the grid's ground in either.
fn ink(look: &Look, alpha: f32) -> Color32 {
    theme::ink(look.dark, alpha.clamp(0.0, 1.0))
}

/// An opaque colour at an alpha.
fn faded(colour: Color32, alpha: f32) -> Color32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    Color32::from_rgba_unmultiplied(colour.r(), colour.g(), colour.b(), a)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, grid: CartGrid) {
    let list = view.win.list;
    let size = view.doc.store.workspace().settings.cart_tile_size;
    let editable = !view.doc.edit_locked();
    // The empty tile chosen goes once a cue is on it (a paste, a new cue) or it is off the grid.
    if view
        .win
        .chosen_tile
        .is_some_and(|t| !grid.holds(t) || cues::cart_cue(&view.doc.store, list, t).is_some())
    {
        view.win.chosen_tile = None;
    }
    view.win.scroll_to = None;
    let area = ui.available_rect_before_wrap();
    let (pressed, released, pointer) = ui.input(|i| {
        (
            i.pointer.any_pressed(),
            i.pointer.any_released(),
            i.pointer.latest_pos(),
        )
    });
    if pressed && ui.rect_contains_pointer(area) && !view.win.in_list_window {
        view.win.leave_list();
    }
    // The start button let go of, wherever the pointer is now: the cue's second trigger on release.
    if let Some(cue) = view.win.tile_held
        && (released || !ui.input(|i| i.pointer.button_down(PointerButton::Primary)))
    {
        view.win.tile_held = None;
        view.out
            .push(Do::Transport(vec![TransportAction::TriggerReleased {
                cue,
            }]));
    }
    view.win.tile_under = None;
    let mut drop_on: Option<CartPosition> = None;
    ScrollArea::both()
        .id_salt(("cart", list.0))
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let tile_size = vec2(
                tile_width(grid, size, viewport.width()),
                fitted_height(size, viewport.height()),
            );
            let needed = grid_size(grid, tile_size).max(viewport.size());
            let (whole, _) = ui.allocate_exact_size(needed, Sense::hover());
            let seen = ui.clip_rect();
            let store = &view.doc.store;
            let listens = spoken::listens(ui);
            let count = usize::from(grid.rows) * usize::from(grid.columns);
            spoken::items(ui, count, || {
                words::tiles_of(store.list(list).map_or("", |l| l.name.as_str()))
            });
            // The tile chosen last: a cue's, or an empty one; looked for only for a screen reader.
            let lead = view.win.selection.lead();
            let mut tiles = grid.tiles().filter(|_| listens);
            let lead = tiles.find_map(|tile| {
                let cue = cues::cart_cue(store, list, tile).map(|c| c.id);
                let on = if cue.is_some() {
                    cue == lead
                } else {
                    view.win.chosen_tile == Some(tile)
                };
                on.then(|| tile_id(ui, list, tile, cue))
            });
            let moved = spoken::moved(ui, lead);
            if view.win.lists_speak(ui.ctx()) {
                spoken::here(ui, lead);
            }
            for (place, tile) in grid.tiles().enumerate() {
                let rect = tile_rect(whole.min, tile, tile_size);
                if pointer.is_some_and(|p| rect.contains(p) && seen.contains(p)) {
                    view.win.tile_under = Some(tile);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let at = draw_tile(ui, view, (list, tile, place, moved), rect, size, editable);
                drop_on = drop_on.or(at);
            }
        });
    drag(ui, view, drop_on);
    view.win.rows.update(&view.doc.store, list);
}

fn tile_id(ui: &Ui, list: CueListId, tile: CartPosition, cue: Option<CueId>) -> Id {
    let on = cue.map(|c| c.0);
    ui.scope_id()
        .with(("cart-tile", list.0, tile.row, tile.column, on))
}

/// Draws one tile and takes what is done to it. The tile a drag over it would land on.
fn draw_tile(
    ui: &mut Ui,
    view: &mut View<'_>,
    (list, tile, place, moved): (CueListId, CartPosition, usize, bool),
    rect: Rect,
    size: RowSize,
    editable: bool,
) -> Option<CartPosition> {
    let look = view.look;
    // Of this window's grid: a cart shown in two windows draws a tile in each.
    // And of its cue: a press on a cue is not another's that takes its tile.
    let cue = cues::cart_cue(&view.doc.store, list, tile).cloned();
    let id = tile_id(ui, list, tile, cue.as_ref().map(|c| c.id));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    spoken::hold(&response, moved);
    let painter = ui.painter_at(rect);
    let body = rect.shrink(1.5);
    let dragged_here = (view.win.drag.as_ref().is_some_and(|d| d.len() == 1)
        // A tile is moved, never copied.
        && !carry::copies(ui.ctx())
        || matches!(view.win.new_drag, Some(Cargo::Kind(_))))
        && cue.is_none()
        && editable
        && carry::drag_at(ui, view.win)
            .is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p));
    let files_here = cue.is_none()
        && editable
        && response.contains_pointer()
        && ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    let Some(cue) = cue else {
        let chosen = view.win.chosen_tile == Some(tile);
        spoken::item(&response, chosen, place, None, || {
            strings::empty_tile(tile.row, tile.column)
        });
        painter.rect_filled(body, 5.0, ink(&look, 0.05));
        if chosen || dragged_here || files_here {
            painter.rect_stroke(
                body,
                5.0,
                Stroke::new(2.0, look.selection),
                StrokeKind::Middle,
            );
        }
        empty_press(ui, view, tile, &response, editable);
        return dragged_here.then_some(tile);
    };
    let store = &view.doc.store;
    let selected = view.win.selection.contains(cue.id);
    let run = store.state(cue.id);
    let title = cues::title(store, &cue);
    let as_tile = spoken::Place {
        tile: true,
        ..spoken::Place::default()
    };
    spoken::item(&response, selected, place, None, || {
        spoken::row(store, &cue, &as_tile)
    });

    painter.rect_filled(body, 5.0, ink(&look, if selected { 0.24 } else { 0.13 }));
    let colour = if store.played.contains(&cue.id) && cue.second_color != CueColor::None {
        cue.second_color
    } else {
        cue.color
    };
    if let Some(tint) = theme::cue_colour(colour, &look) {
        painter.rect_filled(body, 5.0, faded(tint, if selected { 0.6 } else { 0.45 }));
    }
    let (time, part) = duration_shown(view, &cue);
    if let Some(part) = part {
        let colour = progress_colour(store, cue.id, &look);
        let bar = Rect::from_min_size(
            pos2(body.left() + 3.0, body.bottom() - 7.0),
            vec2(body.width() - 6.0, 4.0),
        );
        painter.rect_filled(bar, 2.0, faded(colour, 0.3));
        let done = Rect::from_min_size(bar.min, vec2(bar.width() * part.clamp(0.0, 1.0), 4.0));
        painter.rect_filled(done, 2.0, colour);
    }
    let (edge, width) = if selected {
        (look.selection, 3.0)
    } else {
        (ink(&look, if part.is_none() { 0.35 } else { 0.6 }), 2.0)
    };
    painter.rect_stroke(body, 5.0, Stroke::new(width, edge), StrokeKind::Middle);

    let side = tile_button(size);
    let button = Rect::from_min_size(
        pos2(rect.right() - MARGIN - side, rect.top() + MARGIN - 2.0),
        vec2(side, side),
    );
    let text = ink(&look, if cue.armed { 1.0 } else { 0.5 });
    // A long name wraps inside the tile and is cut at the last line that fits, never drawn over
    // the tile's lower row or past its edge.
    let font = theme::semibold(tile_font(size));
    let words = Rect::from_min_max(
        pos2(body.left() + MARGIN, body.top() + MARGIN - 3.0),
        pos2(
            (button.left() - 6.0).max(body.left() + MARGIN),
            (body.bottom() - 4.0 - (side + 6.0)).max(body.top() + MARGIN - 3.0),
        ),
    );
    wrapped(&painter, words, &title, &font, text);
    let mark = side.min(16.0).min(side - 2.0);
    let mut x = body.left() + MARGIN;
    let y = body.bottom() - MARGIN - mark - if part.is_none() { 0.0 } else { 4.0 };
    icons::draw(
        &painter,
        Rect::from_min_size(pos2(x, y), vec2(mark, mark)),
        kind_icon(&cue),
        text,
    );
    x += mark + 4.0;
    let broken = run.state == WireCueState::Broken;
    if !broken && let Some((icon, tint)) = cue_mark(store, cue.id, &look) {
        icons::draw(
            &painter,
            Rect::from_min_size(pos2(x, y), vec2(mark, mark)),
            icon,
            tint,
        );
        x += mark + 4.0;
    }
    if let Some(seconds) = time {
        let font = FontId::proportional((tile_font(size) - 1.0).max(10.0));
        let galley = painter.layout_no_wrap(times::running(seconds), font, text);
        let left = body.right() - MARGIN - galley.size().x;
        if left > x {
            painter.galley(pos2(left, y + (mark - galley.size().y) / 2.0), galley, text);
        }
    }

    if broken {
        icons::draw(&painter, button.shrink(2.0), Icon::Broken, look.red);
        let reason = state_detail(store, cue.id).unwrap_or_default();
        response.clone().on_hover_text(format!("{title}\n{reason}"));
    } else {
        start_button(ui, view, &cue, &title, button, id);
    }
    tile_press(
        ui,
        view,
        &cue,
        &response,
        (!broken).then_some(button),
        editable,
    );
    None
}

/// Text wrapped to `rect`, cut with an ellipsis at the last line that fits.
fn wrapped(painter: &egui::Painter, rect: Rect, s: &str, font: &FontId, colour: Color32) {
    if s.is_empty() || rect.width() < 8.0 || rect.height() < 4.0 {
        return;
    }
    let line = painter.fonts_mut(|f| f.row_height(font)).max(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = ((rect.height() / line).floor() as usize).max(1);
    let mut job = egui::text::LayoutJob::simple(s.to_owned(), font.clone(), colour, rect.width());
    job.wrap = egui::text::TextWrapping {
        max_width: rect.width(),
        max_rows: rows,
        break_anywhere: false,
        overflow_character: Some('\u{2026}'),
    };
    let galley = painter.layout_job(job);
    painter.galley(rect.min, galley, colour);
}

/// The round start button: down starts the cue, up is its second trigger on release (QLab 5,
/// manual p. 128). Drawn in the label colour with a play mark in the window's, so it reads on a
/// light or a dark window.
fn start_button(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, title: &str, rect: Rect, tile: Id) {
    let look = view.look;
    let on = view.doc.control_refusal().is_none();
    let sense = if on { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, tile.with("start"), sense);
    let name = strings::start_tile(title);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, on, &name));
    let down = response.is_pointer_button_down_on();
    let painter = ui.painter_at(rect);
    painter.circle_filled(
        rect.center(),
        rect.width() / 2.0 - 1.0,
        ink(
            &look,
            if !on {
                0.3
            } else if down {
                0.7
            } else {
                1.0
            },
        ),
    );
    let r = rect.shrink2(vec2(rect.width() * 0.32, rect.height() * 0.28));
    painter.add(Shape::convex_polygon(
        vec![
            pos2(r.left() + r.width() * 0.12, r.top()),
            pos2(r.right(), r.center().y),
            pos2(r.left() + r.width() * 0.12, r.bottom()),
        ],
        look.window,
        Stroke::NONE,
    ));
    let start = TransportAction::Start {
        cue: cue.id,
        audition: false,
    };
    if down && ui.input(|i| i.pointer.primary_pressed()) {
        view.out.push(Do::Transport(vec![start]));
        view.win.tile_held = Some(cue.id);
    } else if spoken::pressed(ui, &response) {
        // A screen reader's press has no pointer: a start and its release, one after the other as a
        // button's (no batch may carry a release).
        let up = TransportAction::TriggerReleased { cue: cue.id };
        view.out.push(Do::Transport(vec![start]));
        view.out.push(Do::Transport(vec![up]));
    }
}

/// A press on a cue's tile (not its start button) selects it, as a click on a row: Shift adds it,
/// Ctrl toggles it. A right press keeps a selection it is in and opens the tile's menu, the row
/// menu less what a cart has no use for.
/// A press on the start button (`button`) only starts the cue: the selection stays as it was.
fn tile_press(
    ui: &Ui,
    view: &mut View<'_>,
    cue: &Cue,
    response: &Response,
    button: Option<Rect>,
    editable: bool,
) {
    if spoken::pressed(ui, response) {
        view.win.chosen_tile = None;
        view.win.selection.set(cue.id);
        if !view.win.in_list_window {
            view.win.leave_list();
        }
        view.out.push(Do::Choose);
        return;
    }
    let (primary, secondary, modifiers, at) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.secondary_pressed(),
            i.modifiers,
            i.pointer.press_origin(),
        )
    });
    let on_button = button.zip(at).is_some_and(|(b, at)| b.contains(at));
    if response.is_pointer_button_down_on() && (primary || secondary) && !on_button {
        view.win.chosen_tile = None;
        let selected = view.win.selection.contains(cue.id);
        let crate::ui::window::Window {
            selection, rows, ..
        } = &mut *view.win;
        if modifiers.command {
            selection.toggle(rows, cue.id);
        } else if modifiers.shift {
            if !selected {
                let mut ids = selection.in_order(&view.doc.store);
                ids.push(cue.id);
                selection.set_all(&ids);
            }
        } else if !(secondary && selected) {
            selection.set(cue.id);
        }
        view.out.push(Do::Choose);
    }
    if response.drag_started_by(PointerButton::Primary) && editable && !on_button {
        view.win.drag = Some(vec![cue.id]);
    }
    if view.win.drag.is_none() && view.win.new_drag.is_none() {
        response.context_menu(|ui| super::row_menu::show(ui, view, cue.id));
    }
}

/// A press on an empty tile chooses it as where a paste or a new cue goes, and the cues are no
/// longer selected; its menu holds Paste, greyed while this app has copied no cues.
fn empty_press(
    ui: &Ui,
    view: &mut View<'_>,
    tile: CartPosition,
    response: &Response,
    editable: bool,
) {
    let (pressed, modifiers) = ui.input(|i| {
        (
            i.pointer.primary_pressed() || i.pointer.secondary_pressed(),
            i.modifiers,
        )
    });
    let spoken = spoken::pressed(ui, response);
    if spoken && !view.win.in_list_window {
        view.win.leave_list();
    }
    if response.is_pointer_button_down_on() && pressed || spoken {
        if !modifiers.shift && !modifiers.command {
            view.win.selection.clear();
        }
        view.win.chosen_tile = Some(tile);
    }
    if view.win.new_drag.is_some() {
        return;
    }
    response.context_menu(|ui| {
        super::controls::menu_rows(ui);
        let paste = super::controls::menu_item(strings::action(Action::Paste));
        if ui
            .add_enabled(editable && view.copied.is_some(), paste)
            .clicked()
        {
            view.win.chosen_tile = Some(tile);
            view.act(Action::Paste);
            ui.close();
        }
        super::controls::menu_separator(ui);
        if ui
            .add(super::controls::menu_item(strings::HELP_ITEM))
            .clicked()
        {
            let kind = super::questions::Kind::Problem {
                title: strings::HELP_ITEM,
                text: strings::NO_HELP.to_owned(),
            };
            let question = super::questions::Question::new(kind);
            view.out.push(Do::Question(question));
            ui.close();
        }
    });
}

/// A tile carried over the grid: let go on an empty tile, its cue moves there (the engine
/// refuses a tile another cue holds); anywhere else nothing moves.
fn drag(ui: &Ui, view: &mut View<'_>, onto: Option<CartPosition>) {
    if let Some((what, released)) = super::toolbar::carried(ui, view, onto.is_some()) {
        if released
            && onto.is_some()
            && let Cargo::Kind(kind) = what
        {
            view.out.push(Do::AddAt {
                kind,
                at: None,
                tile: onto,
            });
        }
        return;
    }
    let Some(dragged) = view.win.drag.clone() else {
        return;
    };
    let (released, cancelled) = ui.input(|i| {
        let released = i.pointer.button_released(PointerButton::Primary);
        let lost = !i.pointer.button_down(PointerButton::Primary) && !released;
        (released, lost || i.key_pressed(egui::Key::Escape))
    });
    if cancelled || view.doc.edit_locked() {
        view.win.drag = None;
        return;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    if released {
        view.win.drag = None;
        if let ([id], Some(to)) = (dragged.as_slice(), onto) {
            view.edit(Command::MoveCartCue { id: *id, to });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns share the width the view has down to the size's least, and the grid is as
    /// large as its tiles: a 15 by 15 grid at the large size is wider and taller than a window.
    #[test]
    fn tiles_share_the_width_down_to_their_least_and_never_overlap() {
        let grid = CartGrid {
            rows: 4,
            columns: 4,
        };
        let width = tile_width(grid, RowSize::Medium, 1000.0);
        assert_eq!(width, ((1000.0 - 12.0 - 18.0) / 4.0_f32).floor());
        let big = CartGrid {
            rows: 15,
            columns: 15,
        };
        assert_eq!(tile_width(big, RowSize::Large, 800.0), 220.0);
        let whole = grid_size(big, vec2(220.0, tile_height(RowSize::Large)));
        assert_eq!(
            whole,
            vec2(
                12.0 + 15.0 * 220.0 + 14.0 * 6.0,
                12.0 + 15.0 * 160.0 + 14.0 * 6.0
            )
        );
        let small = vec2(width, tile_height(RowSize::Small));
        let at = |row, column| tile_rect(Pos2::ZERO, CartPosition { row, column }, small);
        let (a, b, c) = (at(1, 1), at(1, 2), at(2, 1));
        assert!(!a.intersects(b) && !a.intersects(c));
        assert_eq!(b.left() - a.right(), GAP);
        assert_eq!(c.top() - a.bottom(), GAP);
    }
}
