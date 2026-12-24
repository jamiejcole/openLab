// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue toolbar under the GO area, as the macOS app's: the cue types in six fixed groups of
//! joined buttons; a click adds a cue of that type after the selection.

use eframe::egui::{self, Align, Layout, PointerButton, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::actions::{self, Action};
use super::carry::{self, Cargo, Carried};
use super::controls::{self, Segment, Size};
use super::window::View;
use crate::strings;

/// The groups, left to right: the order is the Mac's, not the Toolbox's.
const GROUPS: [&[&str]; 6] = [
    &["group"],
    &["audio", "mic"],
    &["video", "text"],
    &["fade"],
    &["network", "midi", "timecode"],
    &[
        "start", "stop", "pause", "load", "reset", "devamp", "go_to", "target", "arm", "disarm",
        "wait", "memo",
    ],
];
/// A button's least width: narrower rows than the buttons need at it are cut at their edge.
const LEAST: f32 = 16.0;
/// The room at the row's ends (the GO area's, so the row runs from GO's left edge to the notes
/// field's right) and between groups: QLab's toolbar measured.
const END: f32 = 12.0;
const GAP: f32 = 14.0;

/// Each group's button width for a row `width` wide, as the macOS app's `CueToolbarView.fit`:
/// the buttons share the row alike, each group's edge on a whole point so the row ends at its
/// edge; where the row is too narrow, the least width, and the row is cut.
pub fn button_widths(width: f32) -> [f32; GROUPS.len()] {
    let buttons: usize = GROUPS.iter().map(|g| g.len()).sum();
    // Each group draws a one-point line between its buttons.
    let lines = |g: &[&str]| g.len().saturating_sub(1) as f32;
    let all_lines: f32 = GROUPS.iter().map(|g| lines(g)).sum();
    #[allow(clippy::cast_precision_loss)]
    let content = (width - 2.0 * END).floor() - GAP * (GROUPS.len() - 1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let common = ((content - all_lines) / buttons as f32).max(LEAST);
    let mut widths = [LEAST; GROUPS.len()];
    let (mut edge, mut placed) = (0.0_f32, 0.0_f32);
    for (w, group) in widths.iter_mut().zip(GROUPS) {
        #[allow(clippy::cast_precision_loss)]
        let n = group.len().max(1) as f32;
        edge += lines(group) + n * common;
        let whole = edge.round() - placed;
        placed += whole;
        *w = ((whole - lines(group)) / n).max(LEAST);
    }
    widths
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let whole = ui.max_rect();
    let widths = button_widths(whole.width());
    let kinds = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    let row = Rect::from_min_max(
        pos2(whole.left() + END, whole.top()),
        pos2(whole.right(), whole.bottom()),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(row)
            .layout(Layout::left_to_right(Align::Center)),
    );
    // Where even the least widths do not fit (a sidebar dragged wide), the last buttons are cut at
    // the row's edge rather than drawn over the sidebar.
    child.set_clip_rect(whole.intersect(ui.clip_rect()));
    child.spacing_mut().item_spacing.x = GAP;
    // A cart holds no Group cue: its button is off while one is shown.
    let cart = view
        .doc
        .store
        .list(view.win.list)
        .is_some_and(|l| l.is_cart());
    for ((g, group), width) in GROUPS.iter().enumerate().zip(widths) {
        let names: Vec<&str> = group.iter().map(|k| strings::kind(k)).collect();
        let parts: Vec<Segment<'_>> = group
            .iter()
            .zip(&names)
            .filter_map(|(kind, name)| {
                super::icons::drawing(super::icons::Icon::Kind(kind))
                    .map(|drawing| Segment::icon(drawing, name))
            })
            .collect();
        let start = child.cursor().left();
        let on = !(cart && group.contains(&"group")) && view.doc.edit_refusal().is_none();
        let (clicked, buttons) = child
            .add_enabled_ui(on, |ui| {
                controls::segments_dragging(ui, ("cue-toolbar", g), &parts, Size::Regular, width)
            })
            .inner;
        let clicked = clicked.filter(|_| on);
        // A press that moves carries the button's type into the list.
        if on && !view.doc.edit_locked() {
            for (over, kind) in buttons.iter().zip(group.iter()) {
                picked_up(&child, view, over, kind);
            }
        }
        // Each button's name, and its key, show when the pointer rests on it.
        for (i, kind) in group.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let left = start + i as f32 * (width + 1.0);
            let cell = Rect::from_min_size(
                pos2(left, child.min_rect().top()),
                vec2(width, child.min_rect().height()),
            );
            let name = strings::kind(kind);
            let keys = actions::chord_text(Action::Add(kind), &kinds);
            let tip = if keys.is_empty() {
                name.to_owned()
            } else {
                format!("{name} ({keys})")
            };
            let _ = child
                .interact(cell, child.scope_id().with(("tip", g, i)), Sense::hover())
                .on_hover_text(tip);
        }
        if let Some(kind) = clicked.and_then(|i| group.get(i)) {
            view.act(Action::Add(kind));
        }
    }
    ui.advance_cursor_after_rect(whole);
}

/// A press on a button, which is its click until the pointer moves further than a click may:
/// then the button's type is picked up.
fn picked_up(ui: &Ui, view: &mut View<'_>, over: &egui::Response, kind: &'static str) {
    let armed = over.id.with("armed");
    if over.drag_started_by(PointerButton::Primary) {
        ui.data_mut(|d| d.insert_temp(armed, true));
    }
    if !over.dragged() || ui.data(|d| d.get_temp::<bool>(armed)) != Some(true) {
        return;
    }
    let slop = ui.ctx().options(|o| o.input_options.max_click_dist);
    let far = ui.input(|i| {
        let moved = i.pointer.press_origin().zip(i.pointer.latest_pos());
        moved.is_some_and(|(from, at)| from.distance(at) > slop)
    });
    if far {
        ui.data_mut(|d| d.remove::<bool>(armed));
        view.win.new_drag = Some(Cargo::Kind(kind));
    }
}

/// The cue type being dragged, drawn under the pointer, or the list dragged from the sidebar, and
/// whether it was let go in this frame.
/// The drag ends with Esc, in Show Mode and when its release was lost; the list or the cart drawn
/// takes it where it is let go.
pub fn carried(ui: &Ui, view: &mut View<'_>, over_target: bool) -> Option<(Cargo, bool)> {
    let what = view.win.new_drag?;
    // In a list window it came from the workspace window, which says when it is let go.
    if let Some(foreign) = view.win.foreign {
        return Some((what, foreign.released));
    }
    let (released, down, escape, at) = ui.input(|i| {
        (
            i.pointer.button_released(PointerButton::Primary),
            i.pointer.button_down(PointerButton::Primary),
            i.key_pressed(egui::Key::Escape),
            i.pointer.latest_pos(),
        )
    });
    if escape || (!down && !released) || view.doc.edit_locked() {
        view.win.new_drag = None;
        view.win.carried = None;
        return None;
    }
    // Where it is on the screen, for the list windows; kept while the system says nothing.
    let ctx = ui.ctx();
    let kept = view.win.carried.map(|c| c.at);
    view.win.carried = at
        .map(|at| carry::to_screen(ctx, at))
        .or(kept)
        .map(|at| Carried {
            what,
            at,
            home: carry::screen_rect(ctx),
            released,
        });
    if released {
        view.win.new_drag = None;
    } else {
        let over_list = view.win.carried.is_some_and(|c| {
            !c.home.is_some_and(|home| home.contains(c.at))
                && view.win.list_rects.iter().any(|r| r.contains(c.at))
        });
        ui.ctx().set_cursor_icon(
            if at.is_some_and(|at| carry::floated_over(ctx, view.win, at)) {
                egui::CursorIcon::NoDrop
            } else if matches!(what, Cargo::List(_)) {
                // As cues dragged in the list.
                egui::CursorIcon::Grabbing
            } else if over_target || over_list {
                egui::CursorIcon::Copy
            } else {
                egui::CursorIcon::Default
            },
        );
        if let (Some(at), Cargo::Kind(kind)) = (at, what) {
            let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("new-cue-drag"));
            let picture = Rect::from_min_size(at - vec2(8.0, 8.0), vec2(16.0, 16.0));
            let icon = super::icons::Icon::Kind(kind);
            let painter = ui.ctx().layer_painter(layer);
            super::icons::draw(&painter, picture, icon, view.look.text);
        }
    }
    Some((what, released))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row's drawn width for `widths`: each group's buttons and the lines between them, the
    /// gaps and the ends.
    #[allow(clippy::cast_precision_loss)]
    fn drawn(widths: &[f32]) -> f32 {
        let groups: f32 = GROUPS
            .iter()
            .zip(widths)
            .map(|(g, w)| g.len() as f32 * w + (g.len() - 1) as f32)
            .sum();
        groups + GAP * (GROUPS.len() - 1) as f32 + 2.0 * END
    }

    #[test]
    fn the_buttons_share_the_row_however_wide_and_shrink_to_the_least() {
        // QLab's window, the Mac's default and its least, and widths of no whole button size:
        // the row ends at the GO area's edge, every button within a point of the others.
        for width in [1880.0, 1600.5, 1200.0, 1040.0, 800.0, 761.0, 520.0] {
            let widths = button_widths(width);
            let used = drawn(&widths);
            assert!((used - width.floor()).abs() < 0.01, "{width}: {used}");
            let (most, least) = widths
                .iter()
                .fold((0.0_f32, f32::MAX), |(a, b), w| (a.max(*w), b.min(*w)));
            assert!(most - least <= 1.0, "{width}: {widths:?}");
            // Each group's edge is on a whole point.
            let mut edge = END;
            for (g, w) in GROUPS.iter().zip(widths) {
                #[allow(clippy::cast_precision_loss)]
                let n = g.len() as f32;
                edge += n * w + (n - 1.0);
                assert!((edge - edge.round()).abs() < 0.01, "{width}: {edge}");
                edge += GAP;
            }
        }
        // A wide row: the buttons grow well past the old 34 points.
        assert!(button_widths(1880.0).iter().all(|w| *w > 80.0));
        // Narrower than the least widths: the least, and the row is cut rather than lose a button.
        assert_eq!(button_widths(200.0), [LEAST; GROUPS.len()]);
        assert!(drawn(&button_widths(200.0)) > 200.0);
    }

    #[test]
    fn every_cue_type_has_one_button() {
        let mut all: Vec<&str> = GROUPS.iter().flat_map(|g| g.iter().copied()).collect();
        all.sort_unstable();
        let mut kinds = actions::toolbox(&[]);
        kinds.sort_unstable();
        assert_eq!(all, kinds);
    }
}
