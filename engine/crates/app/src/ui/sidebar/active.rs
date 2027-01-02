// SPDX-License-Identifier: GPL-3.0-or-later

//! The cues that are playing, with a pause and a panic button for each.

use eframe::egui::{
    self, FontId, Label, Rect, RichText, Role, ScrollArea, Sense, Ui, UiBuilder, Vec2, WidgetInfo,
    pos2, vec2,
};
use openlab_core::ScrubOf;
use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{Cue, CueColor, CueId, CueKind};

use super::scrub;
use crate::store::{Store, is_active};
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
/// The room beside a row's cell, as the Mac's table leaves it: the cell's width is the whole of
/// what the row counts.
const CELL: f32 = 6.0;
/// The name and times, stacked one point apart and centred in the row, and the bar across the
/// row's foot.
const TITLE: f32 = 16.0;
const TIMES: f32 = 14.0;
const BAR: f32 = 4.0;
const BAR_UP: f32 = 4.0;

/// Every active or previewed cue, in the order they started, or newest first where the workspace says so.
/// Those started together stand in the order of the lists.
pub fn cues(store: &Store) -> Vec<CueId> {
    let mut found: Vec<CueId> = store.active().map(|(id, _)| id).collect();
    // A preview with no run of its own has a row too.
    let previews = store.previewing.iter().copied();
    found.extend(
        previews.filter(|id| !is_active(store.state(*id).state) && store.cue(*id).is_some()),
    );
    found.sort_by_cached_key(|id| (store.started(*id), store.index().path(*id)));
    if store.workspace().settings.active_cues_newest_top {
        found.reverse();
    }
    found
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, area: Rect, active: &[CueId]) {
    let look = view.look;
    let pointer = scrub::begin(ui, view, active);
    // A drag on a row moves its cue, never the list.
    let wheel = egui::scroll_area::ScrollSource {
        drag: egui::scroll_area::DragScroll::Never,
        ..Default::default()
    };
    ScrollArea::vertical()
        .id_salt("sidebar-active")
        .scroll_source(wheel)
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            ui.spacing_mut().item_spacing.y = 0.0;
            #[allow(clippy::cast_precision_loss)]
            let content = (active.len() as f32 * ROW).max(viewport.height());
            let bar_from =
                (content > viewport.height()).then(|| area.right() - ui.spacing().scroll.bar_width);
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
                    row(ui, view, cue, rect, &pointer, bar_from);
                }
            }
        });
    scrub::finish(view, &pointer);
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
/// times, Panic at the right and a bar of how far it is across its foot, under the line that moves
/// it.
fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    rect: Rect,
    pointer: &scrub::Pointer,
    bar_from: Option<f32>,
) {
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
    let top = rect.center().y - (TITLE + 1.0 + TIMES) / 2.0;
    let name = match cue.number.as_deref().filter(|n| !n.is_empty()) {
        Some(number) => format!("{number}  {}", cues::name(store, cue)),
        None => cues::name(store, cue).into_owned(),
    };

    let cell = rect.shrink2(vec2(CELL, 0.0));
    let span = scrub::span(view.doc, cue);
    let mine = scrub::Row {
        cue,
        cell,
        buttons: [pause, panic],
        response: &response,
        bar_from,
    };
    let line = scrub::line(ui, view, pointer, &mine, span);
    let store = &view.doc.store;
    // While the line is held the row reads where the pointer is; the cue plays on unmoved.
    let held_at = match (line, span) {
        (Some((fraction, true)), Some(span)) => Some((fraction * span.length, span)),
        _ => None,
    };

    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    let progress = store.progress.get(&cue.id);
    // The time gone, how far the bar is and the time left: one looping with no end counts through
    // its passes, and its bar and time left are the pass's, as in the list's Duration cell.
    let (mut elapsed, mut into, mut remaining) = match (waits.pre, progress, waits.post) {
        (Some(w), _, _) | (None, None, Some(w)) => (w.elapsed, w.elapsed, Some(w.remaining)),
        (None, Some(p), _) => match loop_pass(store, cue, p) {
            Some((into, length)) => (p.elapsed, into, Some(length - into)),
            None => (p.elapsed, p.elapsed, p.remaining),
        },
        _ => (0.0, 0.0, None),
    };
    if let Some((at, span)) = held_at {
        elapsed = match span.of {
            ScrubOf::Pass => elapsed - into + at,
            _ => at,
        };
        into = at;
        remaining = Some(span.length - at);
    }
    // A group with nothing left to count (past its shown length, or that length unknown) stands
    // at zero with all of it ahead; one with no shown length shows no times.
    let group = matches!(cue.kind, CueKind::Group { .. });
    let length = store.shown_length(cue.id);
    let (elapsed, into, remaining) = match (group, length, remaining) {
        (true, Some(length), None) if progress.is_some() => (0.0, 0.0, Some(length)),
        (true, None, _) if waits.pre.is_none() && waits.post.is_none() => (elapsed, 0.0, None),
        _ => (elapsed, into, remaining),
    };
    // A preview with no run of its own: it says so, and cannot be told held from playing.
    let preview_only = !is_active(run.state) && store.previewing.contains(&cue.id);
    let stopping = run.state == WireCueState::Stopping;
    // An audition leads with the word, as a held cue does: it is not heard in the house. On its
    // way out it says that, as any cue does.
    let auditions = store.auditioning.contains(&cue.id)
        && (preview_only || store.runs_as_audition(cue.id))
        && !stopping;
    let post_waiting = run.state == WireCueState::PostWaiting
        && progress.is_none()
        && waits.pre.is_none()
        && waits.post.is_some();
    let word = if auditions {
        Some(match run.state {
            WireCueState::Paused => strings::AUDITIONING_PAUSED.to_owned(),
            _ => strings::AUDITIONING.to_owned(),
        })
    } else if preview_only {
        Some(strings::PREVIEWING.to_owned())
    } else if post_waiting {
        Some(strings::POST_WAITING.to_owned())
    } else {
        (run.state == WireCueState::Paused || stopping).then(|| strings::state_title(run.state))
    };
    let counts = !preview_only || progress.is_some();
    let shown =
        counts && !(group && length.is_none() && waits.pre.is_none() && waits.post.is_none());
    let left = remaining.filter(|_| shown).map(times::running);
    let times = if shown {
        strings::active_times(&times::running(elapsed), left.as_deref())
    } else {
        String::new()
    };
    let both = times;
    let mut times = match &word {
        Some(word) => format!("{word}  {both}"),
        None => both.clone(),
    };
    let under = top + TITLE + 1.0;
    let font = FontId::monospace(11.0);
    // A time is never cut short: where the word and both times do not fit, the row reads the word
    // and the time left, or, while it is held, both times: they say where the pointer is.
    if let (Some(word), Some(left)) = (&word, &left) {
        let width = painter
            .layout_no_wrap(times.clone(), font.clone(), look.dim)
            .size()
            .x;
        // The Mac's field keeps 2 points each side of its words.
        if width + 4.0 > text.width() {
            times = match held_at {
                Some(_) => both,
                None => strings::active_left(word, left),
            };
        }
    }

    let bar = Rect::from_x_y_ranges(
        cell.x_range(),
        (rect.bottom() - BAR_UP - BAR)..=(rect.bottom() - BAR_UP),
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
    // Over the bar and the edge's stripe, under the words and buttons.
    if let Some((fraction, _)) = line {
        painter.rect_filled(scrub::place(cell, fraction), 0.0, look.caution);
    }
    clipped(
        &painter,
        Rect::from_x_y_ranges(text.x_range(), top..=(top + TITLE)),
        0.0,
        &name,
        &FontId::proportional(13.0),
        look.text,
    );
    clipped(
        &painter,
        Rect::from_x_y_ranges(text.x_range(), under..=(under + TIMES)),
        0.0,
        times.trim_end(),
        &font,
        look.dim,
    );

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
    // A cue on its way out has nothing to pause, nor has a preview with no run.
    let runs = view.doc.control_refusal().is_none();
    let pausable = !stopping && !preview_only && runs;
    if press(ui, pause, drawing, name, pausable) {
        view.out.push(Do::Transport(vec![action]));
    }
    if press(ui, panic, "active-cue-panic", strings::PANIC_CUE, runs) {
        // A cue's panic leaves its preview playing, so a row that is only a preview stops that.
        let action = if preview_only {
            TransportAction::StopPreview { cue: Some(cue.id) }
        } else {
            TransportAction::PanicCue { cue: cue.id }
        };
        view.out.push(Do::Transport(vec![action]));
    }
}
