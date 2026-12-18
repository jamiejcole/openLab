// SPDX-License-Identifier: GPL-3.0-or-later

//! The small tabs: a Group's mode, a Load cue's time, a Target cue's new target and a Devamp
//! cue's settings.

use eframe::egui::{self, FontId, RichText, Ui};
use openlab_core::{Command, Cue, CueKind, CueProperty, DevampMode, GroupMode};

use super::{Chosen, change, pick_sized, popup_width, set, short, tick_sized, typed};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::theme::Look;
use crate::ui::window::View;
use crate::{cues, strings, times};

/// The weight the macOS app gives a mode's name; the regular face until the theme has a bold one.
fn bold(size: f32) -> FontId {
    FontId::proportional(size)
}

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
    let look = view.look;
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.add(
        egui::Label::new(
            RichText::new(strings::MODE_ABOUT)
                .font(ctl::font(Size::Small))
                .color(look.text),
        )
        .wrap(),
    );
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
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
            ui.spacing_mut().item_spacing.y = 6.0;
            for item in modes {
                let on = now == Some(item);
                if ctl::radio(ui, on, strings::group_mode(item).0).clicked() && !on {
                    set(view, chosen, |_| CueProperty::GroupMode { value: item });
                }
            }
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.set_max_width(320.0);
            let Some(now) = now else { return };
            let (name, about) = strings::group_mode(now);
            ui.label(
                RichText::new(name)
                    .font(bold(Size::Small.font()))
                    .color(look.text),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(about)
                        .font(ctl::font(Size::Small))
                        .color(look.label_dim),
                )
                .wrap(),
            );
            if now != playlist {
                return;
            }
            let playlist = |cue: &Cue| match cue.kind {
                CueKind::Group {
                    mode: GroupMode::Playlist { loop_, shuffle },
                    ..
                } => (loop_, shuffle),
                _ => (false, false),
            };
            let looped = |c: &Cue| playlist(c).0;
            if let Some(loop_) =
                tick_sized(ui, chosen, strings::PLAYLIST_LOOP, Size::Regular, looped)
            {
                set(view, chosen, |cue| CueProperty::GroupMode {
                    value: GroupMode::Playlist {
                        loop_,
                        shuffle: playlist(cue).1,
                    },
                });
            }
            let shuffled = |c: &Cue| playlist(c).1;
            let shuffle = tick_sized(
                ui,
                chosen,
                strings::PLAYLIST_SHUFFLE,
                Size::Regular,
                shuffled,
            );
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

/// A row's words over its control, small and in the secondary colour, as the macOS app stacks
/// its simple tabs.
fn above(ui: &mut Ui, text: &str) {
    let look = Look::from(ui);
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
    ui.add_space(2.0 - ui.spacing().item_spacing.y);
}

pub fn load_time(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.spacing_mut().item_spacing.y = 8.0;
    above(ui, strings::LOAD_TO);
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
        |text| short(text).desired_width(130.0),
    );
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
    ui.spacing_mut().item_spacing.y = 8.0;
    above(ui, strings::NEW_TARGET);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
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
            |text| short(text).desired_width(80.0),
        );
        let look = view.look;
        let about = ctl::truncated(
            ui,
            strings::NEW_TARGET_ABOUT,
            Size::Regular,
            ui.available_width(),
            look.label_dim,
        );
        ui.label(about);
    });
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
    ui.spacing_mut().item_spacing.y = 8.0;
    above(ui, strings::DEVAMP_LEAVES);
    let modes = [DevampMode::CurrentSlice, DevampMode::LoopingCue]
        .map(|m| (m, strings::devamp_mode(m).to_owned()));
    let now = chosen.same(|c| read(c).0);
    let width = popup_width(ui, modes.iter().map(|m| m.1.as_str()), Size::Regular);
    let picked = pick_sized(
        ui,
        strings::DEVAMP_LEAVES,
        width,
        Size::Regular,
        now.as_ref(),
        &modes,
    );
    if let Some(to) = picked {
        change(view, chosen, None, |kind| {
            if let CueKind::Devamp { devamp_mode, .. } = kind {
                *devamp_mode = to;
            }
        });
    }
    if let Some(on) = tick_sized(ui, chosen, strings::DEVAMP_START_NEXT, Size::Regular, |c| {
        read(c).1
    }) {
        change(view, chosen, None, |kind| {
            if let CueKind::Devamp { start_next_cue, .. } = kind {
                *start_next_cue = on;
            }
        });
    }
    if let Some(on) = tick_sized(ui, chosen, strings::DEVAMP_STOP, Size::Regular, |c| {
        read(c).2
    }) {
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
