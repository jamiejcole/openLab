// SPDX-License-Identifier: GPL-3.0-or-later

//! The Cue Lists tab: the workspace's lists and carts, each opening to show its cues set in by
//! their depth, with New List, New Cart and Open in New Window under them. A list dragged up or
//! down among them is put there.

use eframe::egui::{
    self, Color32, FontId, PointerButton, Rect, Role, ScrollArea, Sense, Shape, Stroke, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::{Command, Cue, CueId, CueListId};

use crate::strings;
use crate::ui::actions::Action;
use crate::ui::carry::{self, Cargo};
use crate::ui::controls::{self, Size};
use crate::ui::cue_list::{self, clipped, cue_mark};
use crate::ui::icons;
use crate::ui::questions::{Kind, Question};
use crate::ui::window::{Do, View};
use crate::{cues, store::Store};

/// A row's height, and its parts: the state mark's slot, then the disclosure mark and the name.
const ROW: f32 = 20.0;
const CELL: f32 = 5.0;
const MARK: f32 = 16.0;
const MARK_AT: f32 = 4.0;
const STATUS: f32 = MARK + 8.0;
const DISCLOSURE: f32 = 14.0;
const NAME_GAP: f32 = 4.0;
/// How far in each level of cues is.
const INDENT: f32 = 12.0;
/// The buttons under the lists.
const BUTTONS: f32 = 20.0;
const GAP: f32 = 8.0;

/// One row of the tab.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    List(usize),
    Cue {
        list: CueListId,
        cue: CueId,
        depth: u16,
    },
}

/// The rows shown: each list, and under an open one its cues in order, every level.
fn lines(store: &Store, open: &std::collections::HashSet<CueListId>) -> Vec<Line> {
    let mut lines = Vec::new();
    for (i, list) in store.workspace().cue_lists.iter().enumerate() {
        lines.push(Line::List(i));
        if !open.contains(&list.id) {
            continue;
        }
        // Iterative, so a deep show cannot run out of stack.
        let mut stack: Vec<(&[Cue], usize, u16)> = vec![(list.cues.as_slice(), 0, 1)];
        while let Some((cues, next, depth)) = stack.pop() {
            let Some(cue) = cues.get(next) else {
                continue;
            };
            stack.push((cues, next + 1, depth));
            lines.push(Line::Cue {
                list: list.id,
                cue: cue.id,
                depth,
            });
            if !cue.children().is_empty() {
                stack.push((cue.children(), 0, depth.saturating_add(1)));
            }
        }
    }
    lines
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, area: Rect) {
    let editable = !view.doc.edit_locked();
    let buttons = Rect::from_min_max(pos2(area.left(), area.bottom() - BUTTONS), area.max);
    let table = Rect::from_min_max(area.min, pos2(area.right(), buttons.top() - GAP));
    ui.scope_builder(UiBuilder::new().max_rect(table), |ui| {
        rows(ui, view, table, editable);
    });
    ui.scope_builder(UiBuilder::new().max_rect(buttons), |ui| {
        ui.horizontal(|ui| {
            // Mini buttons, as the Mac's: at any larger size the three titles need more than the
            // sidebar's least width.
            ui.spacing_mut().item_spacing.x = 3.0;
            let (new, cart) = ui
                .add_enabled_ui(editable, |ui| {
                    let new = controls::Button::new(strings::NEW_LIST)
                        .size(Size::Mini)
                        .show(ui);
                    let cart = controls::Button::new(strings::NEW_CART)
                        .size(Size::Mini)
                        .show(ui);
                    (new, cart)
                })
                .inner;
            let lists = &view.doc.store.workspace().cue_lists;
            let index = lists.len();
            if new.clicked() {
                let id = CueListId(uuid::Uuid::new_v4());
                view.edit(Command::AddCueList {
                    index,
                    id,
                    name: strings::list_name(index + 1),
                });
                view.win.show_list_when_made = Some(id);
            }
            // An empty cart of 4 by 4 tiles after the last list, shown once the engine has made
            // it (QLab 5, manual p. 136).
            if cart.clicked() {
                let carts = lists.iter().filter(|l| l.is_cart()).count();
                let id = CueListId(uuid::Uuid::new_v4());
                view.edit(Command::AddCart {
                    index,
                    id,
                    name: strings::cart_name(carts + 1),
                    grid: openlab_core::CartGrid::default(),
                });
                view.win.show_list_when_made = Some(id);
            }
            let open = controls::Button::new(strings::OPEN_IN_WINDOW).size(Size::Mini);
            let width = open.fitting(ui).x;
            ui.add_space((ui.available_width() - width).max(0.0));
            if open.show(ui).clicked() {
                let list = view.win.list;
                view.win.open_list_window(list);
            }
        });
    });
}

