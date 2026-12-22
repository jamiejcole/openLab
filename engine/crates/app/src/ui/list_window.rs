// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue list in a window of its own, as the macOS app's: the list with its own selection and
//! scroll place, no toolbar and no inspector, and a footer that picks which list it shows (and
//! says so while the workspace is in Show Mode). GO, edits and Show Mode are the workspace's; it
//! closes with its workspace window.

use eframe::egui::{self, Context, FontId, Panel, Rect, Ui, UiBuilder, vec2};
use openlab_core::protocol::TransportAction;
use openlab_core::{ContinueMode, CueId, CueListId, CueProperty};

use super::controls::{self, Size};
use super::cue_list;
use super::keys;
use super::tool_window::{self, Tool, Which};
use super::window::{CellEdit, Do, View, Window};
use crate::rows::{Rows, Selection};
use crate::{cues, strings};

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
    scroll_to: Option<CueId>,
    scrolled: f32,
    list_room: Option<f32>,
    rows_fit: bool,
    elapsed: [bool; 3],
    chosen_tile: Option<openlab_core::CartPosition>,
    tile_under: Option<openlab_core::CartPosition>,
    tile_held: Option<CueId>,
    /// The list's playhead as last seen here: the selection follows only a change of it, so the
    /// window opens on the selection it starts with.
    seen_head: Option<Option<CueId>>,
    /// A playhead move this window asked for, and when: until the engine shows it (or a second
    /// passes) the selection does not follow an earlier move, which would undo the choice.
    asked: Option<(CueId, f64)>,
    /// Cues a command from this window is making: they are selected here once they exist.
    pub select_when_made: Vec<CueId>,
}

/// How long a playhead move asked for holds the following back at most.
const ASKED_FOR: f64 = 1.0;

impl ListWindow {
    pub fn new(id: u64, list: CueListId) -> Self {
        Self {
            id,
            list,
            rows: Rows::default(),
            selection: Selection::default(),
            editing: None,
            drag: None,
            scroll_to: None,
            scrolled: 0.0,
            list_room: None,
            rows_fit: false,
            // As the workspace window's, the time columns start counting up.
            elapsed: [true; 3],
            chosen_tile: None,
            tile_under: None,
            tile_held: None,
            seen_head: None,
            asked: None,
            select_when_made: Vec::new(),
        }
    }

