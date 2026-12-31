// SPDX-License-Identifier: GPL-3.0-or-later

//! The cues that are playing, with a pause and a panic button for each.

use eframe::egui::{
    self, FontId, Label, Rect, RichText, Role, ScrollArea, Sense, Ui, UiBuilder, Vec2, WidgetInfo,
    pos2, vec2,
};
use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{Cue, CueColor, CueId, CueKind};

use crate::store::Store;
use crate::ui::controls::{self, Bezel};
use crate::ui::cue_list::{clipped, loop_pass};
use crate::ui::theme;
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};

/// A row's height; the cue's colour down its left edge; its buttons, their inset and the room
/// beside them.
const ROW: f32 = 64.0;
const STRIPE: f32 = 4.0;
const BUTTON: Vec2 = vec2(22.0, 21.0);
const INSET: f32 = 14.0;
const SPACING: f32 = 6.0;
/// The name, times and bar, stacked one point apart and centred in the row.
const TITLE: f32 = 16.0;
const TIMES: f32 = 14.0;
const BAR: f32 = 4.0;
const STACK: f32 = TITLE + 1.0 + TIMES + 1.0 + BAR;

/// Every active cue, in the order they started, or newest first where the workspace says so.
/// Those started together stand in the order of the lists.
pub fn cues(store: &Store) -> Vec<CueId> {
    let mut found: Vec<CueId> = store.active().map(|(id, _)| id).collect();
    found.sort_by_cached_key(|id| (store.started(*id), store.index().path(*id)));
    if store.workspace().settings.active_cues_newest_top {
        found.reverse();
    }
    found
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, area: Rect, active: &[CueId]) {
    let look = view.look;
    ScrollArea::vertical()
        .id_salt("sidebar-active")
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().item_spacing.y = 0.0;
            #[allow(clippy::cast_precision_loss)]
            let content = (active.len() as f32 * ROW).max(viewport.height());
            let (whole, _) = ui.allocate_exact_size(vec2(area.width(), content), Sense::hover());
            // The rows' bands run on to the foot of the tab, as a table's do.
            let mut y = whole.top();
            let mut at = 0usize;
            while y < whole.bottom() {
                if !at.is_multiple_of(2) {
                    let band = Rect::from_min_size(pos2(whole.left(), y), vec2(whole.width(), ROW));
                    ui.painter().rect_filled(band, 0.0, look.row_alt);
                }
                y += ROW;
                at += 1;
            }
            for (i, id) in active.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let rect = Rect::from_min_size(
                    pos2(whole.left(), whole.top() + i as f32 * ROW),
                    vec2(whole.width(), ROW),
                );
                if ui.is_rect_visible(rect)
                    && let Some(cue) = view.doc.store.cue(*id)
                {
                    row(ui, view, cue, rect);
                }
            }
        });
    if active.is_empty() {
        // Not `Ui::put`: its layout justifies, which spreads a wrapped line's letters.
        let note = Rect::from_center_size(area.center(), vec2(area.width() - 24.0, 32.0));
        let layout = egui::Layout::top_down(egui::Align::Center);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(note).layout(layout));
        child.add(
            Label::new(
                RichText::new(strings::NO_ACTIVE_CUES)
                    .size(13.0)
                    .color(look.label_dim),
            )
            .wrap()
            .halign(egui::Align::Center),
        );
    }
}