fn rows(ui: &mut Ui, view: &mut View<'_>, table: Rect, editable: bool) {
    let look = view.look;
    let lines = lines(&view.doc.store, &view.win.sidebar_open);
    let shown = view.win.list;
    // The one selected cue, if it is shown in the tree, is the row picked; else the list the
    // window shows.
    let one = view.win.selection.one();
    let picked = lines
        .iter()
        .position(|l| matches!(l, Line::Cue { list, cue, .. } if *list == shown && one == Some(*cue)))
        .or_else(|| {
            let lists = &view.doc.store.workspace().cue_lists;
            let shows = |l: &Line| matches!(l, Line::List(i) if lists.get(*i).is_some_and(|l| l.id == shown));
            lines.iter().position(shows)
        });
    // Another row picked comes into view: a list just made may be below those shown.
    let now = picked
        .and_then(|i| lines.get(i))
        .map(|l| line_key(&view.doc.store, *l));
    let moved = std::mem::replace(&mut view.win.sidebar_picked, now) != now;
    ScrollArea::vertical()
        .id_salt("sidebar-lists")
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            #[allow(clippy::cast_precision_loss)]
            let content = (lines.len() as f32 * ROW).max(viewport.height());
            let (whole, _) = ui.allocate_exact_size(vec2(table.width(), content), Sense::hover());
            // The bands run on below the last list, as a table's do.
            let mut y = whole.top();
            let mut at = 0usize;
            while y < whole.bottom() {
                let band = Rect::from_min_size(pos2(whole.left(), y), vec2(whole.width(), ROW));
                if !at.is_multiple_of(2) {
                    ui.painter().rect_filled(band, 0.0, look.row_alt);
                }
                y += ROW;
                at += 1;
            }
            for (i, line) in lines.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let rect = Rect::from_min_size(
                    pos2(whole.left(), whole.top() + i as f32 * ROW),
                    vec2(whole.width(), ROW),
                );
                let picked = picked == Some(i);
                if picked && moved {
                    ui.scroll_to_rect(rect, None);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                row(ui, view, *line, rect, picked, editable);
            }
            if editable {
                reorder(ui, view, &lines, whole, table);
            }
        });
}

/// The place among the lists nearest `y` points below the first row: how many lists stand above
/// it, and its row. A list goes with the cues shown under it, so no place is between those.
#[allow(clippy::cast_precision_loss)]
fn place(lines: &[Line], y: f32) -> (usize, usize) {
    let tops = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l, Line::List(_)))
        .map(|(row, _)| row)
        .chain([lines.len()]);
    let away = |row: usize| (y - row as f32 * ROW).abs();
    tops.enumerate()
        .min_by(|(_, a), (_, b)| away(*a).total_cmp(&away(*b)))
        .unwrap_or((0, 0))
}

/// The index the list at `from` has once put at the place `gap` lists down; `None` where it
/// stands already.
fn moved_to(from: usize, gap: usize) -> Option<usize> {
    let to = if gap > from { gap - 1 } else { gap };
    (to != from).then_some(to)
}

