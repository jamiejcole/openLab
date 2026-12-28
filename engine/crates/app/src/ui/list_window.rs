// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue list in a window of its own, as the macOS app's: the list with its own selection and
//! scroll place, no toolbar and no inspector, and a footer that picks which list it shows (and
//! says so while the workspace is in Show Mode). GO, edits and Show Mode are the workspace's; it
//! closes with its workspace window.

use eframe::egui::{self, Context, FontId, Panel, Rect, Ui, UiBuilder, vec2};
use openlab_core::{CueId, CueListId};

use super::awaited::Awaited;
use super::carry;
use super::controls::{self, Size};
use super::cue_list;
use super::keys;
use super::tool_window::{self, Tool, Which};
use super::window::{CellEdit, Do, HeadSeen, View, Window};
use crate::rows::{Rows, Selection};
use crate::store::Store;
use crate::strings;

/// The footer's height.
pub const FOOTER: f32 = 28.0;

/// One list window: the list it shows and what the list keeps per window.
#[derive(Debug)]
pub struct ListWindow {
    /// Which window it is: a list can be open in several.
    pub id: u64,
    pub list: CueListId,
    rows: Rows,
    selection: Selection,
    editing: Option<CellEdit>,
    drag: Option<Vec<CueId>>,
    new_drag: Option<carry::Cargo>,
    scroll_to: Option<CueId>,
    scrolled: f32,
    list_room: Option<f32>,
    rows_fit: bool,
    elapsed: [bool; 3],
    chosen_tile: Option<openlab_core::CartPosition>,
    tile_under: Option<openlab_core::CartPosition>,
    tile_held: Option<CueId>,
    /// Cues asked for in this window: they are selected here once they are made.
    awaited: Awaited,
    /// The list's playhead was looked at: the window opens, and shows another list, on its cue,
    /// and from then the selection follows only a change of it.
    placed: bool,
    /// Files dropped on the window so far, as [`Window`]'s.
    dropped: Vec<std::path::PathBuf>,
    /// It is asked for again: it comes to the front when next drawn.
    pub(super) front: bool,
    /// The list's playhead as last seen here.
    followed: HeadSeen,
    /// The playhead's cue was removed while it was selected, as [`Window`]'s.
    head_removed: bool,
}

impl ListWindow {
    pub fn new(id: u64, list: CueListId) -> Self {
        Self {
            id,
            list,
            rows: Rows::default(),
            selection: Selection::default(),
            editing: None,
            drag: None,
            new_drag: None,
            scroll_to: None,
            scrolled: 0.0,
            list_room: None,
            rows_fit: false,
            // As the workspace window's, the time columns start counting up.
            elapsed: [true; 3],
            chosen_tile: None,
            tile_under: None,
            tile_held: None,
            awaited: Awaited::default(),
            placed: false,
            dropped: Vec::new(),
            front: false,
            followed: HeadSeen::default(),
            head_removed: false,
        }
    }

    pub(super) fn editing(&self) -> Option<&CellEdit> {
        self.editing.as_ref()
    }

    /// The cell being typed in here, taken for what must have it now.
    pub(super) fn take_editing(&mut self) -> Option<CellEdit> {
        self.editing.take()
    }

