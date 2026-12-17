// SPDX-License-Identifier: GPL-3.0-or-later

//! Triggers: what else starts the cue, what starting it does to others, and what a second trigger
//! does.

use eframe::egui::{self, Align2, ComboBox, Key, Modifiers, RichText, TextEdit, Ui, vec2};
use openlab_core::{
    Command, Cue, CueKind, CueProperty, DuckOthers, FadeAndStopOthers, GroupMode, Hotkey,
    OthersScope, SecondTrigger, Triggers, WallClockTrigger, Weekday, Weekdays,
};

use super::{label, short, typed};
use crate::store::Store;
use crate::ui::actions;
use crate::ui::icons::{self, Icon};
use crate::ui::window::View;
use crate::{cues, strings, times};

const LABELS: f32 = 84.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let left = |ui: &mut Ui, view: &mut View<'_>| {
        ui.vertical(|ui| {
            hotkey(ui, view, cue);
            clock(ui, view, cue);
        });
    };
    let right = |ui: &mut Ui, view: &mut View<'_>| {
        ui.vertical(|ui| {
            ui.label(RichText::new(strings::WHEN_STARTS).color(view.look.dim));
            others(ui, view, cue);
            duck(ui, view, cue);
            ui.add_space(6.0);
            second(ui, view, cue);
        });
    };
    if ui.available_width() < 780.0 {
        left(ui, view);
        ui.add_space(8.0);
        right(ui, view);
    } else {
        ui.horizontal_top(|ui| {
            left(ui, view);
            ui.separator();
            right(ui, view);
        });
    }
}

fn set_triggers(cue: &Cue, change: impl FnOnce(&mut Triggers)) -> Command {
    let mut value = cue.triggers.clone();
    change(&mut value);
    cues::set(cue.id, CueProperty::Triggers { value })
}

fn hotkey(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::HOTKEY);
        let mut on = cue.triggers.hotkey_enabled;
        if named_check(ui, &mut on, strings::HOTKEY_ON) {
            view.edit(set_triggers(cue, |t| t.hotkey_enabled = on));
        }
        let recording = view.win.inspector.recording == Some(cue.id);
        let text = if recording {
            RichText::new(strings::HOTKEY_PRESS).color(view.look.blue)
        } else {
            match &cue.triggers.hotkey {
                Some(key) if cue.triggers.hotkey_enabled => RichText::new(strings::hotkey(key)),
                Some(key) => RichText::new(strings::hotkey(key)).color(view.look.dim),
                None => RichText::new(strings::HOTKEY_NONE).color(view.look.dim),
            }
        };
        let button = egui::Button::new(text).min_size(vec2(116.0, 22.0));
        let response = ui.add(button);
        response.widget_info(|| {
            let said = if recording {
                strings::HOTKEY_PRESS
            } else {
                strings::HOTKEY_SET
            };
            egui::WidgetInfo::labeled(egui::Role::Button, true, said)
        });
        if response.clicked() {
            // No widget keeps the caret, or the key would be typed there too.
            response.surrender_focus();
            view.win.inspector.recording = (!recording).then_some(cue.id);
        } else if recording && response.clicked_elsewhere() {
            view.win.inspector.recording = None;
        }
        if cue.triggers.hotkey.is_some()
            && icons::button(
                ui,
                Icon::Close,
                vec2(22.0, 22.0),
                strings::HOTKEY_CLEAR,
                false,
            )
            .clicked()
        {
            view.edit(set_triggers(cue, |t| {
                t.hotkey = None;
                t.hotkey_enabled = false;
            }));
        }
    });
}

/// The edit that makes a pressed key the cue's hotkey, or why it cannot be.
pub fn record(store: &Store, cue: &Cue, key: Option<Hotkey>) -> Result<Command, &'static str> {
    let key = key.ok_or(strings::HOTKEY_UNUSABLE)?;
    if ["escape", "up", "down", "left", "right"].contains(&key.key.as_str()) {
        return Err(strings::HOTKEY_RESERVED);
    }
    if store.workspace().settings.hotkeys.action_of(&key).is_some() {
        return Err(strings::HOTKEY_WORKSPACE);
    }
    if is_menu_key(&key) {
        return Err(strings::HOTKEY_MENU);
    }
    let mut others = store.workspace().cues_with_hotkey(&key);
    others.retain(|id| *id != cue.id);
    if !others.is_empty() {
        return Err(strings::HOTKEY_TAKEN);
    }
    Ok(set_triggers(cue, |t| {
        t.hotkey = Some(key);
        t.hotkey_enabled = true;
    }))
}

