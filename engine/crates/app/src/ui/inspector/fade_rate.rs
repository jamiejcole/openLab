// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's Audio FX tab, as the macOS app's: a column that takes the target's settings and
//! fades its playback rate, with the stop tick and Preview at its foot; beside it the effects the
//! Fade can move. Only an Audio or a Video cue plays at a rate.

use eframe::egui::{self, Align2, Ui, vec2};
use openlab_core::{Command, Cue, CueKind, CueProperty, Effect, EffectEdit, FadeRate, Medium};

use super::effects::{self as list, Act, Area, Row};
use super::levels::{self, SIDE};
use super::{Chosen, change, short, tick, typed};
use crate::store::Store;
use crate::strings::effects as words;
use crate::ui::controls::{Button, Size};
use crate::ui::effect_window;
use crate::ui::window::View;
use crate::{cues, effects, slices, strings};

/// The cue a Fade aims at; `None` while it aims at none.
pub fn target<'s>(store: &'s Store, cue: &Cue) -> Option<&'s Cue> {
    effects::fade_target(cue).and_then(|id| store.cue(id))
}

/// Whether a Fade shows the tab: it aims at an Audio, Video or Mic cue, or at none yet. A Fade
/// aimed at an output patch has none of it.
pub fn shown(store: &Store, cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Fade { .. })
        && cue.kind.target_type().is_cue()
        && target(store, cue).is_none_or(|t| {
            matches!(
                t.kind,
                CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Mic { .. }
            )
        })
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
    let free = !view.doc.show_mode();
    let height = ui.available_height();
    let cue = chosen.first();
    let entries = entries(view, cue);
    let has_rate = target(&view.doc.store, cue)
        .is_some_and(|t| matches!(t.kind, CueKind::Audio { .. } | CueKind::Video { .. }));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(SIDE, height), column, |ui| {
            ui.set_width(SIDE);
            ui.spacing_mut().item_spacing.y = 10.0;
            let top = ui.min_rect().top();
            take(ui, view, cue, &entries, free);
            if has_rate {
                ui.add_enabled_ui(free, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if let Some(on) = tick(ui, chosen, strings::FADE_RATE, |c| fade_rate(c).on)
                        {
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
            // The stop tick and Preview at the foot of the column.
            let below = Size::Small.mark() + Size::Small.height() + 10.0;
            let used = ui.min_rect().bottom() - top;
            ui.add_space((height - used - below - 10.0).max(0.0));
            levels::stop_tick(ui, view, chosen);
            levels::preview(ui, view, SIDE);
        });
        effect_rows(ui, view, cue, &entries, !free, height);
    });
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
            Row {
                id: e.entry.id,
                title: effects::title(&e.entry),
                on: e.entry.on,
                has_tick: true,
                can_edit: known && e.on_target,
                can_tick: known || e.entry.on,
                can_remove: !e.on_target,
                trouble: if !e.on_target {
                    Some(words::GONE)
                } else {
                    (!known).then_some(words::MISSING)
                },
            }
        })
        .collect();
    let area = Area {
        locked,
        reorder: false,
        empty: words::NONE_TO_FADE,
        height,
        chooses: false,
        chosen: None,
    };
    match list::rows_area(ui, view, &rows, &area) {
        Some(Act::Open(id)) => effect_window::open(view, cue.id, id),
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
                view.edit(list::edit(cue, Medium::Sound, edit));
            }
        }
        Some(act @ Act::Remove(_)) => list::own_edit(view, cue, Medium::Sound, act),
        Some(Act::Move(..) | Act::Choose(_)) | None => {}
    }
}
