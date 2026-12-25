// SPDX-License-Identifier: GPL-3.0-or-later

//! The Toolbox: a column of the cue types beside the cue list, in the workspace's order, each with
//! its number key. A double-click adds a cue of that type after the selection; dragging a row
//! up or down changes the order, which the workspace keeps. Hidden by default and in Show Mode.

use eframe::egui::{
    self, Align2, FontId, Id, Rect, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{Command, WorkspaceSetting};

use super::actions::{self, Action};
use super::carry::Cargo;
use super::icons::{self, Icon};
use super::window::{Do, View};
use crate::strings;

/// The column's width, its rows' height and the line between rows.
pub const WIDTH: f32 = 164.0;
pub const ROW: f32 = 24.0;
const BETWEEN: f32 = 1.0;
/// The room over the first row and under the last, and at each side of a row: its cell's, and the
/// picked row's box's.
const PAD: f32 = 10.0;
const SIDE: f32 = 16.0;
const BOX_SIDE: f32 = 10.0;
/// The picture's place and size, the room after it, and the key's room at the right.
const ICON_X: f32 = 6.0;
const ICON: f32 = 16.0;
const NAME_GAP: f32 = 8.0;
const KEY_RIGHT: f32 = 6.0;

/// The row picked with a click, and the row being dragged.
#[derive(Clone, Copy, Debug, Default)]
struct State {
    picked: Option<usize>,
    dragging: Option<usize>,
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let whole = ui.max_rect();
    // The line at its right edge, between it and the list.
    ui.painter().vline(
        whole.right() - 0.5,
        whole.y_range(),
        Stroke::new(1.0, look.line),
    );
    let kinds = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    let id = Id::unique(("toolbox", view.doc.key));
    let mut state: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let inner = Rect::from_min_max(whole.min, pos2(whole.right() - 1.0, whole.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    ScrollArea::vertical()
        .id_salt(("toolbox-scroll", view.doc.key))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            rows(ui, view, &kinds, &mut state);
        });
    ui.data_mut(|d| d.insert_temp(id, state));
    ui.advance_cursor_after_rect(whole);
}

fn rows(ui: &mut Ui, view: &mut View<'_>, kinds: &[&'static str], state: &mut State) {
    let look = view.look;
    let width = ui.available_width();
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(PAD);
    let top = ui.cursor().top();
    let mut released = None;
    for (row, kind) in kinds.iter().enumerate() {
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, ROW + BETWEEN), Sense::click_and_drag());
        let cell = Rect::from_min_size(rect.min + vec2(SIDE, 0.0), vec2(width - 2.0 * SIDE, ROW));
        let name = strings::kind(kind);
        response.widget_info(|| {
            WidgetInfo::selected(Role::Button, true, state.picked == Some(row), name)
        });
        let painter = ui.painter_at(rect);
        // The keys stay with the cue list, so a picked row is drawn as a list without focus.
        let picked = state.picked == Some(row);
        if picked {
            let picked = cell.expand2(vec2(SIDE - BOX_SIDE, 0.0));
            painter.rect_filled(picked, 5.0, look.selection_behind);
        }
        let icon = Rect::from_min_size(
            pos2(cell.left() + ICON_X, cell.center().y - ICON / 2.0),
            vec2(ICON, ICON),
        );
        icons::draw(&painter, icon, Icon::Kind(kind), look.text);
        let keys = actions::chord_text(Action::Add(kind), kinds);
        let mut name_right = cell.right() - KEY_RIGHT;
        if !keys.is_empty() {
            let galley = painter.layout_no_wrap(keys.clone(), FontId::proportional(11.0), look.dim);
            let at = pos2(cell.right() - KEY_RIGHT, cell.center().y);
            painter.galley(
                Align2::RIGHT_CENTER.anchor_size(at, galley.size()).min,
                galley.clone(),
                look.dim,
            );
            name_right -= galley.size().x + 4.0;
        }
        let name_cell = Rect::from_min_max(
            pos2(icon.right() + NAME_GAP, cell.top()),
            pos2(name_right, cell.bottom()),
        );
        super::cue_list::clipped(
            &painter,
            name_cell,
            0.0,
            name,
            &FontId::proportional(13.0),
            look.text,
        );
        if response.clicked() || response.drag_started() {
            state.picked = Some(row);
        }
        if response.double_clicked() && !view.doc.edit_locked() {
            view.act(Action::Add(kind));
        }
        if response.drag_started() {
            state.dragging = Some(row);
            // Carried out of the Toolbox it makes a cue where it is let go.
            if !view.doc.edit_locked() {
                view.win.new_drag = Some(Cargo::Kind(kind));
            }
        }
        if response.drag_stopped() {
            released = state.dragging.take();
        }
        let tip = if keys.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({keys})")
        };
        let _ = response.on_hover_text(tip);
    }
    ui.add_space(PAD);
    // While a row is dragged, a line shows where it goes; on release it moves there.
    // Only over the Toolbox: let go elsewhere, its order stays.
    let pointer = ui.ctx().pointer_interact_pos();
    let column = ui.clip_rect();
    let target = pointer
        .filter(|p| column.x_range().contains(p.x) && column.y_range().contains(p.y))
        .map(|p| drop_row(p.y - top, kinds.len()));
    if let (Some(_), Some(target)) = (state.dragging, target) {
        let y = top + target as f32 * (ROW + BETWEEN);
        ui.painter()
            .hline(ui.max_rect().x_range(), y, Stroke::new(2.0, look.accent));
    }
    if let (Some(from), Some(target)) = (released, target)
        && let Some(order) = moving(kinds, from, target)
    {
        state.picked = order
            .iter()
            .position(|k| Some(*k) == kinds.get(from).copied());
        let value = stored(&order);
        let setting = WorkspaceSetting::ToolboxOrder { value };
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    }
}