fn is_menu_key(key: &Hotkey) -> bool {
    let m = key.modifiers;
    let modifiers = Modifiers {
        alt: m.alt,
        shift: m.shift,
        command: m.command,
        ..Modifiers::NONE
    };
    let found = Key::ALL.iter().find(|k| {
        super::super::keys::hotkey(**k, Modifiers::NONE).is_some_and(|h| h.key == key.key)
    });
    // The digits belong to the cue types, whatever their order.
    let toolbox = actions::toolbox(&[]);
    m.command && matches!(key.key.as_str(), "x" | "c" | "v")
        || found.is_some_and(|k| actions::of_key(modifiers, *k, None, &toolbox).is_some())
}

/// A tick box with no words beside it; `name` is for screen readers.
fn named_check(ui: &mut Ui, on: &mut bool, name: &str) -> bool {
    let response = ui.add(egui::Checkbox::without_text(on));
    let now = *on;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, now, name));
    response.changed()
}

fn clock(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let now = &cue.triggers.wall_clock;
    let set =
        |change: &dyn Fn(&mut WallClockTrigger)| set_triggers(cue, |t| change(&mut t.wall_clock));
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::CLOCK);
        let mut on = now.enabled;
        if named_check(ui, &mut on, strings::CLOCK_ON) {
            view.edit(set(&|c| c.enabled = on));
        }
        typed(
            ui,
            view,
            cue,
            strings::CLOCK,
            &clock_text(now),
            clock_command,
            |text| {
                TextEdit::singleline(text)
                    .desired_width(84.0)
                    .align(Align2::CENTER_CENTER)
                    .margin(vec2(4.0, 3.0))
            },
        );
        // The same time on a 12-hour clock, am or pm, or on 24 hours.
        let half = |pm: bool| match (pm, now.hours) {
            (true, h) if h < 12 => h + 12,
            (false, h) if h >= 12 => h - 12,
            (_, h) => h,
        };
        let face = if !now.twelve_hour {
            strings::CLOCK_24
        } else if now.hours < 12 {
            strings::CLOCK_AM
        } else {
            strings::CLOCK_PM
        };
        ComboBox::from_id_salt("clock-face")
            .width(72.0)
            .selected_text(face)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(!now.twelve_hour, strings::CLOCK_24)
                    .clicked()
                {
                    view.edit(set(&|c| c.twelve_hour = false));
                }
                for (pm, name) in [(false, strings::CLOCK_AM), (true, strings::CLOCK_PM)] {
                    let on = now.twelve_hour && pm == (now.hours >= 12);
                    if ui.selectable_label(on, name).clicked() {
                        view.edit(set(&|c| {
                            c.twelve_hour = true;
                            c.hours = half(pm);
                        }));
                    }
                }
            });
    });
    ui.horizontal(|ui| {
        ui.add_space(LABELS + 8.0);
        ui.spacing_mut().item_spacing.x = 3.0;
        for day in Weekday::ALL {
            let on = now.days.contains(day);
            let text = RichText::new(strings::weekday(day)).size(11.5);
            if ui.selectable_label(on, text).clicked() {
                let days = now.days.with(day, !on);
                // With no day it could never start: the last one stays.
                if days != Weekdays::NONE {
                    view.edit(set(&|c| c.days = days));
                }
            }
        }
    });
}

fn clock_text(clock: &WallClockTrigger) -> String {
    let hours = if clock.twelve_hour {
        match clock.hours % 12 {
            0 => 12,
            h => h,
        }
    } else {
        clock.hours
    };
    format!("{hours:02}:{:02}:{:02}", clock.minutes, clock.seconds)
}

fn clock_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let now = &cue.triggers.wall_clock;
    if text == clock_text(now) {
        return Ok(None);
    }
    let parts: Option<Vec<u8>> = text
        .trim()
        .split([':', '.'])
        .map(|p| p.trim().parse().ok())
        .collect();
    let (mut hours, minutes, seconds) = match parts.as_deref() {
        Some([h]) => (*h, 0, 0),
        Some([h, m]) => (*h, *m, 0),
        Some([h, m, s]) => (*h, *m, *s),
        _ => return Err(strings::BAD_CLOCK),
    };
    if hours > 23 || minutes > 59 || seconds > 59 {
        return Err(strings::BAD_CLOCK);
    }
    // On a 12-hour face an hour past 12 says which half it means; another keeps the half shown.
    if now.twelve_hour && hours <= 12 {
        hours = hours % 12 + if now.hours >= 12 { 12 } else { 0 };
    }
    Ok(Some(set_triggers(cue, |t| {
        t.wall_clock = WallClockTrigger {
            enabled: true,
            hours,
            minutes,
            seconds,
            ..t.wall_clock.clone()
        };
    })))
}

/// A time typed for one of the cue's own durations.
fn seconds(text: &str) -> Result<f64, &'static str> {
    times::parse(text).ok_or(strings::BAD_TIME)
}

