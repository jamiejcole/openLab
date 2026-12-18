// SPDX-License-Identifier: GPL-3.0-or-later

//! The small tabs: a Group's mode, a Load cue's time, a Target cue's new target and a Devamp
//! cue's settings.

use eframe::egui::{self, RichText, Ui, vec2};
use openlab_core::{Command, Cue, CueKind, CueProperty, DevampMode, GroupMode};

use super::{Chosen, change, label, pick, set, short, tick, typed};
use crate::store::Store;
use crate::ui::window::View;
use crate::{cues, strings, times};

pub fn mode(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let mode = |cue: &Cue| match cue.kind {
        CueKind::Group { mode, .. } => Some(mode),
        _ => None,
    };
    // A playlist is one mode however it loops and shuffles.
    let is = |now: Option<GroupMode>, item: GroupMode| {
        now.is_some_and(|now| std::mem::discriminant(&now) == std::mem::discriminant(&item))
    };
    let playlist = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    ui.label(RichText::new(strings::MODE_ABOUT).color(view.look.dim));
    ui.add_space(6.0);
    ui.horizontal_top(|ui| {
        let modes = [
            GroupMode::Timeline,
            playlist,
            GroupMode::StartFirstAndEnter,
            GroupMode::StartFirstAndGoToNext,
            GroupMode::StartRandom,
        ];
        let now = modes
            .into_iter()
            .find(|item| chosen.iter().all(|c| is(mode(c), *item)));
        ui.vertical(|ui| {
            ui.set_width(190.0);
            for item in modes {
                let on = now == Some(item);
                if ui.radio(on, strings::group_mode(item).0).clicked() && !on {
                    set(view, chosen, |_| CueProperty::GroupMode { value: item });
                }
            }
        });
        ui.separator();
        ui.vertical(|ui| {
            let Some(now) = now else { return };
            let (name, about) = strings::group_mode(now);
            ui.label(RichText::new(name).strong());
            ui.add(egui::Label::new(RichText::new(about).color(view.look.dim)).wrap());
            if now != playlist {
                return;
            }
            ui.add_space(6.0);
            let playlist = |cue: &Cue| match cue.kind {
                CueKind::Group {
                    mode: GroupMode::Playlist { loop_, shuffle },
                    ..
                } => (loop_, shuffle),
                _ => (false, false),
            };
            if let Some(loop_) = tick(ui, chosen, strings::PLAYLIST_LOOP, |c| playlist(c).0) {
                set(view, chosen, |cue| CueProperty::GroupMode {
                    value: GroupMode::Playlist {
                        loop_,
                        shuffle: playlist(cue).1,
                    },
                });
            }
            let shuffle = tick(ui, chosen, strings::PLAYLIST_SHUFFLE, |c| playlist(c).1);
            if let Some(shuffle) = shuffle {
                set(view, chosen, |cue| CueProperty::GroupMode {
                    value: GroupMode::Playlist {
                        loop_: playlist(cue).0,
                        shuffle,
                    },
                });
            }
        });
    });
}

pub fn load_time(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.horizontal(|ui| {
        ui.label(strings::LOAD_TO);
        typed(
            ui,
            view,
            chosen,
            strings::LOAD_TO,
            |cue| match cue.kind {
                CueKind::Load { load_to_time, .. } if load_to_time < 0.0 => {
                    format!("-{}", times::precise(-load_to_time))
                }
                CueKind::Load { load_to_time, .. } => times::precise(load_to_time),
                _ => String::new(),
            },
            |_, cue, text| {
                let value = times::parse_signed(text).ok_or(strings::BAD_TIME)?;
                Ok(Some(cues::set(cue.id, CueProperty::LoadToTime { value })))
            },
            short,
        );
    });
    ui.label(RichText::new(strings::LOAD_TO_ABOUT).color(view.look.dim));
}

fn new_target(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let CueKind::Target { target, .. } = cue.kind else {
        return Ok(None);
    };
    let number = text.trim();
    let new = if number.is_empty() {
        None
    } else {
        let found = cues::by_number(store.workspace(), number).ok_or(strings::UNKNOWN_TARGET)?;
        if Some(found.id) == target {
            return Err(strings::NEW_TARGET_IS_TARGET);
        }
        if let Some(target) = target.and_then(|id| store.cue(id))
            && let Some(problem) = cues::target_problem(target, found)
        {
            return Err(problem);
        }
        Some(found.id)
    };
    Ok(cues::change(cue, |kind| {
        if let CueKind::Target { new_target, .. } = kind {
            *new_target = new;
        }
    }))
}

pub fn new_target_tab(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let store = &view.doc.store;
    let read = |cue: &Cue| match cue.kind {
        CueKind::Target { new_target, .. } => new_target,
        _ => None,
    };
    ui.horizontal(|ui| {
        ui.label(strings::NEW_TARGET);
        typed(
            ui,
            view,
            chosen,
            strings::NEW_TARGET,
            |cue| {
                read(cue)
                    .and_then(|id| store.cue(id)?.number.clone())
                    .unwrap_or_default()
            },
            new_target,
            short,
        );
        if let Some(cue) = chosen.same(read).flatten().and_then(|id| store.cue(id)) {
            ui.label(cues::label(store, cue).as_ref());
        }
    });
    ui.label(RichText::new(strings::NEW_TARGET_ABOUT).color(view.look.dim));
}

pub fn devamp(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let read = |cue: &Cue| match cue.kind {
        CueKind::Devamp {
            start_next_cue,
            stop_target_when_slice_ends,
            devamp_mode,
            ..
        } => (devamp_mode, start_next_cue, stop_target_when_slice_ends),
        _ => (DevampMode::CurrentSlice, false, false),
    };
    ui.horizontal(|ui| {
        label(ui, 60.0, strings::DEVAMP_LEAVES);
        let modes = [DevampMode::CurrentSlice, DevampMode::LoopingCue]
            .map(|m| (m, strings::devamp_mode(m).to_owned()));
        let now = chosen.same(|c| read(c).0);
        if let Some(to) = pick(ui, strings::DEVAMP_LEAVES, 220.0, now.as_ref(), &modes) {
            change(view, chosen, None, |kind| {
                if let CueKind::Devamp { devamp_mode, .. } = kind {
                    *devamp_mode = to;
                }
            });
        }
    });
    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
    if let Some(on) = tick(ui, chosen, strings::DEVAMP_START_NEXT, |c| read(c).1) {
        change(view, chosen, None, |kind| {
            if let CueKind::Devamp { start_next_cue, .. } = kind {
                *start_next_cue = on;
            }
        });
    }
    if let Some(on) = tick(ui, chosen, strings::DEVAMP_STOP, |c| read(c).2) {
        change(view, chosen, None, |kind| {
            if let CueKind::Devamp {
                stop_target_when_slice_ends,
                ..
            } = kind
            {
                *stop_target_when_slice_ends = on;
            }
        });
    }
}

/// A Text cue's Video FX tab: there are none yet, and it says so.
pub fn video_fx(ui: &mut Ui) {
    let look = crate::ui::theme::Look::from(ui);
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(strings::VIDEO_FX_NOTE)
                .font(crate::ui::controls::font(
                    crate::ui::controls::Size::Regular,
                ))
                .color(look.label_dim),
        )
        .wrap(),
    );
}