/// The gap between rows nearest `y` below the first row's top: 0 is above the first row.
fn drop_row(y: f32, rows: usize) -> usize {
    let at = (y / (ROW + BETWEEN)).round();
    if at <= 0.0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let at = at as usize;
        at.min(rows)
    }
}

/// The order with the row at `from` moved above the row at `target` (`target` may be the end);
/// `None` when nothing moves.
pub fn moving(kinds: &[&'static str], from: usize, target: usize) -> Option<Vec<&'static str>> {
    if from >= kinds.len() || target > kinds.len() {
        return None;
    }
    let mut out = kinds.to_vec();
    let kind = out.remove(from);
    let to = if target > from { target - 1 } else { target };
    out.insert(to, kind);
    (out != kinds).then_some(out)
}

/// What the workspace keeps for an order: nothing for the default one.
pub fn stored(order: &[&'static str]) -> Vec<String> {
    if order == actions::toolbox(&[]).as_slice() {
        Vec::new()
    } else {
        order.iter().map(|k| (*k).to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_moves_above_the_row_it_is_dropped_on() {
        let kinds = actions::toolbox(&[]);
        let order = moving(&kinds, 1, 0).unwrap();
        assert_eq!(order[..2], ["audio", "group"]);
        let order = moving(&kinds, 0, kinds.len()).unwrap();
        assert_eq!(order.last(), Some(&"group"));
        assert!(moving(&kinds, 0, 0).is_none());
        assert!(moving(&kinds, 0, 1).is_none());
        assert!(moving(&kinds, 99, 0).is_none());
        assert!(moving(&kinds, 0, 99).is_none());
    }

    #[test]
    fn the_default_order_is_kept_as_nothing() {
        let kinds = actions::toolbox(&[]);
        assert!(stored(&kinds).is_empty());
        let moved = moving(&kinds, 1, 0).unwrap();
        assert_eq!(stored(&moved)[0], "audio");
        let back = moving(&moved, 1, 0).unwrap();
        assert!(stored(&back).is_empty());
    }

    #[test]
    fn a_drop_lands_in_the_nearest_gap() {
        assert_eq!(drop_row(-40.0, 5), 0);
        assert_eq!(drop_row(10.0, 5), 0);
        assert_eq!(drop_row(20.0, 5), 1);
        assert_eq!(drop_row(1000.0, 5), 5);
    }
}