fn others(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let now = &cue.fade_and_stop_others;
    ui.horizontal(|ui| {
        let mut on = now.enabled;
        let change = |change: &dyn Fn(&mut FadeAndStopOthers)| {
            let mut value = now.clone();
            change(&mut value);
            cues::set(cue.id, CueProperty::FadeAndStopOthers { value })
        };
        if ui.checkbox(&mut on, strings::FADE_OTHERS).changed() {
            view.edit(change(&|f| f.enabled = on));
        }
        ui.add_enabled_ui(now.enabled, |ui| {
            let mut scope = now.scope;
            ComboBox::from_id_salt("others")
                .width(84.0)
                .selected_text(strings::others(scope))
                .show_ui(ui, |ui| {
                    for s in [OthersScope::Peers, OthersScope::List, OthersScope::All] {
                        ui.selectable_value(&mut scope, s, strings::others(s));
                    }
                });
            if scope != now.scope {
                view.edit(change(&|f| f.scope = scope));
            }
        });
        ui.label(strings::OVER);
        let shown = times::precise(now.duration);
        typed(
            ui,
            view,
            cue,
            strings::FADE_OTHERS_TIME,
            &shown,
            |_, cue, text| {
                let now = &cue.fade_and_stop_others;
                if text == times::precise(now.duration) {
                    return Ok(None);
                }
                let value = FadeAndStopOthers {
                    duration: seconds(text)?,
                    ..now.clone()
                };
                Ok(Some(cues::set(
                    cue.id,
                    CueProperty::FadeAndStopOthers { value },
                )))
            },
            short,
        );
    });
}

fn duck(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let now = &cue.duck_others;
    let mut on = now.enabled;
    if ui.checkbox(&mut on, strings::DUCK_OTHERS).changed() {
        let value = DuckOthers {
            enabled: on,
            ..now.clone()
        };
        view.edit(cues::set(cue.id, CueProperty::DuckOthers { value }));
    }
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        ui.label(strings::DUCK_BY);
        let shown = format!("{} dB", now.db);
        typed(
            ui,
            view,
            cue,
            strings::DUCK_LEVEL,
            &shown,
            |_, cue, text| {
                let now = &cue.duck_others;
                let text = text.trim();
                let number = text
                    .to_ascii_lowercase()
                    .trim_end_matches("db")
                    .trim()
                    .replace('\u{2212}', "-")
                    .parse::<f64>()
                    .ok()
                    .filter(|db| db.is_finite())
                    .ok_or(strings::BAD_LEVEL)?;
                let db = number.clamp(openlab_core::SILENCE_DB, openlab_core::MAX_DB);
                #[allow(clippy::float_cmp)]
                let same = db == now.db;
                Ok((!same).then(|| {
                    let value = DuckOthers { db, ..now.clone() };
                    cues::set(cue.id, CueProperty::DuckOthers { value })
                }))
            },
            |text| short(text).desired_width(64.0),
        );
        ui.label(strings::OVER);
        let shown = times::precise(now.duration);
        typed(
            ui,
            view,
            cue,
            strings::DUCK_TIME,
            &shown,
            |_, cue, text| {
                let now = &cue.duck_others;
                if text == times::precise(now.duration) {
                    return Ok(None);
                }
                let value = DuckOthers {
                    duration: seconds(text)?,
                    ..now.clone()
                };
                Ok(Some(cues::set(cue.id, CueProperty::DuckOthers { value })))
            },
            short,
        );
    });
}

fn second(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let playlist = matches!(
        &cue.kind,
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            ..
        }
    );
    ui.horizontal(|ui| {
        ui.label(strings::SECOND);
        let mut now = cue.second_trigger;
        ComboBox::from_id_salt("second-trigger")
            .width(180.0)
            .selected_text(strings::second_trigger(now))
            .show_ui(ui, |ui| {
                for s in [
                    SecondTrigger::Nothing,
                    SecondTrigger::Panic,
                    SecondTrigger::Stop,
                    SecondTrigger::HardStop,
                    SecondTrigger::HardStopAndRestart,
                    SecondTrigger::Devamp,
                    SecondTrigger::PlayNext,
                    SecondTrigger::PlayPrevious,
                ] {
                    if !s.playlist_only() || playlist || s == cue.second_trigger {
                        ui.selectable_value(&mut now, s, strings::second_trigger(s));
                    }
                }
            });
        if now != cue.second_trigger {
            view.edit(cues::set(cue.id, CueProperty::SecondTrigger { value: now }));
        }
    });
    let mut value = cue.second_trigger_on_release;
    if ui
        .checkbox(&mut value, strings::SECOND_ON_RELEASE)
        .changed()
    {
        view.edit(cues::set(
            cue.id,
            CueProperty::SecondTriggerOnRelease { value },
        ));
    }
}
