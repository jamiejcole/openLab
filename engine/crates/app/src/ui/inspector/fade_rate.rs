// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Audio FX tab: the box that fades its target's playback rate, with the rate to fade
//! to, and the stop tick. Only an Audio or a Video cue plays at a rate.

use eframe::egui::{RichText, Ui};
use openlab_core::{Command, Cue, CueKind, FadeRate};

use super::{Chosen, change, short, tick, typed};
use crate::store::Store;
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
    ui.add_enabled_ui(free, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.horizontal(|ui| {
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
                |text| short(text).desired_width(64.0),
            );
        });
        let stops = |c: &Cue| {
            matches!(
                c.kind,
                CueKind::Fade {
                    stop_target_when_done: true,
                    ..
                }
            )
        };
        if let Some(on) = tick(ui, chosen, strings::STOP_TARGET, stops) {
            change(view, chosen, None, |kind| {
                if let CueKind::Fade {
                    stop_target_when_done,
                    ..
                } = kind
                {
                    *stop_target_when_done = on;
                }
            });
        }
    });
    ui.label(RichText::new(strings::NO_EFFECTS).color(view.look.dim));
}