    /// Trades what the list keeps with the workspace window's, so the list is drawn by the same
    /// code; done again, it trades them back.
    pub(super) fn trade(&mut self, win: &mut Window) {
        std::mem::swap(&mut self.list, &mut win.list);
        std::mem::swap(&mut self.rows, &mut win.rows);
        std::mem::swap(&mut self.selection, &mut win.selection);
        std::mem::swap(&mut self.editing, &mut win.editing);
        std::mem::swap(&mut self.drag, &mut win.drag);
        std::mem::swap(&mut self.new_drag, &mut win.new_drag);
        std::mem::swap(&mut self.scroll_to, &mut win.scroll_to);
        std::mem::swap(&mut self.scrolled, &mut win.scrolled);
        std::mem::swap(&mut self.list_room, &mut win.list_room);
        std::mem::swap(&mut self.rows_fit, &mut win.rows_fit);
        std::mem::swap(&mut self.elapsed, &mut win.elapsed);
        std::mem::swap(&mut self.chosen_tile, &mut win.chosen_tile);
        std::mem::swap(&mut self.tile_under, &mut win.tile_under);
        std::mem::swap(&mut self.tile_held, &mut win.tile_held);
        std::mem::swap(&mut self.awaited, &mut win.awaited);
        std::mem::swap(&mut self.placed, &mut win.placed);
        std::mem::swap(&mut self.followed, &mut win.followed);
        std::mem::swap(&mut self.head_removed, &mut win.head_removed);
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Selects the cues asked for here once they are made. True when it did: the list's playhead
    /// goes with them.
    fn select_made(&mut self, store: &Store, busy: bool) -> bool {
        let came = (self.awaited).arrived(store, self.list, &self.selection, busy);
        if came.is_empty() {
            return false;
        }
        for id in &came {
            self.rows.reveal(store, *id);
        }
        self.rows.update(store, self.list);
        self.selection.set_all(&came);
        self.scroll_to = came.last().copied();
        true
    }

    /// Forgets chosen cues that are gone, and notes when the playhead's was among them.
    fn keep_existing(&mut self, store: &Store, asked: Option<CueId>) {
        let heads = [store.playhead(self.list), self.followed.cue, asked];
        if let Some(head) = super::window::removed_head(store, &self.selection, heads) {
            self.head_removed = true;
            self.followed.removed(head);
        }
        self.selection.keep_existing(store);
    }

    /// With the playhead locked to the selection, the selection goes where the list's playhead
    /// moves (a GO, another window's choice), as the workspace window's does; not while a cell is
    /// edited or a move of it is on its way (`asked`), nor past an undone add.
    fn follow(&mut self, store: &Store, head: HeadSeen, asked: bool, locked: bool) {
        if !self.placed {
            self.placed = true;
            self.head_removed = false;
            self.followed = head;
            if let Some(cue) = head.cue.filter(|_| self.selection.is_empty()) {
                self.select_head(store, cue);
            }
            return;
        }
        if !self.followed.is_left_for(head)
            || !self.head_removed && (asked || self.editing.is_some())
        {
            return;
        }
        self.followed = head;
        if std::mem::take(&mut self.head_removed) || !locked {
            return;
        }
        if let Some(cue) = head.cue {
            self.select_head(store, cue);
        }
    }

    fn select_head(&mut self, store: &Store, cue: CueId) {
        if !self.selection.contains(cue) {
            self.selection.set(cue);
        }
        self.rows.reveal(store, cue);
        self.rows.update(store, self.list);
        self.scroll_to = Some(cue);
    }
}

/// The system's window of the list window `id` of the workspace `key`.
pub(super) fn viewport(key: crate::client::DocKey, id: u64) -> egui::ViewportId {
    tool_window::viewport(key.0, Which::part(Tool::List, u128::from(id)))
}

/// Draws every list window of the workspace window, and forgets those closed and those whose
/// list is gone.
pub fn windows(ctx: &Context, view: &mut View<'_>) {
    let mut all = std::mem::take(&mut view.win.list_windows);
    let mut pressed_in = false;
    view.win.list_rects.clear();
    view.win.files_over = None;
    all.retain(|w| view.doc.store.list(w.list).is_some());
    for lw in &mut all {
        let mut open = true;
        let list = view.doc.store.list(lw.list).map_or("", |l| l.name.as_str());
        let title = strings::list_window_title(&view.doc.titled(), list, view.doc.show_mode());
        let which = Which::part(Tool::List, u128::from(lw.id));
        lw.rows.update(&view.doc.store, lw.list);
        lw.keep_existing(&view.doc.store, view.win.head_asked.get(&lw.list).copied());
        // Scrolled under a drag, the list would take its drop to another row.
        let dragging = lw.drag.is_some();
        let asked = view.win.playhead_asked.contains_key(&lw.list) || dragging;
        let head = view.win.head_now(&view.doc.store, lw.list);
        lw.follow(&view.doc.store, head, asked, view.doc.locks_playhead());
        if lw.select_made(&view.doc.store, view.win.app_busy || dragging) {
            view.out.push(Do::ChooseIn(lw.id));
        }
        if lw
            .editing
            .as_ref()
            .is_some_and(|e| view.doc.store.cue(e.cue).is_none() || view.doc.edit_locked())
        {
            lw.editing = None;
        }
        tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
            pressed_in |= contents(ui, view, lw);
        });
        if std::mem::take(&mut lw.front) {
            super::settings::to_front(ctx, view.win.key.0, which);
            view.win.keys_in = ctx.embed_viewports().then_some(lw.id);
            pressed_in = true;
        }
        if !open {
            lw.id = 0;
        }
    }
    all.retain(|w| w.id != 0);
    // A press anywhere else gives the keys back to the workspace window.
    let pressed = ctx.input(|i| i.pointer.any_pressed());
    if pressed && !pressed_in {
        view.win.keys_in = None;
    }
    if view
        .win
        .keys_in
        .is_some_and(|id| !all.iter().any(|w| w.id == id))
    {
        view.win.keys_in = None;
    }
    // Windows opened while these were drawn are kept too.
    all.append(&mut view.win.list_windows);
    view.win.list_windows = all;
}