/// A list carried over the lists: a line shows the place it would go to, and let go there it
/// moves. Where the nearest place is out of view no line can show it, and nothing is moved.
fn reorder(ui: &mut Ui, view: &mut View<'_>, lines: &[Line], whole: Rect, table: Rect) {
    let Some(Cargo::List(id)) = view.win.new_drag else {
        return;
    };
    cue_list::scroll_while_dragging(ui, view, table);
    // This is drawn before the list, which ends the drag with the same keys and buttons.
    let (released, escape) = ui.input(|i| {
        (
            i.pointer.button_released(PointerButton::Primary),
            i.key_pressed(egui::Key::Escape),
        )
    });
    let shown = ui.clip_rect().intersect(table);
    let lists = &view.doc.store.workspace().cue_lists;
    // Another person can take the list away while it is carried.
    let from = lists.iter().position(|l| l.id == id);
    let at = carry::drag_at(ui, view.win).filter(|p| shown.contains(*p));
    let (Some(from), Some(at), false) = (from, at, escape) else {
        return;
    };
    let (gap, row) = place(lines, at.y - whole.top());
    #[allow(clippy::cast_precision_loss)]
    let y = whole.top() + row as f32 * ROW;
    if !shown.y_range().expand(0.5).contains(y) {
        return;
    }
    if released {
        if let Some(index) = moved_to(from, gap) {
            view.edit(Command::MoveCueList { id, index });
        }
        return;
    }
    // In the room round the lists too, or the line at either end would be cut.
    let mut painter = ui.painter().clone();
    painter.set_clip_rect(shown.expand2(vec2(0.0, 4.0)));
    let y = y.clamp(shown.top(), shown.bottom());
    cue_list::insertion_line(&painter, pos2(shown.left() + 2.0, y), &view.look);
}

