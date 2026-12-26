// SPDX-License-Identifier: GPL-3.0-or-later

//! The one highlighted row of the open menus, as AppKit's: the pointer takes it by moving onto a
//! menu, an arrow key takes it from the row the pointer had, and a pointer resting still does not
//! take it back. Return, Space and a click run that row alone.
//!
//! egui knows two, the hovered row and the one with the keys. Here the keys go to the pointer's row
//! as a key is pressed, before any widget sees it, and are taken from a row the pointer has left.
//! Until then what had the keys before the menu opened keeps them.

use std::collections::HashMap;

use eframe::egui::{Context, Event, Id, Key, Order, Plugin, Pos2, Ui, ViewportId};

#[derive(Default)]
struct MenuRows {
    windows: HashMap<ViewportId, Rows>,
}

#[derive(Default)]
struct Rows {
    /// The rows that can be chosen, as drawn in the last pass and so far in this one.
    shown: Vec<Id>,
    drawn: Vec<Id>,
    /// The keys moved the highlight last, not the pointer.
    by_keys: bool,
    /// The row under the pointer.
    pointed: Option<Id>,
    /// Where the pointer was.
    at: Option<Pos2>,
}

/// Puts the rule on the app's context; once is enough, more does nothing.
pub fn install(ctx: &Context) {
    if ctx.plugin_opt::<MenuRows>().is_none() {
        ctx.add_plugin(MenuRows::default());
    }
}

/// Whether the row about to be drawn, one that can be chosen, is the highlighted one.
pub fn is_lit(ctx: &Context, row: Id) -> bool {
    let Some(rows) = ctx.plugin_opt::<MenuRows>() else {
        return false;
    };
    let mut rows = rows.lock();
    let rows = rows.windows.entry(ctx.viewport_id()).or_default();
    rows.drawn.push(row);
    if rows.by_keys {
        ctx.memory(|m| m.has_focus(row))
    } else {
        rows.pointed == Some(row)
    }
}

/// Whether the keys have the highlight: what is under the pointer then opens no submenu.
pub fn is_by_keys(ctx: &Context) -> bool {
    let rows = ctx.plugin_opt::<MenuRows>();
    rows.is_some_and(|r| {
        let rows = r.lock();
        rows.windows
            .get(&ctx.viewport_id())
            .is_some_and(|w| w.by_keys)
    })
}

impl Plugin for MenuRows {
    fn debug_name(&self) -> &'static str {
        "menu rows"
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let rows = self.windows.entry(ctx.viewport_id()).or_default();
        rows.shown = std::mem::take(&mut rows.drawn);
        let (mut pressed, mut arrow, mut chosen) = (false, false, false);
        let at = ctx.input(|i| {
            for event in &i.events {
                match event {
                    Event::PointerButton { .. } => pressed = true,
                    Event::Key {
                        key, pressed: true, ..
                    } => match key {
                        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => {
                            arrow = true;
                        }
                        Key::Enter | Key::Space => chosen = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
            i.pointer.latest_pos()
        });
        let moved = at != rows.at;
        rows.at = at;
        if rows.shown.is_empty() {
            // What opens a menu has its highlight first.
            if pressed {
                rows.by_keys = false;
            } else if arrow || chosen {
                rows.by_keys = true;
            }
            rows.pointed = None;
            return;
        }
        let over = at.and_then(|at| ctx.layer_id_at(at));
        if (moved || pressed) && over.is_some_and(|l| l.order == Order::Foreground) {
            rows.by_keys = false;
        }
        rows.pointed = ctx
            .viewport(|v| v.hits.click.as_ref().map(|w| w.id))
            .filter(|id| rows.shown.contains(id));
        // A menu over text being typed takes no keys: they stay the field's.
        if rows.by_keys || ctx.text_edit_focused() {
            return;
        }
        let focused = ctx.memory(|m| m.focused());
        if let Some(row) = rows.pointed.filter(|_| arrow || chosen) {
            ctx.memory_mut(|m| m.request_focus(row));
        } else if let Some(left) = focused.filter(|id| rows.shown.contains(id)) {
            ctx.memory_mut(|m| m.surrender_focus(left));
        }
        rows.by_keys = arrow;
    }
}