    /// Trades what the list keeps with the workspace window's, so the list is drawn by the same
    /// code; done again, it trades them back.
    pub(super) fn trade(&mut self, win: &mut Window) {
        std::mem::swap(&mut self.list, &mut win.list);
        std::mem::swap(&mut self.rows, &mut win.rows);
        std::mem::swap(&mut self.selection, &mut win.selection);
        std::mem::swap(&mut self.editing, &mut win.editing);
        std::mem::swap(&mut self.drag, &mut win.drag);
        std::mem::swap(&mut self.scroll_to, &mut win.scroll_to);
        std::mem::swap(&mut self.scrolled, &mut win.scrolled);
        std::mem::swap(&mut self.list_room, &mut win.list_room);
        std::mem::swap(&mut self.rows_fit, &mut win.rows_fit);
        std::mem::swap(&mut self.elapsed, &mut win.elapsed);
        std::mem::swap(&mut self.chosen_tile, &mut win.chosen_tile);
        std::mem::swap(&mut self.tile_under, &mut win.tile_under);
        std::mem::swap(&mut self.tile_held, &mut win.tile_held);
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    fn select_made(&mut self, store: &crate::store::Store) {
        if !self.select_when_made.is_empty()
            && self
                .select_when_made
                .iter()
                .all(|id| store.cue(*id).is_some())
        {
            let made = std::mem::take(&mut self.select_when_made);
            for id in &made {
                self.rows.reveal(store, *id);
            }
            self.rows.update(store, self.list);
            self.selection.set_all(&made);
            self.scroll_to = made.last().copied();
        }
    }

    /// With the playhead locked to the selection, the selection goes where the list's playhead
    /// moves (a GO, another window's choice), as the workspace window's does; not while a cell is
    /// edited or this window's own move is on its way.
    fn follow(&mut self, store: &crate::store::Store, now: f64) {
        let head = store.playhead(self.list);
        if self
            .asked
            .is_some_and(|(cue, at)| head == Some(cue) || now - at > ASKED_FOR)
        {
            self.asked = None;
        }
        let Some(seen) = self.seen_head else {
            self.seen_head = Some(head);
            return;
        };
        if head == seen || self.asked.is_some() || self.editing.is_some() {
            return;
        }
        self.seen_head = Some(head);
        if !store.workspace().settings.lock_playhead {
            return;
        }
        if let Some(cue) = head {
            if !self.selection.contains(cue) {
                self.selection.set(cue);
            }
            self.rows.reveal(store, cue);
            self.rows.update(store, self.list);
            self.scroll_to = Some(cue);
        }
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
    all.retain(|w| view.doc.store.list(w.list).is_some());
    for lw in &mut all {
        let mut open = true;
        let list = view.doc.store.list(lw.list).map_or("", |l| l.name.as_str());
        let title = strings::list_window_title(view.doc.name(), list, view.doc.show_mode());
        let which = Which::part(Tool::List, u128::from(lw.id));
        lw.rows.update(&view.doc.store, lw.list);
        lw.selection.keep_existing(&view.doc.store);
        lw.follow(&view.doc.store, view.now);
        lw.select_made(&view.doc.store);
        if lw
            .editing
            .as_ref()
            .is_some_and(|e| view.doc.store.cue(e.cue).is_none() || view.doc.show_mode())
        {
            lw.editing = None;
        }
        tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
            pressed_in |= contents(ui, view, lw);
        });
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
    let pressed = ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect());
    // A window of its own has its own input and takes its keys. Windows drawn inside the
    // workspace window share its input: the one last clicked has the keys.
    if pressed {
        view.win.keys_in = Some(lw.id);
    }
    let own = !ui.ctx().embed_viewports();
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
            lw.trade(view.win);
            view.win.in_list_window = true;
            cue_list::show(ui, view);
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
            Do::Choose => {
                let locked = view.doc.store.workspace().settings.lock_playhead;
                // A cart has no playhead: choosing a tile moves none.
                if let Some(lead) = lw.selection.lead()
                    && locked
                    && view.doc.store.workspace().has_playhead(lw.list)
                    && view.doc.store.playhead(lw.list) != Some(lead)
                {
                    lw.asked = Some((lead, view.now));
                    view.out
                        .push(Do::Transport(vec![TransportAction::SetPlayhead {
                            list: lw.list,
                            cue: Some(lead),
                        }]));
                }
            }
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
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.horizontal_centered(|ui| {
            let mut chosen = None;
            controls::popup(ui, shown, None, Size::Small, false, |ui| {
                for (id, name) in &lists {
                    if ui.selectable_label(*id == lw.list, name).clicked() {
                        chosen = Some(*id);
                    }
                }
            })
            .0
            .on_hover_text(strings::LIST_WINDOW_PICKER);
            if let Some(id) = chosen.filter(|id| *id != lw.list) {
                lw.list = id;
                lw.selection.clear();
                lw.editing = None;
                lw.scroll_to = None;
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
        ui.put(cell, egui::Label::new(words).selectable(false));
    }
}

/// The next continue mode a click on a cue's continue cell gives, in the order the Mac cycles.
pub fn next_continue(mode: ContinueMode) -> ContinueMode {
    match mode {
        ContinueMode::DoNotContinue => ContinueMode::AutoContinue,
        ContinueMode::AutoContinue => ContinueMode::AutoFollow,
        ContinueMode::AutoFollow => ContinueMode::DoNotContinue,
    }
}

/// A click on a cue's continue cell in a list window: that cue's mode moves on.
pub fn cycle_continue(view: &mut View<'_>, cue: CueId) {
    if let Some(c) = view.doc.store.cue(cue) {
        let value = next_continue(c.continue_mode);
        view.edit(cues::set(cue, CueProperty::ContinueMode { value }));
    }
}