fn row(ui: &mut Ui, view: &mut View<'_>, line: Line, rect: Rect, picked: bool, editable: bool) {
    let look = view.look;
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with(("list-row", line_key(&view.doc.store, line))),
        // A list can be dragged onto a cue's Target cell, or up and down among the lists.
        match line {
            Line::List(_) => Sense::click_and_drag(),
            Line::Cue { .. } => Sense::click(),
        },
    );
    if picked {
        ui.painter().rect_filled(rect, 0.0, look.selection_behind);
    }
    let cell = rect.left() + CELL;
    let font = FontId::proportional(13.0);
    let text_at = |depth: u16| cell + STATUS + f32::from(depth) * INDENT + DISCLOSURE + NAME_GAP;
    match line {
        Line::List(i) => {
            let Some(list) = view.doc.store.workspace().cue_lists.get(i) else {
                return;
            };
            let (id, name, empty) = (list.id, list.name.clone(), list.cues.is_empty());
            let cart = list.is_cart();
            // One no trigger starts is drawn as a disarmed cue's row, and its tooltip says so.
            let armed = list.settings.armed;
            if !armed {
                let line = cue_list::disarmed_line(&look);
                cue_list::pattern(&ui.painter_at(rect), rect, line, false);
            }
            // GO is on this list and another is shown: the playhead's pointer stands here.
            let store = &view.doc.store;
            let go = id != view.win.list && store.go_from(view.win.list) == id;
            if go {
                let colour = cue_list::pointer_colour(look.dark);
                cue_list::pointer(ui.painter(), rect, colour, view.doc.link_down());
            }
            let open = view.win.sidebar_open.contains(&id);
            response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, picked, &name));
            // A cart's row carries the grid mark where a cue's row has its state.
            if cart {
                let mark = Rect::from_center_size(
                    pos2(cell + MARK_AT + MARK / 2.0, rect.center().y),
                    vec2(MARK, MARK),
                );
                icons::draw(
                    ui.painter(),
                    mark,
                    icons::Icon::Drawing("list-cart"),
                    look.text,
                );
            }
            let disclosure =
                Rect::from_min_size(pos2(cell + STATUS, rect.top()), vec2(DISCLOSURE, ROW));
            let mut on_disclosure = false;
            if !empty {
                chevron(ui, disclosure, open, look.dim);
                let said = strings::sidebar_open_list(&name);
                let mark = ui.interact(
                    disclosure,
                    ui.scope_id().with(("list-open", id.0)),
                    Sense::click(),
                );
                mark.widget_info(|| WidgetInfo::labeled(Role::Button, true, &said));
                if mark.clicked() {
                    on_disclosure = true;
                    if open {
                        view.win.sidebar_open.remove(&id);
                    } else {
                        view.win.sidebar_open.insert(id);
                    }
                }
            }
            let words = Rect::from_x_y_ranges(rect.left()..=(rect.right() - 4.0), rect.y_range());
            clipped(
                ui.painter(),
                words,
                text_at(0) - rect.left(),
                &name,
                &font,
                if armed {
                    look.text
                } else {
                    look.text.gamma_multiply(cue_list::DISARMED)
                },
            );
            if response.clicked() && !on_disclosure {
                view.win.show_list(id);
                view.win.inspect_list(id);
                view.win.go_to = Some(id);
            }
            if response.drag_started_by(PointerButton::Primary) && editable {
                view.win.new_drag = Some(Cargo::List(id));
            }
            // No menu comes up while something is carried: its right click does nothing.
            if view.win.new_drag.is_none() {
                response.context_menu(|ui| list_menu(ui, view, id, &name, editable));
            }
            let says = [
                go.then(|| strings::go_elsewhere(&name)),
                (!armed).then(|| strings::sidebar_disarmed(&name)),
            ];
            let says: Vec<String> = says.into_iter().flatten().collect();
            if !says.is_empty() {
                response.on_hover_text(says.join("\n"));
            }
        }
        Line::Cue { cue, depth, .. } => {
            let store = &view.doc.store;
            let Some(c) = store.cue(cue) else {
                return;
            };
            let shown = cues::name(store, c);
            let (label, colour) = if shown.is_empty() {
                (strings::kind(c.kind.type_name()).to_owned(), look.dim)
            } else {
                (shown.into_owned(), look.text)
            };
            let words = match c.number.as_deref().filter(|n| !n.is_empty()) {
                Some(number) => format!("{number}  {label}"),
                None => label,
            };
            let title = cues::title(store, c);
            response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, picked, &title));
            if let Some((icon, tint)) = cue_mark(store, cue, &look) {
                let mark = Rect::from_center_size(
                    pos2(cell + MARK_AT + MARK / 2.0, rect.center().y),
                    vec2(MARK, MARK),
                );
                icons::draw(ui.painter(), mark, icon, tint);
            }
            let room = Rect::from_x_y_ranges(rect.left()..=(rect.right() - 4.0), rect.y_range());
            clipped(
                ui.painter(),
                room,
                text_at(depth) - rect.left(),
                &words,
                &font,
                colour,
            );
            if response.clicked() {
                view.win.leave_list();
                view.out.push(Do::ChooseCue(cue));
            }
        }
    }
}

/// What a row is known by between frames: its list or cue, never its place.
fn line_key(store: &Store, line: Line) -> (u128, u128) {
    match line {
        Line::List(i) => {
            let list = store.workspace().cue_lists.get(i);
            (0, list.map_or(0, |l| l.id.0.as_u128()))
        }
        Line::Cue { cue, .. } => (1, cue.0.as_u128()),
    }
}

/// A list's disclosure mark: a chevron pointing down while it is open, right while closed.
fn chevron(ui: &Ui, rect: Rect, open: bool, colour: Color32) {
    let c = rect.center();
    let points = if open {
        vec![
            pos2(c.x - 4.0, c.y - 2.0),
            pos2(c.x, c.y + 2.0),
            pos2(c.x + 4.0, c.y - 2.0),
        ]
    } else {
        vec![
            pos2(c.x - 2.0, c.y - 4.0),
            pos2(c.x + 2.0, c.y),
            pos2(c.x - 2.0, c.y + 4.0),
        ]
    };
    ui.painter()
        .add(Shape::line(points, Stroke::new(1.5, colour)));
}

