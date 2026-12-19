// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Audio FX tab: a column with the box that fades its target's playback rate and the
//! rate to fade to, the stop tick and Preview at its foot; beside it, the outlined area where
//! effects would be, saying there are none. Only an Audio or a Video cue plays at a rate.

use eframe::egui::{self, Align2, Sense, Stroke, StrokeKind, Ui, vec2};
use openlab_core::{Command, Cue, CueKind, FadeRate};

use super::levels::{self, SIDE};
use super::{Chosen, change, short, tick, typed};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::window::View;
use crate::{cues, slices, strings};

/// Whether a Fade shows the tab: it aims at an Audio or a Video cue, or at none yet. A Fade aimed
/// at an output patch has no rate to change.
pub fn shown(store: &Store, cue: &Cue) -> bool {
    match &cue.kind {
        CueKind::Fade { target, .. } => {
            cue.kind.target_type().is_cue()
                && target.is_none_or(|id| {
                    store.cue(id).is_none_or(|t| {
                        matches!(t.kind, CueKind::Audio { .. } | CueKind::Video { .. })
                    })
                })
        }
        _ => false,
    }
}

fn fade_rate(cue: &Cue) -> FadeRate {
    match &cue.kind {
        CueKind::Fade { rate, .. } => **rate,
        _ => FadeRate::default(),
    }
}

fn set_to(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let to = slices::parse_rate(text)?;
    Ok(cues::change(cue, |kind| {
        if let CueKind::Fade { rate, .. } = kind {
            rate.to = to;
        }
    }))
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let free = !view.doc.show_mode();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(SIDE, height), column, |ui| {
            ui.set_width(SIDE);
            ui.spacing_mut().item_spacing.y = 10.0;
            let top = ui.min_rect().top();
            ui.add_enabled_ui(free, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some(on) = tick(ui, chosen, strings::FADE_RATE, |c| fade_rate(c).on) {
                        change(view, chosen, None, |kind| {
                            if let CueKind::Fade { rate, .. } = kind {
                                rate.on = on;
                            }
                        });
                    }
                    typed(
                        ui,
                        view,
                        chosen,
                        strings::FADE_RATE_TO,
                        |c| slices::rate_text(fade_rate(c).to),
                        set_to,
                        |text| short(text).desired_width(50.0).align(Align2::CENTER_CENTER),
                    );
                });
            });
            // The stop tick and Preview at the foot of the column.
            let below = Size::Small.line() + Size::Small.height() + 10.0;
            let used = ui.min_rect().bottom() - top;
            ui.add_space((height - used - below - 10.0).max(0.0));
            levels::stop_tick(ui, view, chosen);
            levels::preview(ui, view, chosen, SIDE);
        });
        // Where effects would be, saying there are none.
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let look = view.look;
        ui.painter().rect_stroke(
            area.shrink(0.5),
            4,
            Stroke::new(1.0, look.line),
            StrokeKind::Middle,
        );
        let note = ctl::truncated(
            ui,
            strings::NO_EFFECTS,
            Size::Regular,
            (area.width() - 16.0).max(0.0),
            look.label_dim,
        );
        let at = area.center() - note.size() / 2.0;
        ui.painter().galley(at.round(), note, look.label_dim);
    });
}
