// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Audio FX tab, as the macOS app's: a column that takes the target's settings and
//! fades its playback rate, with the stop tick and Preview at its foot; beside it the effects the
//! Fade can move. Only an Audio or a Video cue plays at a rate.

use eframe::egui::{self, Align2, Ui, vec2};
use openlab_core::{
    Command, Cue, CueKind, CueProperty, Effect, EffectEdit, FadeRate, Medium, Target,
};

use super::effects::{self as list, Act, Area, Row, Shape};
use super::levels::{self, SIDE};
use super::{Chosen, Tab, change, short, tick, typed};
use crate::store::Store;
use crate::strings::effects as words;
use crate::ui::controls::{Button, Size};
use crate::ui::window::View;
use crate::{cues, effects, slices, strings};

/// The cue a Fade aims at; `None` while it aims at none.
pub fn target<'s>(store: &'s Store, cue: &Cue) -> Option<&'s Cue> {
    effects::fade_target(cue).and_then(|id| store.cue(id))
}

/// Whether a Fade aims at a cue list or cart: it moves the sound of what plays in it, as a Group's
/// does, and none of its effects.
pub fn on_list(store: &Store, cue: &Cue) -> bool {
    let target = effects::fade_target(cue).and_then(|id| store.target(id));
    matches!(target, Some(Target::List(_)))
}

/// Whether a Fade shows the tab: it aims at an Audio, Video or Mic cue, or at none yet. A Fade
/// aimed at an output patch has none of it.
pub fn shown(store: &Store, cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Fade { .. })
        && cue.kind.target_type().is_cue()
        && !on_list(store, cue)
        && target(store, cue).is_none_or(|t| {
            matches!(
                t.kind,
                CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Mic { .. }
            )
        })
}

/// The tabs of the Fade `cue` that have something to tick, by name.
pub fn ticking_tabs(store: &Store, cue: &Cue) -> Vec<&'static str> {
    let ticks = |t: &Tab| {
        matches!(
            t,
            Tab::FadeLevels | Tab::FadeGeometry | Tab::AudioFx | Tab::VideoFx
        )
    };
    let one = [cue];
    let tabs = Chosen::new(&one).map_or_else(Vec::new, |chosen| super::tabs(store, chosen));
    tabs.into_iter().filter(ticks).map(strings::tab).collect()
}

/// What the tab and the Fade's effect windows list: the Fade's effects beside its target's, with
/// the edits not answered yet.
pub fn entries(view: &View<'_>, cue: &Cue) -> Vec<effects::FadeEffect> {
    let sound = |cue| list::current(view, cue, Medium::Sound);
    let fade = sound(cue);
    let target = target(&view.doc.store, cue).map_or_else(Vec::new, sound);
    effects::fade_list(&fade, &target)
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
    let free = !view.doc.edit_locked();
    let height = ui.available_height();
    let cue = chosen.first();
    let entries = entries(view, cue);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(SIDE, height), column, |ui| {
            ui.set_width(SIDE);
            ui.spacing_mut().item_spacing.y = 10.0;
            let top = ui.min_rect().top();
            take(ui, view, cue, &entries, free);
            rate_row(ui, view, chosen);
            foot(ui, view, chosen, top + height, SIDE);
        });
        effect_rows(ui, view, cue, &entries, !free, height);
    });
}

/// The tick and the rate of a Fade aimed at an Audio or a Video cue, the kinds that play at one.
pub fn rate_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let has_rate = target(&view.doc.store, chosen.first())
        .is_some_and(|t| matches!(t.kind, CueKind::Audio { .. } | CueKind::Video { .. }));
    if !has_rate {
        return;
    }
    ui.add_enabled_ui(!view.doc.edit_locked(), |ui| {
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
}

/// The stop tick and Preview, as wide as the column, at its foot, `bottom`.
pub fn foot(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, bottom: f32, width: f32) {
    let below = Size::Small.mark() + Size::Small.height() + 10.0;
    ui.add_space((bottom - ui.min_rect().bottom() - below - 10.0).max(0.0));
    levels::stop_tick(ui, view, chosen);
    levels::preview(ui, view, width);
}

/// The button that sets every effect to what the target's has now.
fn take(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, entries: &[effects::FadeEffect], free: bool) {
    let any = entries
        .iter()
        .any(|e| e.on_target && e.entry.kind().is_some());
    let button = ui
        .add_enabled_ui(free && any, |ui| {
            Button::new(words::TAKE)
                .size(Size::Small)
                .width(SIDE)
                .show(ui)
        })
        .inner;
    if !button.on_hover_text(words::TAKE_TIP).clicked() {
        return;
    }
    let Some(target) = target(&view.doc.store, cue) else {
        return;
    };
    let fade = list::current(view, cue, Medium::Sound);
    let taken = effects::from_target(&fade, &list::current(view, target, Medium::Sound));
    if taken != fade {
        view.edit(cues::set(
            cue.id,
            CueProperty::Effects {
                list: Medium::Sound,
                value: taken.into(),
            },
        ));
    }
}

fn effect_rows(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    entries: &[effects::FadeEffect],
    locked: bool,
    height: f32,
) {
    let rows: Vec<Row<'_>> = entries
        .iter()
        .map(|e| {
            let known = e.entry.kind().is_some();
            let row = Row::of(&e.entry, None);
            Row {
                can_edit: known && e.on_target,
                can_tick: known || e.entry.on,
                can_remove: !e.on_target,
                trouble: if e.on_target {
                    row.trouble
                } else {
                    Some(words::GONE)
                },
                ..row
            }
        })
        .collect();
    let area = Area {
        locked,
        ..Area::new(Shape::Rows, words::NONE_TO_FADE, height)
    };
    let holder = effects::Holder::Cue(cue.id, Medium::Sound);
    match list::rows_area(ui, view, &rows, &area) {
        Some(Act::Tick(id, value)) => {
            if let Some(e) = entries.iter().find(|e| e.entry.id == id) {
                let edit = if e.stored {
                    EffectEdit::SetOn { id, value }
                } else {
                    let mut effect: Effect = e.entry.clone();
                    effect.on = value;
                    EffectEdit::Add {
                        index: list::current(view, cue, Medium::Sound).len(),
                        effect,
                    }
                };
                view.edit(holder.edit(edit));
            }
        }
        Some(act @ (Act::Open(_) | Act::Remove(_))) => list::carry_out(view, holder, act),
        Some(Act::Move(..) | Act::Choose(_)) | None => {}
    }
}