/// Whether `list` may be deleted: a cart always, a cue list while another cue list stays (the
/// engine keeps one list that is not a cart).
pub fn can_remove(store: &Store, list: CueListId) -> bool {
    let lists = &store.workspace().cue_lists;
    lists.iter().any(|l| l.id == list && l.is_cart())
        || lists.iter().any(|l| !l.is_cart() && l.id != list)
}

/// A list's or cart's menu, as the Mac's: its name, Rename under Edit (its flag, colour and arming
/// are the inspector's), its window, the clipboard, Delete, and its warnings counted.
fn list_menu(ui: &mut Ui, view: &mut View<'_>, list: CueListId, name: &str, editable: bool) {
    let store = &view.doc.store;
    let removable = editable && can_remove(store, list);
    let inside = store.index().list_order(list);
    let count = inside.len();
    let warnings = crate::ui::warnings::rows(store)
        .iter()
        .filter(|row| row.cue.is_some_and(|cue| inside.contains(&cue)))
        .count();
    controls::menu_rows(ui);
    let item = |ui: &mut Ui, title: &str, on: bool| {
        let clicked = ui.add_enabled(on, egui::Button::new(title)).clicked();
        if clicked {
            ui.close();
        }
        clicked
    };
    item(ui, name, false);
    controls::submenu(ui, strings::ROW_EDIT, |ui| {
        controls::menu_rows(ui);
        if item(ui, strings::RENAME, editable) {
            ask(view, Kind::RenameList { list }, name.to_owned());
        }
    });
    if item(ui, strings::OPEN_IN_WINDOW, true) {
        view.win.open_list_window(list);
    }
    controls::menu_separator(ui);
    let cut = item(ui, strings::action(Action::Cut), removable && count > 0);
    if item(ui, strings::action(Action::Copy), count > 0) {
        view.out.push(Do::CopyList(list));
    }
    if item(
        ui,
        strings::action(Action::Paste),
        view.copied.is_some() && editable,
    ) {
        view.out.push(Do::PasteIntoList(list));
    }
    // A list has no cue properties of its own to paste onto.
    item(ui, strings::action(Action::PasteProperties), false);
    if item(ui, strings::DELETE_LIST, removable) || cut {
        let last = view.doc.shares_editing();
        let kind = Kind::DeleteList {
            list,
            name: name.to_owned(),
            cues: count,
            last,
            cut,
        };
        ask(view, kind, String::new());
    }
    controls::menu_separator(ui);
    if item(ui, &strings::list_warnings(warnings), true) {
        view.act(Action::Warnings);
    }
}

fn ask(view: &mut View<'_>, kind: Kind, text: String) {
    view.out.push(Do::Question(Question::with(kind, text)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows: a list, an open one with three cues, a list.
    #[test]
    fn a_place_is_between_lists_never_between_an_open_ones_cues() {
        let cue = |n| Line::Cue {
            list: CueListId(uuid::Uuid::from_u128(1)),
            cue: CueId(uuid::Uuid::from_u128(n)),
            depth: 1,
        };
        let lines = [
            Line::List(0),
            Line::List(1),
            cue(1),
            cue(2),
            cue(3),
            Line::List(2),
        ];
        let at = |row: f32| place(&lines, row * ROW);
        assert_eq!(at(-3.0), (0, 0));
        assert_eq!(at(0.4), (0, 0));
        assert_eq!(at(0.6), (1, 1));
        assert_eq!(at(2.9), (1, 1), "above the middle of the open list");
        assert_eq!(at(3.1), (2, 5), "below it");
        assert_eq!(at(5.4), (2, 5));
        assert_eq!(at(40.0), (3, 6));
        assert_eq!(moved_to(1, 1), None);
        assert_eq!(moved_to(1, 2), None);
        assert_eq!(moved_to(0, 3), Some(2));
        assert_eq!(moved_to(2, 0), Some(0));
    }
}
