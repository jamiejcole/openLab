// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue toolbar under the GO area, as the macOS app's: the cue types in six fixed groups of
//! joined buttons; a click adds a cue of that type after the selection.

use eframe::egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::actions::{self, Action};
use super::controls::{self, Segment, Size};
use super::window::View;
use crate::strings;

/// The groups, left to right: the order is the Mac's, not the Toolbox's.
const GROUPS: [&[&str]; 6] = [
    &["group"],
    &["audio"],
    &["video", "text"],
    &["fade"],
    &["network", "midi", "timecode"],
    &[
        "start", "stop", "pause", "load", "reset", "devamp", "go_to", "target", "arm", "disarm",
        "wait", "memo",
    ],
];
/// A button's widest and least width; between them the buttons share the row.
const MOST: f32 = 34.0;
const LEAST: f32 = 16.0;
/// The room at the row's ends and between groups.
const END: f32 = 12.0;
const GAP: f32 = 10.0;

/// The buttons' width for a row `width` wide: as wide as they may be, narrower when the row is
/// too narrow for them all, never under the least.
pub fn button_width(width: f32) -> f32 {
    let buttons: usize = GROUPS.iter().map(|g| g.len()).sum();
    // The line between two joined buttons, and the gaps between groups.
    let lines: usize = GROUPS.iter().map(|g| g.len().saturating_sub(1)).sum();
    #[allow(clippy::cast_precision_loss)]
    let chrome = lines as f32 + GAP * (GROUPS.len() - 1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let fit = ((width - 2.0 * END - chrome) / buttons as f32).floor();
    fit.clamp(LEAST, MOST)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let whole = ui.max_rect();
    let width = button_width(whole.width());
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
    child.spacing_mut().item_spacing.x = GAP;
    for (g, group) in GROUPS.iter().enumerate() {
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
        let clicked = controls::segments(
            &mut child,
            ("cue-toolbar", g),
            &parts,
            None,
            Size::Regular,
            Some(width),
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_shrink_to_fit_the_row_and_no_further() {
        // A wide row: the buttons at their widest.
        assert_eq!(button_width(1200.0), MOST);
        // The Mac's least window beside the sidebar: 520 points for the list column.
        let w = button_width(520.0);
        assert!((LEAST..MOST).contains(&w), "{w}");
        let total = 20.0 * w + 14.0 + 50.0 + 24.0;
        assert!(total <= 520.0, "{total}");
        // Narrower still: the least, and the row overflows rather than lose a button.
        assert_eq!(button_width(200.0), LEAST);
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
