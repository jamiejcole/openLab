// SPDX-License-Identifier: GPL-3.0-or-later

//! Triggers: what else starts the cue, what starting it does to others, and what a second trigger
//! does.

use eframe::egui::{self, Align2, Key, Modifiers, RichText, TextEdit, Ui, vec2};
use openlab_core::{
    ByteMatch, Command, Cue, CueId, CueKind, CueProperty, DuckOthers, FadeAndStopOthers, GroupMode,
    Hotkey, MidiCommand, MidiTrigger, OthersScope, SecondTrigger, TriggerChannel, Triggers,
    VoiceMessage, WallClockTrigger, Weekday, Weekdays,
};

use super::{Chosen, label, pick, set, short, tick, typed};
use crate::store::Store;
use crate::ui::actions;
use crate::ui::icons::{self, Icon};
use crate::ui::midi::{self, Wait};
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};

const LABELS: f32 = 84.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let left = |ui: &mut Ui, view: &mut View<'_>| {
        ui.vertical(|ui| {
            // Two cues cannot have one hotkey.
            if !chosen.many() {
                hotkey(ui, view, chosen.first());
            }
            midi_row(ui, view, chosen);
            clock(ui, view, chosen);
        });
    };
    let right = |ui: &mut Ui, view: &mut View<'_>| {
        ui.vertical(|ui| {
            ui.label(RichText::new(strings::WHEN_STARTS).color(view.look.dim));
            others(ui, view, chosen);
            duck(ui, view, chosen);
            ui.add_space(6.0);
            second(ui, view, chosen);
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

fn triggers(cue: &Cue, change: impl FnOnce(&mut Triggers)) -> CueProperty {
    let mut value = cue.triggers.clone();
    change(&mut value);
    CueProperty::Triggers { value }
}

fn set_triggers(cue: &Cue, change: impl FnOnce(&mut Triggers)) -> Command {
    cues::set(cue.id, triggers(cue, change))
}

fn hotkey(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::HOTKEY);
        let mut on = cue.triggers.hotkey_enabled;
        if named_check(ui, &mut on, strings::HOTKEY_ON) {
            let command =
                set_triggers(&view.win.sent.cue(view.out, cue), |t| t.hotkey_enabled = on);
            view.edit(command);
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
            let command = set_triggers(&view.win.sent.cue(view.out, cue), |t| {
                t.hotkey = None;
                t.hotkey_enabled = false;
            });
            view.edit(command);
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

/// Which face a time of day is shown on: 24 hours, or 12 with am or pm.
fn face(clock: &WallClockTrigger) -> Option<bool> {
    clock.twelve_hour.then_some(clock.hours >= 12)
}

fn clock(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut WallClockTrigger)| {
        set(view, chosen, |cue| {
            triggers(cue, |t| change(&mut t.wall_clock))
        });
    };
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::CLOCK);
        let now = chosen.same(|c| c.triggers.wall_clock.enabled);
        let mut on = now.unwrap_or(false);
        if named_check(ui, &mut on, strings::CLOCK_ON) {
            change(view, &|c| c.enabled = on);
        }
        typed(
            ui,
            view,
            chosen,
            strings::CLOCK,
            |cue| clock_text(&cue.triggers.wall_clock),
            clock_command,
            |text| {
                TextEdit::singleline(text)
                    .desired_width(84.0)
                    .align(Align2::CENTER_CENTER)
                    .margin(vec2(4.0, 3.0))
            },
        );
        // The same time on a 12-hour clock, am or pm, or on 24 hours.
        let faces = [
            (None, strings::CLOCK_24.to_owned()),
            (Some(false), strings::CLOCK_AM.to_owned()),
            (Some(true), strings::CLOCK_PM.to_owned()),
        ];
        let now = chosen.same(|c| face(&c.triggers.wall_clock));
        if let Some(to) = pick(ui, strings::CLOCK_FACE, 72.0, now.as_ref(), &faces) {
            change(view, &|c| {
                c.twelve_hour = to.is_some();
                c.hours = match to {
                    Some(true) if c.hours < 12 => c.hours + 12,
                    Some(false) if c.hours >= 12 => c.hours - 12,
                    _ => c.hours,
                };
            });
        }
    });
    ui.horizontal(|ui| {
        ui.add_space(LABELS + 8.0);
        ui.spacing_mut().item_spacing.x = 3.0;
        for day in Weekday::ALL {
            let on = chosen
                .iter()
                .all(|c| c.triggers.wall_clock.days.contains(day));
            let text = RichText::new(strings::weekday(day)).size(11.5);
            if ui.selectable_label(on, text).clicked() {
                change(view, &|c| {
                    let days = c.days.with(day, !on);
                    // With no day it could never start: the last one stays.
                    if days != Weekdays::NONE {
                        c.days = days;
                    }
                });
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

fn others(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut FadeAndStopOthers)| {
        set(view, chosen, |cue| {
            let mut value = cue.fade_and_stop_others;
            change(&mut value);
            CueProperty::FadeAndStopOthers { value }
        });
    };
    ui.horizontal(|ui| {
        let on = tick(ui, chosen, strings::FADE_OTHERS, |c| {
            c.fade_and_stop_others.enabled
        });
        if let Some(on) = on {
            change(view, &|f| f.enabled = on);
        }
        let enabled = chosen.iter().any(|c| c.fade_and_stop_others.enabled);
        ui.add_enabled_ui(enabled, |ui| {
            let scopes = [OthersScope::Peers, OthersScope::List, OthersScope::All]
                .map(|s| (s, strings::others(s).to_owned()));
            let now = chosen.same(|c| c.fade_and_stop_others.scope);
            if let Some(to) = pick(ui, strings::FADE_OTHERS_SCOPE, 84.0, now.as_ref(), &scopes) {
                change(view, &|f| f.scope = to);
            }
        });
        ui.label(strings::OVER);
        typed(
            ui,
            view,
            chosen,
            strings::FADE_OTHERS_TIME,
            |cue| times::precise(cue.fade_and_stop_others.duration),
            |_, cue, text| {
                let value = FadeAndStopOthers {
                    duration: seconds(text)?,
                    ..cue.fade_and_stop_others
                };
                let property = CueProperty::FadeAndStopOthers { value };
                Ok(Some(cues::set(cue.id, property)))
            },
            short,
        );
    });
}

fn duck(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let on = tick(ui, chosen, strings::DUCK_OTHERS, |c| c.duck_others.enabled);
    if let Some(enabled) = on {
        set(view, chosen, |cue| CueProperty::DuckOthers {
            value: DuckOthers {
                enabled,
                ..cue.duck_others
            },
        });
    }
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        ui.label(strings::DUCK_BY);
        typed(
            ui,
            view,
            chosen,
            strings::DUCK_LEVEL,
            |cue| format!("{} dB", cue.duck_others.db),
            |_, cue, text| {
                let number = text
                    .trim()
                    .to_ascii_lowercase()
                    .trim_end_matches("db")
                    .trim()
                    .replace('\u{2212}', "-")
                    .parse::<f64>()
                    .ok()
                    .filter(|db| db.is_finite())
                    .ok_or(strings::BAD_LEVEL)?;
                let value = DuckOthers {
                    db: number.clamp(openlab_core::SILENCE_DB, openlab_core::MAX_DB),
                    ..cue.duck_others
                };
                Ok(Some(cues::set(cue.id, CueProperty::DuckOthers { value })))
            },
            |text| short(text).desired_width(64.0),
        );
        ui.label(strings::OVER);
        typed(
            ui,
            view,
            chosen,
            strings::DUCK_TIME,
            |cue| times::precise(cue.duck_others.duration),
            |_, cue, text| {
                let value = DuckOthers {
                    duration: seconds(text)?,
                    ..cue.duck_others
                };
                Ok(Some(cues::set(cue.id, CueProperty::DuckOthers { value })))
            },
            short,
        );
    });
}

fn second(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let playlist = chosen.iter().all(|cue| {
        matches!(
            &cue.kind,
            CueKind::Group {
                mode: GroupMode::Playlist { .. },
                ..
            }
        )
    });
    ui.horizontal(|ui| {
        ui.label(strings::SECOND);
        let now = chosen.same(|c| c.second_trigger);
        let items: Vec<_> = [
            SecondTrigger::Nothing,
            SecondTrigger::Panic,
            SecondTrigger::Stop,
            SecondTrigger::HardStop,
            SecondTrigger::HardStopAndRestart,
            SecondTrigger::Devamp,
            SecondTrigger::PlayNext,
            SecondTrigger::PlayPrevious,
        ]
        .into_iter()
        .filter(|s| !s.playlist_only() || playlist || Some(*s) == now)
        .map(|s| (s, strings::second_trigger(s).to_owned()))
        .collect();
        if let Some(value) = pick(ui, strings::SECOND, 180.0, now.as_ref(), &items) {
            set(view, chosen, |_| CueProperty::SecondTrigger { value });
        }
    });
    let on = tick(ui, chosen, strings::SECOND_ON_RELEASE, |c| {
        c.second_trigger_on_release
    });
    if let Some(value) = on {
        set(view, chosen, |_| CueProperty::SecondTriggerOnRelease {
            value,
        });
    }
}

/// The commands a cue's trigger can be (pitch bend cannot).
const TRIGGER_COMMANDS: [MidiCommand; 6] = [
    MidiCommand::NoteOn,
    MidiCommand::NoteOff,
    MidiCommand::ProgramChange,
    MidiCommand::ControlChange,
    MidiCommand::KeyPressure,
    MidiCommand::ChannelPressure,
];

fn midi_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut MidiTrigger)| {
        set(view, chosen, |cue| triggers(cue, |t| change(&mut t.midi)));
    };
    let command = chosen.same(|c| c.triggers.midi.command);
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::MIDI_TRIGGER);
        let now = chosen.same(|c| c.triggers.midi.enabled);
        let mut on = now.unwrap_or(false);
        if named_check(ui, &mut on, strings::MIDI_TRIGGER_ON) {
            change(view, &|m| m.enabled = on);
        }
        let items = TRIGGER_COMMANDS.map(|c| (c, strings::midi_command(c).to_owned()));
        if let Some(to) = pick(
            ui,
            strings::MIDI_TRIGGER_MESSAGE,
            140.0,
            command.as_ref(),
            &items,
        ) {
            change(view, &|m| m.command = to);
        }
        for (which, name) in [
            (1, strings::MIDI_TRIGGER_BYTE_1),
            (2, strings::MIDI_TRIGGER_BYTE_2),
        ] {
            // A command with one data byte has no second.
            if which == 2 && command.is_some_and(|c| c.data_len() == 1) {
                continue;
            }
            let waiting = midi::waiting_for(view, &Wait::Trigger(ids(chosen)));
            if waiting {
                ui.label(strings::MIDI_WAITING);
                continue;
            }
            typed(
                ui,
                view,
                chosen,
                name,
                move |cue| {
                    let m = &cue.triggers.midi;
                    (if which == 1 { m.byte1 } else { m.byte2 }).to_string()
                },
                move |_, cue, text| {
                    let found = midi::byte_match(text).ok_or(strings::MIDI_BYTE_REFUSED)?;
                    Ok(Some(set_triggers(cue, |t| {
                        if which == 1 {
                            t.midi.byte1 = found;
                        } else {
                            t.midi.byte2 = found;
                        }
                    })))
                },
                |text| short(text).desired_width(56.0),
            );
        }
        let waiting = midi::waiting_for(view, &Wait::Trigger(ids(chosen)));
        let text = if waiting {
            strings::MIDI_WAITING
        } else {
            strings::MIDI_CAPTURE
        };
        let button = egui::Button::selectable(waiting, text).min_size(vec2(86.0, 22.0));
        let response = ui.add(button);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, strings::MIDI_CAPTURE)
        });
        if response.clicked() {
            response.surrender_focus();
            if waiting {
                midi::end(view);
            } else {
                midi::begin(view, Wait::Trigger(ids(chosen)));
            }
        }
    });
    ui.horizontal(|ui| {
        ui.add_space(LABELS + 8.0);
        let workspace = view.doc.store.workspace().settings.midi_controls.channel;
        let mut items = vec![
            (
                TriggerChannel::Workspace,
                strings::midi_workspace_channel(workspace),
            ),
            (TriggerChannel::Any, strings::MIDI_ANY_CHANNEL.to_owned()),
        ];
        items.extend((1..=16u8).map(|n| (TriggerChannel::Channel(n), format!("{n}"))));
        let now = chosen.same(|c| c.triggers.midi.channel);
        if let Some(to) = pick(
            ui,
            strings::MIDI_TRIGGER_CHANNEL,
            170.0,
            now.as_ref(),
            &items,
        ) {
            change(view, &|m| m.channel = to);
        }
        if let Some(command) = command {
            ui.label(
                RichText::new(strings::midi_byte_1(command))
                    .size(12.0)
                    .color(view.look.dim),
            );
            if let Some(second) = strings::midi_byte_2(command) {
                ui.label(RichText::new(second).size(12.0).color(view.look.dim));
            }
        }
    });
}

fn ids(chosen: Chosen<'_>) -> Vec<CueId> {
    chosen.iter().map(|c| c.id).collect()
}

/// A message a capture took becomes the trigger of the cues it was for: its command, channel and
/// data, switched on.
pub fn captured(view: &mut View<'_>, cues_for: &[CueId], message: VoiceMessage) {
    if !message.command.triggers() {
        view.out
            .push(Do::Say(strings::MIDI_TRIGGER_UNUSABLE.to_owned()));
        return;
    }
    let commands = cues_for
        .iter()
        .filter_map(|id| view.doc.store.cue(*id))
        .map(|cue| {
            set_triggers(&view.win.sent.cue(view.out, cue), |t| {
                t.midi.command = message.command;
                t.midi.channel = TriggerChannel::Channel(message.channel);
                t.midi.byte1 = ByteMatch::Is(message.data1);
                if message.command.data_len() == 2 {
                    t.midi.byte2 = ByteMatch::Is(message.data2);
                }
                t.midi.enabled = true;
            })
        })
        .collect();
    if let Some(command) = cues::all(commands) {
        view.edit(command);
    }
}
