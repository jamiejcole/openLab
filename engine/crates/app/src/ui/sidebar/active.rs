// SPDX-License-Identifier: GPL-3.0-or-later

//! The cues that are playing, with a pause and a panic button for each.

use eframe::egui::{
    FontId, Rect, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{Cue, CueId, CueKind};

use crate::store::{Store, is_active};
use crate::ui::cue_list::{clipped, state_mark};
use crate::ui::icons::{self, Icon};
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};

const ROW: f32 = 52.0;

/// Every active or loaded cue but the groups that only hold others, oldest first, or newest first
/// where the workspace says so.
pub fn cues(store: &Store) -> Vec<CueId> {
    let mut found: Vec<(f64, CueId)> = store
        .active()
        .filter(|(_, run)| is_active(run.state) || run.state == WireCueState::Loaded)
        .map(|(id, _)| {
            let gone = store.progress.get(&id).map_or(0.0, |p| p.elapsed);
            let wait = store
                .waits
                .get(&id)
                .and_then(|w| w.pre)
                .map_or(0.0, |w| w.elapsed);
            (gone + wait, id)
        })
        .collect();
    // Longest running first; those alike in the order of the lists.
    found.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| store.index().path(a.1).cmp(&store.index().path(b.1)))
    });
    if store.workspace().settings.active_cues_newest_top {
        found.reverse();
    }
    found.into_iter().map(|(_, id)| id).collect()
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, active: &[CueId]) {
    if active.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(strings::NO_ACTIVE).color(view.look.dim));
        });
        return;
    }
    ScrollArea::vertical()
        .auto_shrink(false)
        .show_rows(ui, ROW, active.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for id in active.get(range).unwrap_or_default() {
                if let Some(cue) = view.doc.store.cue(*id) {
                    row(ui, view, cue);
                }
            }
        });
}

fn row(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let look = view.look;
    let store = &view.doc.store;
    let run = store.state(cue.id);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let title = cues::title(store, cue);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &title));
    let painter = ui.painter().clone();
    let mark = Rect::from_center_size(
        pos2(rect.left() + 18.0, rect.top() + 16.0),
        vec2(14.0, 14.0),
    );
    if let Some((icon, colour)) = state_mark(run.state, &look) {
        icons::draw(&painter, mark, icon, colour);
    }
    let buttons = 64.0;
    let words = Rect::from_min_max(
        pos2(rect.left() + 34.0, rect.top() + 4.0),
        pos2(rect.right() - buttons, rect.top() + 26.0),
    );
    clipped(
        &painter,
        words,
        0.0,
        &title,
        &FontId::proportional(13.5),
        look.text,
    );

    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    let (elapsed, remaining) = match (waits.pre, store.progress.get(&cue.id), waits.post) {
        (Some(w), _, _) | (None, None, Some(w)) => (w.elapsed, Some(w.remaining)),
        (None, Some(p), _) => (p.elapsed, p.remaining),
        _ => (0.0, None),
    };
    let times = strings::elapsed(
        &times::running(elapsed),
        remaining.map(times::running).as_deref(),
    );
    let under = words.translate(vec2(0.0, 20.0));
    clipped(
        &painter,
        under,
        0.0,
        &times,
        &FontId::proportional(12.0),
        look.dim,
    );
    if let Some(left) = remaining
        && elapsed + left > 0.0
    {
        #[allow(clippy::cast_possible_truncation)]
        let part = (elapsed / (elapsed + left)).clamp(0.0, 1.0) as f32;
        let bar = Rect::from_min_size(
            pos2(rect.left(), rect.bottom() - 3.0),
            vec2(rect.width() * part, 2.0),
        );
        painter.rect_filled(bar, 0.0, look.green);
    }
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, look.line),
    );

    let paused = run.state == WireCueState::Paused;
    let button =
        |x: f32| Rect::from_center_size(pos2(rect.right() - x, rect.center().y), vec2(26.0, 26.0));
    let (icon, name, action) = if paused {
        (
            Icon::Running,
            strings::RESUME,
            TransportAction::Resume { cue: cue.id },
        )
    } else {
        (
            Icon::Paused,
            strings::PAUSE,
            TransportAction::Pause { cue: cue.id },
        )
    };
    let press = |ui: &mut Ui, at: Rect, icon: Icon, name: &str| {
        let said = format!("{name}: {title}");
        ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(at), |ui| {
            icons::button(ui, icon, at.size(), &said, false).clicked()
        })
        .inner
    };
    // A group's own children are paused through it; a cue with nothing to pause has no button.
    let pausable = run.state != WireCueState::Stopping
        && run.state != WireCueState::Loaded
        && !matches!(cue.kind, CueKind::Memo { .. });
    if pausable && press(ui, button(48.0), icon, name) {
        view.out.push(Do::Transport(vec![action]));
    }
    if press(ui, button(18.0), Icon::Stop, strings::PANIC_CUE) {
        view.out.push(Do::Transport(vec![TransportAction::PanicCue {
            cue: cue.id,
        }]));
    }
    if response.clicked() {
        view.out.push(Do::Reveal(cue.id));
    }
}