/// Draws one list window. Whether a press went into it.
fn contents(ui: &mut Ui, view: &mut View<'_>, lw: &mut ListWindow) -> bool {
    let look = view.look;
    view.win.list_rects.extend(carry::screen_rect(ui.ctx()));
    let pressed = ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect());
    // A window of its own has its own input and takes its keys. Windows drawn inside the
    // workspace window share its input: the one last clicked has the keys.
    if pressed {
        view.win.keys_in = Some(lw.id);
    }
    let own = !ui.ctx().embed_viewports();
    if own {
        if let Some(files) = super::take_dropped(ui.ctx(), &mut lw.dropped, look) {
            view.out.push(Do::FilesIn(lw.id, files));
        }
    } else if ui.rect_contains_pointer(ui.max_rect()) {
        view.win.files_over = Some(lw.id);
    }
    if own || view.win.keys_in == Some(lw.id) {
        if own {
            view.win.tool_has_keys |= ui.input(|i| i.viewport().focused).unwrap_or(false);
        }
        let front = tool_window::Front::List {
            id: lw.id,
            typing: ui.ctx().text_edit_focused(),
        };
        let doing = tool_window::Doing {
            question: view.win.asking,
            ..tool_window::Doing::default()
        };
        let presses = if own {
            tool_window::keys_as(ui.ctx(), view.doc, front, doing)
        } else {
            front
                .place(doing)
                .map(|(place, _)| keys::take(ui.ctx(), Some(view.doc), place))
                .unwrap_or_default()
        };
        for press in presses {
            view.out.push(Do::PressIn(lw.id, press));
        }
    }
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    Panel::bottom(("list-window-footer", lw.id))
        .frame(egui::Frame::new().fill(look.window))
        .exact_size(FOOTER)
        .show_separator_line(false)
        .show(ui, |ui| footer(ui, view, lw));
    // A scope of its own, not a central panel: those share one name, so this list's rows would
    // take the workspace window's clicks.
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, look.row);
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(("list-window", lw.id))
            .max_rect(rect),
        |ui| {
            let before = view.out.len();
            // A type or a list carried here from the workspace window.
            let handed = carry::handed(ui, view.win);
            // Let go over list windows that lie on each other, one takes it: one cue is made.
            if handed.is_some_and(|(_, foreign)| foreign.released) {
                view.win.carried = None;
            }
            lw.trade(view.win);
            view.win.in_list_window = true;
            if let Some((what, foreign)) = handed {
                view.win.new_drag = Some(what);
                view.win.foreign = Some(foreign);
            }
            super::remote_strip::as_last_seen(ui, view, cue_list::show);
            if view.win.foreign.take().is_some() {
                view.win.new_drag = None;
            }
            view.win.in_list_window = false;
            lw.trade(view.win);
            settle(view, lw, before);
        },
    );
    pressed
}

/// What the list asked for that is about the workspace window's selection is made about this
/// window's: a choice moves this list's playhead where it follows the selection.
fn settle(view: &mut View<'_>, lw: &mut ListWindow, before: usize) {
    let asked: Vec<Do> = view.out.drain(before..).collect();
    for done in asked {
        match done {
            Do::AddAt { kind, at, tile } => view.out.push(Do::AddAtIn(lw.id, kind, at, tile)),
            Do::CopyAt(cues, at) => view.out.push(Do::CopyAtIn(lw.id, cues, at)),
            Do::Choose => view.out.push(Do::ChooseIn(lw.id)),
            // A command from the list's menu or keys is about this window's selection.
            Do::Act(action) => view.out.push(Do::ActIn(lw.id, action)),
            other => view.out.push(other),
        }
    }
}