/// A row: the cue's colour at its left edge, Pause or Resume, the cue's number and name over its
/// times and a bar of how far it is, and Panic at the right.
fn row(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, rect: Rect) {
    let look = view.look;
    let store = &view.doc.store;
    let run = store.state(cue.id);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("active", cue.id.0)),
        Sense::hover(),
    );
    let title = cues::title(store, cue);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &title));
    let painter = ui.painter().clone();
    let colour = if store.played.contains(&cue.id) && cue.second_color != CueColor::None {
        cue.second_color
    } else {
        cue.color
    };
    if let Some(tint) = theme::cue_colour(colour, &look) {
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(STRIPE, rect.height())),
            0.0,
            tint,
        );
    }
    let pause = Rect::from_center_size(
        pos2(rect.left() + INSET + BUTTON.x / 2.0, rect.center().y),
        BUTTON,
    );
    let panic = Rect::from_center_size(
        pos2(rect.right() - INSET - BUTTON.x / 2.0, rect.center().y),
        BUTTON,
    );
    let text = Rect::from_x_y_ranges(
        (pause.right() + SPACING)..=(panic.left() - SPACING),
        rect.y_range(),
    );
    let top = rect.center().y - STACK / 2.0;
    let name = match cue.number.as_deref().filter(|n| !n.is_empty()) {
        Some(number) => format!("{number}  {}", cues::name(store, cue)),
        None => cues::name(store, cue).into_owned(),
    };
    clipped(
        &painter,
        Rect::from_x_y_ranges(text.x_range(), top..=(top + TITLE)),
        0.0,
        &name,
        &FontId::proportional(13.0),
        look.text,
    );

    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    // The time gone, how far the bar is and the time left: one looping with no end counts through
    // its passes, and its bar and time left are the pass's, as in the list's Duration cell.
    let (elapsed, into, remaining) = match (waits.pre, store.progress.get(&cue.id), waits.post) {
        (Some(w), _, _) | (None, None, Some(w)) => (w.elapsed, w.elapsed, Some(w.remaining)),
        (None, Some(p), _) => match loop_pass(store, cue, p) {
            Some((into, length)) => (p.elapsed, into, Some(length - into)),
            None => (p.elapsed, p.elapsed, p.remaining),
        },
        _ => (0.0, 0.0, None),
    };
    // A group with nothing left to count (past its shown length, or that length unknown) stands
    // at zero with all of it ahead; one with no shown length shows no times.
    let group = matches!(cue.kind, CueKind::Group { .. });
    let length = store.shown_length(cue.id);
    let (elapsed, into, remaining) = match (group, length, remaining) {
        (true, Some(length), None) if store.progress.contains_key(&cue.id) => {
            (0.0, 0.0, Some(length))
        }
        (true, None, _) if waits.pre.is_none() && waits.post.is_none() => (elapsed, 0.0, None),
        _ => (elapsed, into, remaining),
    };
    let held = matches!(run.state, WireCueState::Paused | WireCueState::Stopping);
    let times = if group && length.is_none() && waits.pre.is_none() && waits.post.is_none() {
        String::new()
    } else {
        strings::active_times(
            &times::running(elapsed),
            remaining.map(times::running).as_deref(),
        )
    };
    let stopping = run.state == WireCueState::Stopping;
    let times = if store.runs_as_audition(cue.id) && !stopping {
        // It leads with the word, as a held cue does: it is not heard in the house. On its way
        // out it says that, as any cue does.
        let word = match run.state {
            WireCueState::Paused => strings::AUDITIONING_PAUSED,
            _ => strings::AUDITIONING,
        };
        format!("{word}  {times}")
    } else if held {
        format!("{}  {times}", strings::state_title(run.state))
    } else {
        times
    };
    let under = top + TITLE + 1.0;
    clipped(
        &painter,
        Rect::from_x_y_ranges(text.x_range(), under..=(under + TIMES)),
        0.0,
        times.trim_end(),
        &FontId::monospace(11.0),
        look.dim,
    );
    let bar = Rect::from_x_y_ranges(
        text.x_range(),
        (under + TIMES + 1.0)..=(under + TIMES + 1.0 + BAR),
    );
    painter.rect_filled(bar, BAR / 2.0, controls::tone(&look, 0.1));
    if let Some(left) = remaining
        && into + left > 0.0
    {
        #[allow(clippy::cast_possible_truncation)]
        let part = (into / (into + left)).clamp(0.0, 1.0) as f32;
        let done = Rect::from_min_size(bar.min, vec2(bar.width() * part, bar.height()));
        if done.width() >= 1.0 {
            let fill = if run.state == WireCueState::Paused {
                look.caution
            } else {
                look.green
            };
            painter.rect_filled(done, 0.0, fill);
        }
    }

    let paused = run.state == WireCueState::Paused;
    let (drawing, name, action) = if paused {
        (
            "state-running",
            strings::RESUME,
            TransportAction::Resume { cue: cue.id },
        )
    } else {
        (
            "state-paused",
            strings::PAUSE,
            TransportAction::Pause { cue: cue.id },
        )
    };
    // By its cue: one that ends takes its row from under a press on the next one's button.
    let ui = &mut controls::keyed(ui, cue.id.0);
    let press = |ui: &mut Ui, at: Rect, drawing: &'static str, name: &str, enabled: bool| {
        let said = format!("{name}: {title}");
        ui.scope_builder(UiBuilder::new().max_rect(at), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                controls::Button::icon(drawing, &said)
                    .bezel(Bezel::Textured)
                    .width(at.width())
                    .height(at.height())
                    .show(ui)
                    .on_hover_text(name)
                    .clicked()
            })
            .inner
        })
        .inner
    };
    // A cue on its way out has nothing to pause.
    let runs = view.doc.control_refusal().is_none();
    let pausable = run.state != WireCueState::Stopping && runs;
    if press(ui, pause, drawing, name, pausable) {
        view.out.push(Do::Transport(vec![action]));
    }
    if press(ui, panic, "active-cue-panic", strings::PANIC_CUE, runs) {
        view.out.push(Do::Transport(vec![TransportAction::PanicCue {
            cue: cue.id,
        }]));
    }
}