/// The footer: a pop-up of the workspace's lists, and SHOW MODE while it is in it.
fn footer(ui: &mut Ui, view: &mut View<'_>, lw: &mut ListWindow) {
    let look = view.look;
    let rect = ui.max_rect();
    let lists: Vec<(CueListId, String)> = view
        .doc
        .store
        .workspace()
        .cue_lists
        .iter()
        .map(|l| (l.id, l.name.clone()))
        .collect();
    let shown = lists
        .iter()
        .find(|(id, _)| *id == lw.list)
        .map_or("", |(_, name)| name.as_str());
    let inner = rect.shrink2(vec2(8.0, 0.0));
    let mut free = inner;
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.horizontal_centered(|ui| {
            let mut chosen = None;
            let picker = controls::popup(ui, shown, None, Size::Small, false, |ui| {
                for (id, name) in &lists {
                    if controls::menu_choice(ui, *id == lw.list, name).clicked() {
                        chosen = Some(*id);
                    }
                }
            })
            .0
            .on_hover_text(strings::LIST_WINDOW_PICKER);
            free.min.x = picker.rect.right() + 12.0;
            if let Some(id) = chosen.filter(|id| *id != lw.list) {
                lw.list = id;
                lw.selection.clear();
                lw.editing = None;
                lw.scroll_to = None;
                lw.head_removed = false;
                lw.placed = false;
                view.win.go_to = Some(id);
            }
            if let Some(list) = view.doc.store.go_elsewhere(lw.list) {
                ui.add_space(8.0);
                let words = strings::go_elsewhere(list);
                let show_mode = if view.doc.show_mode() { 90.0 } else { 0.0 };
                let mut room = (ui.available_width() - show_mode).max(0.0);
                // What else the footer says has its share.
                let others = [
                    super::remote_strip::refusal(view).is_some(),
                    view.doc.store.always_audition(),
                ];
                for _ in others.into_iter().filter(|on| *on) {
                    room /= 2.0;
                }
                let mut job = egui::text::LayoutJob::simple_singleline(
                    words.clone(),
                    super::theme::semibold(11.0),
                    look.caution,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                let said = ui.add(egui::Label::new(job).selectable(false));
                free.min.x = said.rect.right() + 12.0;
                said.on_hover_text(list);
            }
        });
    });
    if view.doc.show_mode() {
        let words = egui::RichText::new(strings::LIST_WINDOW_SHOW_MODE)
            .font(FontId::proportional(11.0))
            .color(look.label);
        let galley = ui.painter().layout_no_wrap(
            strings::LIST_WINDOW_SHOW_MODE.to_owned(),
            FontId::proportional(11.0),
            look.label,
        );
        let cell = Rect::from_x_y_ranges(
            (inner.right() - galley.size().x)..=inner.right(),
            rect.y_range(),
        );
        free.max.x = cell.left() - 12.0;
        ui.put(cell, egui::Label::new(words).selectable(false));
    }
    // This window's GO key auditions too while always audition is on.
    if let Some(text) = super::footer::audition_text(&view.doc.store) {
        let font = super::theme::semibold(11.0);
        let width = (ui.painter())
            .layout_no_wrap(text.clone(), font.clone(), look.blue)
            .size()
            .x;
        // A refusal beside it keeps half the room.
        let room = if super::remote_strip::refusal(view).is_some() {
            free.width() / 2.0
        } else {
            free.width()
        };
        let left = free.right() - width.ceil().min(room.max(0.0));
        let cell = Rect::from_x_y_ranges(left..=free.right(), rect.y_range());
        free.max.x = (left - 12.0).max(free.left());
        let response = ui.allocate_rect(cell, egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
        super::cue_list::clipped(ui.painter(), cell, 0.0, &text, &font, look.blue);
    }
    super::remote_strip::foot(ui, view, free);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window::head_tests::{store, workspace};

    /// A list window's selected cue that goes while the playhead's move to it is still asked for
    /// was the head: its move on is not followed.
    #[test]
    fn a_cue_gone_while_the_playhead_was_asked_to_it_was_the_head() {
        let list = CueListId(uuid::Uuid::from_u128(2));
        let store = store(workspace(list));
        let gone = CueId(uuid::Uuid::from_u128(9));
        let mut window = ListWindow::new(1, list);
        window.selection.set(gone);
        window.keep_existing(&store, Some(gone));
        assert!(window.head_removed);
        assert_eq!(window.followed.cue, Some(gone));
        assert!(window.selection.in_order(&store).is_empty());
    }
}
