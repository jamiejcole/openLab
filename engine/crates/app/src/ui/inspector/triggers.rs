// SPDX-License-Identifier: GPL-3.0-or-later

//! Triggers: what else starts the cue, what starting it does to others, and what a second trigger
//! does.

use eframe::egui::{self, Align, Key, Layout, Modifiers, Rect, Sense, Ui, UiBuilder, vec2};
use openlab_core::{
    ByteMatch, Command, Cue, CueId, CueKind, CueProperty, DuckOthers, FadeAndStopOthers, GroupMode,
    Hotkey, MidiCommand, MidiTrigger, OthersScope, SecondTrigger, TriggerChannel,
    TriggerTimeFormat, Triggers, VoiceMessage, WallClockTrigger, Weekday, Weekdays,
};

use super::{Chosen, Entry, entry, label_at, label_sized, pick_sized, popup_width, set, tick_told};
use crate::store::Store;
use crate::strings::timecode as words;
use crate::ui::actions;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::midi::{self, Wait};
use crate::ui::theme::Look;
use crate::ui::window::{Do, View};
use crate::{cues, lists, strings, timecode, times};

/// The height of a row's line: a regular control's.
const LINE: f32 = 24.0;
/// A line of small controls, and one of a box or words alone: each line is as high as what is in
/// it, as the Mac's, so the least window shows every row.
const SMALL_LINE: f32 = 20.0;
const TICK_LINE: f32 = 16.0;
const WORDS_LINE: f32 = 14.0;
/// Between the controls of a row.
const GAP: f32 = 6.0;
/// Between the columns and the rule.
const COLUMN_GAP: f32 = 12.0;
/// The time and level fields of the right column.
const TIME_FIELD: f32 = 80.0;
const DB_FIELD: f32 = 52.0;
/// The tail of a wrapped row on the right starts this far in.
const RIGHT_INDENT: f32 = 20.0;

/// What the tab measures before it draws: the left labels' width, and whether its rows wrap; and
/// whether it is a cart's own, whose words are not a cue's.
struct Plan {
    labels: f32,
    wrapped: bool,
    cart: bool,
}

impl Plan {
    fn when_starts(&self) -> &'static str {
        if self.cart {
            strings::WHEN_CART_STARTS
        } else {
            strings::WHEN_STARTS
        }
    }

    fn scopes(&self) -> [(OthersScope, String); 3] {
        let words = if self.cart {
            strings::cart_others
        } else {
            strings::others
        };
        SCOPES.map(|s| (s, words(s).to_owned()))
    }

    fn duck_words(&self, boost: bool) -> &'static str {
        match (self.cart, boost) {
            (true, true) => strings::BOOST_CART_OTHERS,
            (true, false) => strings::DUCK_CART_OTHERS,
            (false, true) => strings::BOOST_OTHERS,
            (false, false) => strings::DUCK_OTHERS,
        }
    }

    /// What the boxes about other cues do for a cart, which plays nothing by itself.
    fn others_tip(&self) -> Option<&'static str> {
        self.cart.then_some(strings::CART_ONLY_LOADS)
    }

    /// The height of a line with `alone` on it when the rows wrap, else beside a regular control.
    fn line(&self, alone: f32) -> f32 {
        if self.wrapped { alone } else { LINE }
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let labels = [
        strings::TRIGGERS_HOTKEY,
        strings::TRIGGERS_MIDI,
        strings::TRIGGERS_CLOCK,
        words::TRIGGER,
    ]
    .iter()
    .map(|t| ctl::text_width(ui, t, Size::Small).ceil())
    .fold(0.0, f32::max);
    let mut plan = Plan {
        labels,
        wrapped: false,
        cart: !chosen.many()
            && view
                .doc
                .store
                .list(lists::of(chosen.first().id))
                .is_some_and(|l| l.is_cart()),
    };
    // One line a row where the tab is wide enough; else each row's tail goes under it.
    let wide = left_width(ui, view, chosen, &plan)
        + 2.0 * COLUMN_GAP
        + 1.0
        + right_width(ui, chosen, &plan);
    plan.wrapped = ui.available_width() < wide;
    let top = ui.cursor().top();
    let row = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(COLUMN_GAP, 10.0);
        let left = ui
            .vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(GAP, 10.0);
                // Two cues cannot have one hotkey.
                hotkey(ui, view, chosen, &plan);
                midi_row(ui, view, chosen, &plan);
                clock(ui, view, chosen, &plan);
                timecode_row(ui, view, chosen, &plan);
            })
            .response
            .rect;
        let (rule, _) = ui.allocate_exact_size(vec2(1.0, 1.0), Sense::hover());
        let right = ui
            .vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                right_column(ui, view, chosen, &plan);
            })
            .response
            .rect;
        (rule.left(), left.bottom().max(right.bottom()))
    });
    let (x, bottom) = row.inner;
    let look = Look::from(ui);
    ui.painter().rect_filled(
        Rect::from_min_max(egui::pos2(x, top), egui::pos2(x + 1.0, bottom)),
        0.0,
        look.line,
    );
    view.win.inspector.triggers_height = bottom - top;
}

/// A cell of a row: `width` wide and the row's line high, its control `height` high in its middle.
fn cell<R>(ui: &mut Ui, width: f32, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    cell_in(ui, LINE, width, height, add)
}

/// A cell of a line of another height.
fn cell_in<R>(
    ui: &mut Ui,
    line: f32,
    width: f32,
    height: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(vec2(width, line), Sense::hover());
    let inner = Rect::from_center_size(rect.center(), vec2(width, height));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        add,
    )
    .inner
}

/// A small secondary word of a row.
fn word(ui: &mut Ui, line: f32, text: &str) {
    let width = ctl::text_width(ui, text, Size::Small).ceil();
    label_sized(ui, width, text, line);
}

fn word_width(ui: &Ui, text: &str) -> f32 {
    ctl::text_width(ui, text, Size::Small).ceil()
}

/// A box with no title; `name` is for screen readers.
fn bare_check(ui: &mut Ui, tick: ctl::Tick, name: &str) -> egui::Response {
    let response = cell(ui, 16.0, 16.0, |ui| ctl::check(ui, tick, "", Size::Regular));
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, tick != ctl::Tick::Off, name)
    });
    response.on_hover_text(name)
}

fn tick_of(now: Option<bool>) -> ctl::Tick {
    match now {
        None => ctl::Tick::Mixed,
        Some(true) => ctl::Tick::On,
        Some(false) => ctl::Tick::Off,
    }
}

/// A row: its head, then its tail on the same line, or on a line of its own `indent` in.
fn wrapping(
    ui: &mut Ui,
    view: &mut View<'_>,
    wrapped: bool,
    indent: f32,
    head: impl FnOnce(&mut Ui, &mut View<'_>),
    tail: impl FnOnce(&mut Ui, &mut View<'_>),
) {
    if wrapped {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal_top(|ui| head(ui, view));
            ui.horizontal_top(|ui| {
                ui.add_space((indent - ui.spacing().item_spacing.x).max(0.0));
                tail(ui, view);
            });
        });
    } else {
        ui.horizontal_top(|ui| {
            head(ui, view);
            tail(ui, view);
        });
    }
}

fn hotkey_text(view: &View<'_>, cue: Option<&Cue>) -> (String, bool) {
    let Some(cue) = cue else {
        return (String::new(), false);
    };
    if view.win.inspector.recording == Some(cue.id) {
        return (strings::HOTKEY_PRESS.to_owned(), true);
    }
    match &cue.triggers.hotkey {
        Some(key) => (strings::hotkey(key), true),
        None => (String::new(), false),
    }
}

fn hotkey(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let one = (!chosen.many()).then(|| chosen.first());
    // A type's template keeps no hotkey: the engine refuses one, and a new cue starts without.
    let template = view.win.inspector.template.is_some();
    ui.horizontal_top(|ui| {
        label_at(ui, plan.labels, strings::TRIGGERS_HOTKEY, LINE, false);
        if template {
            ui.disable();
        }
        let now = chosen.same(|c| c.triggers.hotkey_enabled);
        if bare_check(ui, tick_of(now), strings::HOTKEY_ON).clicked() {
            let on = now != Some(true);
            set(view, chosen, |cue| triggers(cue, |t| t.hotkey_enabled = on));
        }
        let (text, shown) = hotkey_text(view, one);
        let look = view.look;
        let recording = one.is_some_and(|c| view.win.inspector.recording == Some(c.id));
        let field_on = one.is_some() && ui.is_enabled();
        let response = ui
            .add_enabled_ui(one.is_some(), |ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(100.0, LINE), Sense::click());
                ctl::field_bezel(ui.painter(), rect, Size::Regular, recording, &look);
                let (words, colour) = if shown {
                    let on = one.is_some_and(|c| c.triggers.hotkey_enabled) || recording;
                    (text.as_str(), ctl::ink(&look, on && ui.is_enabled()))
                } else {
                    // The hint's ink, as an empty text box's.
                    let on = field_on && one.is_some_and(|c| c.triggers.hotkey_enabled);
                    let hint = if on { look.label_dim } else { look.faint };
                    (strings::HOTKEY_NONE, hint)
                };
                let galley = ctl::truncated(ui, words, Size::Regular, rect.width() - 12.0, colour);
                ui.painter().galley(
                    egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0).round(),
                    galley,
                    colour,
                );
                response
            })
            .inner;
        response.widget_info(|| {
            let said = if recording {
                strings::HOTKEY_PRESS
            } else {
                strings::HOTKEY_SET
            };
            egui::WidgetInfo::labeled(egui::Role::Button, field_on, said)
        });
        if let Some(cue) = one {
            if response.clicked() {
                // No widget keeps the caret, or the key would be typed there too.
                response.surrender_focus();
                view.win.inspector.recording = (!recording).then_some(cue.id);
            } else if recording && response.clicked_elsewhere() {
                view.win.inspector.recording = None;
            }
        }
        let has = one.is_some_and(|c| c.triggers.hotkey.is_some());
        let clear = ui
            .add_enabled_ui(has, |ui| {
                ctl::Button::new(strings::HOTKEY_CLEAR_BUTTON).show(ui)
            })
            .inner;
        clear.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, has, strings::HOTKEY_CLEAR)
        });
        if clear.clicked()
            && let Some(cue) = one
        {
            let command = set_triggers(&view.win.sent.cue(view.out, cue), |t| {
                t.hotkey = None;
                t.hotkey_enabled = false;
            });
            view.edit(command);
        }
        if view.win.inspector.recording.is_some() {
            view.win.inspector.recording_pass = super::pass_of(ui.ctx());
        }
    });
}

fn left_width(ui: &Ui, view: &View<'_>, chosen: Chosen<'_>, plan: &Plan) -> f32 {
    let lead = plan.labels + GAP + 16.0 + GAP;
    let hotkey = 100.0 + GAP + ctl::Button::new(strings::HOTKEY_CLEAR_BUTTON).fitting(ui).x;
    let (head, tail) = midi_widths(ui, view, chosen);
    let (clock_head, clock_tail) = clock_widths(ui, chosen);
    let (code_head, code_tail) = timecode_widths(ui);
    lead + hotkey
        .max(head + GAP + tail)
        .max(clock_head + GAP + clock_tail)
        .max(code_head + GAP + code_tail)
}

fn right_width(ui: &Ui, chosen: Chosen<'_>, plan: &Plan) -> f32 {
    let check = |t: &str| 16.0 + 6.0 + ctl::text_width(ui, t, Size::Regular).ceil();
    let scopes = plan.scopes();
    let scopes = popup_width(ui, scopes.iter().map(|(_, t)| t.as_str()), Size::Small);
    let fade = check(strings::FADE_OTHERS)
        + GAP
        + scopes
        + GAP
        + word_width(ui, strings::OVER)
        + GAP
        + TIME_FIELD;
    let duck = check(plan.duck_words(false));
    let by = RIGHT_INDENT
        + word_width(ui, strings::DUCK_BY)
        + GAP
        + DB_FIELD
        + GAP
        + word_width(ui, strings::DUCK_DB_OVER)
        + GAP
        + TIME_FIELD;
    let second = word_width(ui, strings::SECOND) + GAP + second_width(ui, chosen);
    fade.max(duck).max(by).max(second)
}

const SCOPES: [OthersScope; 3] = [OthersScope::Peers, OthersScope::List, OthersScope::All];

fn right_column(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    caption_line(ui, plan.when_starts());
    others(ui, view, chosen, plan);
    duck(ui, view, chosen, plan);
    ui.add_space(12.0 - GAP);
    second(ui, view, chosen, plan);
}

/// A secondary line of words in the small font.
fn caption_line(ui: &mut Ui, text: &str) {
    let look = Look::from(ui);
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
}

fn triggers(cue: &Cue, change: impl FnOnce(&mut Triggers)) -> CueProperty {
    let mut value = cue.triggers.clone();
    change(&mut value);
    CueProperty::Triggers { value }
}

fn set_triggers(cue: &Cue, change: impl FnOnce(&mut Triggers)) -> Command {
    cues::set(cue.id, triggers(cue, change))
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
    // A key starts one thing: a list's or cart's is refused to a cue, and a cue's to a list.
    let mut others = store.workspace().lists_with_hotkey(&key);
    others.retain(|id| *id != lists::of(cue.id));
    if !others.is_empty() {
        return Err(strings::HOTKEY_TAKEN_LIST);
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

/// Which face a time of day is shown on: 24 hours, or 12 with am or pm.
fn face(clock: &WallClockTrigger) -> Option<bool> {
    clock.twelve_hour.then_some(clock.hours >= 12)
}

/// The time as the field shows it: `19:25:00` on 24 hours, `7:25:00` on 12 (its pop-up says which
/// half of the day).
fn clock_text(clock: &WallClockTrigger) -> String {
    let (minutes, seconds) = (clock.minutes, clock.seconds);
    if clock.twelve_hour {
        let hours = match clock.hours % 12 {
            0 => 12,
            h => h,
        };
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{:02}:{minutes:02}:{seconds:02}", clock.hours)
    }
}

/// The time of day typed, read from the right: `10:30` is ten minutes thirty past midnight, `5`
/// five seconds past. On a 12-hour face the hour is 0 to 12 and keeps the half shown.
fn clock_typed(text: &str, now: &WallClockTrigger) -> Option<(u8, u8, u8)> {
    let mut read = [0_u8; 3];
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > read.len() {
        return None;
    }
    for (to, part) in read.iter_mut().rev().zip(parts.iter().rev()) {
        if part.len() > 2 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *to = part.parse().ok()?;
    }
    let [hours, minutes, seconds] = read;
    if minutes > 59 || seconds > 59 {
        return None;
    }
    let hours = match now.twelve_hour {
        true if hours <= 12 => hours % 12 + if now.hours >= 12 { 12 } else { 0 },
        false if hours <= 23 => hours,
        _ => return None,
    };
    Some((hours, minutes, seconds))
}

/// A typed time leaves the trigger on or off, as it was.
fn clock_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let now = &cue.triggers.wall_clock;
    let (hours, minutes, seconds) = clock_typed(text, now).ok_or(strings::BAD_CLOCK)?;
    Ok(Some(set_triggers(cue, |t| {
        t.wall_clock = WallClockTrigger {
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

/// The commands a cue's trigger can be (pitch bend cannot).
const TRIGGER_COMMANDS: [MidiCommand; 6] = [
    MidiCommand::NoteOn,
    MidiCommand::NoteOff,
    MidiCommand::ProgramChange,
    MidiCommand::ControlChange,
    MidiCommand::KeyPressure,
    MidiCommand::ChannelPressure,
];

fn ids(chosen: Chosen<'_>) -> Vec<CueId> {
    chosen.iter().map(|c| c.id).collect()
}

/// A message a capture took becomes the trigger of the cues it was for: its command, channel and
/// data, switched on.
pub fn captured(view: &mut View<'_>, cues_for: &[CueId], message: VoiceMessage) {
    if !message.command.triggers() {
        view.out
            .push(Do::Refuse(strings::MIDI_TRIGGER_UNUSABLE.to_owned()));
        return;
    }
    let commands = cues_for
        .iter()
        .filter_map(|id| lists::subject(&view.doc.store, *id))
        .map(|cue| {
            set_triggers(&view.win.sent.cue(view.out, &cue), |t| {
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

fn channel_items(view: &View<'_>) -> Vec<(TriggerChannel, String)> {
    let workspace = view.doc.store.workspace().settings.midi_controls.channel;
    let mut items = vec![
        (
            TriggerChannel::Workspace,
            strings::midi_workspace_channel(workspace),
        ),
        (TriggerChannel::Any, strings::MIDI_ANY_CHANNEL.to_owned()),
    ];
    items.extend((1..=16u8).map(|n| (TriggerChannel::Channel(n), strings::midi_channel(n))));
    items
}

fn capture_button<'a>(waiting: bool) -> ctl::Button<'a> {
    let text = if waiting {
        strings::MIDI_WAITING
    } else {
        strings::MIDI_CAPTURE
    };
    ctl::Button::new(text)
        .size(Size::Small)
        .bezel(ctl::Bezel::RoundRect)
        .on(waiting)
}

/// The MIDI row's head (box to the second byte) and tail (Capture and the channel), wide.
fn midi_widths(ui: &Ui, view: &View<'_>, _chosen: Chosen<'_>) -> (f32, f32) {
    let commands = popup_width(ui, TRIGGER_COMMANDS.map(strings::midi_command), Size::Small);
    let head = commands + GAP + 44.0 + GAP + 44.0;
    let capture = capture_width(ui);
    let channels = channel_items(view);
    let channel = popup_width(ui, channels.iter().map(|(_, t)| t.as_str()), Size::Small);
    (head, capture + GAP + channel)
}

fn midi_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut MidiTrigger)| {
        set(view, chosen, |cue| triggers(cue, |t| change(&mut t.midi)));
    };
    let command = chosen.same(|c| c.triggers.midi.command);
    let enabled = chosen.same(|c| c.triggers.midi.enabled);
    let waiting = midi::waiting_for(view, &Wait::Trigger(ids(chosen)));
    let indent = plan.labels + GAP + 16.0 + COLUMN_GAP;
    wrapping(
        ui,
        view,
        plan.wrapped,
        indent,
        |ui, view| {
            label_at(ui, plan.labels, strings::TRIGGERS_MIDI, LINE, false);
            if bare_check(ui, tick_of(enabled), strings::MIDI_TRIGGER_ON).clicked() {
                let on = enabled != Some(true);
                change(view, &|m| m.enabled = on);
            }
            let items = TRIGGER_COMMANDS.map(|c| (c, strings::midi_command(c).to_owned()));
            let width = popup_width(ui, items.iter().map(|(_, t)| t.as_str()), Size::Small);
            let picked = cell(ui, width, Size::Small.height(), |ui| {
                pick_sized(
                    ui,
                    strings::MIDI_TRIGGER_MESSAGE,
                    width,
                    Size::Small,
                    command.as_ref(),
                    &items,
                )
            });
            if let Some(to) = picked {
                change(view, &|m| m.command = to);
            }
            for which in [1, 2] {
                byte(
                    ui,
                    view,
                    chosen,
                    which,
                    command,
                    enabled != Some(false),
                    waiting,
                );
            }
        },
        |ui, view| {
            // Held at the wider of its two titles, as the Mac's (InspectorMidi.swift:71), so
            // it does not change size as it waits.
            let width = capture_width(ui);
            let response = cell_in(
                ui,
                plan.line(SMALL_LINE),
                width,
                Size::Small.height(),
                |ui| capture_button(waiting).width(width).show(ui),
            );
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
            let items = channel_items(view);
            let width = popup_width(ui, items.iter().map(|(_, t)| t.as_str()), Size::Small);
            let now = chosen.same(|c| c.triggers.midi.channel);
            let picked = cell_in(
                ui,
                plan.line(SMALL_LINE),
                width,
                Size::Small.height(),
                |ui| {
                    pick_sized(
                        ui,
                        strings::MIDI_TRIGGER_CHANNEL,
                        width,
                        Size::Small,
                        now.as_ref(),
                        &items,
                    )
                },
            );
            if let Some(to) = picked {
                change(view, &|m| m.channel = to);
            }
        },
    );
}

fn capture_width(ui: &Ui) -> f32 {
    capture_button(false)
        .fitting(ui)
        .x
        .max(capture_button(true).fitting(ui).x)
}

/// A data byte's small field, its name in tiny words under it. A command with one data byte has
/// an empty second box.
#[allow(clippy::too_many_arguments)]
fn byte(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    which: u8,
    command: Option<MidiCommand>,
    on: bool,
    waiting: bool,
) {
    let name = if which == 1 {
        strings::MIDI_TRIGGER_BYTE_1
    } else {
        strings::MIDI_TRIGGER_BYTE_2
    };
    let used = which == 1 || command.is_none_or(|c| c.data_len() == 2);
    let caption = command.and_then(|c| {
        if which == 1 {
            Some(strings::midi_byte_1(c))
        } else {
            strings::midi_byte_2(c)
        }
    });
    let look = view.look;
    let tiny = egui::FontId::proportional(9.0);
    let (rect, _) = ui.allocate_exact_size(vec2(44.0, LINE + 11.0), Sense::hover());
    let field = Rect::from_center_size(
        egui::pos2(rect.center().x, rect.top() + LINE / 2.0),
        vec2(44.0, Size::Small.field_height()),
    );
    ui.scope_builder(UiBuilder::new().max_rect(field), |ui| {
        if waiting {
            // Taken as the field would be, so what follows in the row stays where it was.
            ui.allocate_rect(field, Sense::hover());
            ctl::field_bezel(ui.painter(), field, Size::Small, false, &look);
            ui.painter().text(
                field.center(),
                egui::Align2::CENTER_CENTER,
                strings::MIDI_WAITING_MARK,
                ctl::font(Size::Small),
                look.text,
            );
            return;
        }
        ui.add_enabled_ui(used, |ui| {
            entry(
                ui,
                view,
                chosen,
                name,
                move |cue| {
                    let m = &cue.triggers.midi;
                    if which == 2 && m.command.data_len() == 1 {
                        return String::new();
                    }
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
                Entry::new(44.0).small().centred().faint(!on),
            );
        });
    });
    if let Some(caption) = caption {
        ui.painter().text(
            egui::pos2(rect.center().x, rect.top() + LINE + 1.0),
            egui::Align2::CENTER_TOP,
            caption,
            tiny,
            look.label_dim,
        );
    }
}

/// The days' words as the button shows them.
fn days_title(days: Weekdays) -> String {
    let weekdays = [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
    ];
    let only = |set: &[Weekday]| {
        Weekday::ALL
            .iter()
            .all(|d| days.contains(*d) == set.contains(d))
    };
    if days == Weekdays::EVERY_DAY {
        return strings::CLOCK_EVERY_DAY.to_owned();
    }
    if only(&weekdays) {
        return strings::CLOCK_WEEKDAYS.to_owned();
    }
    if only(&[Weekday::Saturday, Weekday::Sunday]) {
        return strings::CLOCK_WEEKENDS.to_owned();
    }
    // Monday first, Sunday last, as a week is read in a show's schedule.
    MONDAY_FIRST
        .iter()
        .filter(|d| days.contains(**d))
        .map(|d| strings::weekday(*d))
        .collect::<Vec<_>>()
        .join(", ")
}

const MONDAY_FIRST: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

fn faces() -> [(Option<bool>, String); 3] {
    [
        (None, strings::CLOCK_24.to_owned()),
        (Some(false), strings::CLOCK_AM.to_owned()),
        (Some(true), strings::CLOCK_PM.to_owned()),
    ]
}

fn days_shown(chosen: Chosen<'_>) -> String {
    chosen
        .same(|c| c.triggers.wall_clock.days)
        .map_or_else(|| strings::MIXED.to_owned(), days_title)
}

fn clock_widths(ui: &Ui, chosen: Chosen<'_>) -> (f32, f32) {
    let faces = faces();
    let face = popup_width(ui, faces.iter().map(|(_, t)| t.as_str()), Size::Small);
    let days = popup_width(ui, [days_shown(chosen).as_str()], Size::Small);
    (72.0 + GAP + face, days)
}

fn clock(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut WallClockTrigger)| {
        set(view, chosen, |cue| {
            triggers(cue, |t| change(&mut t.wall_clock))
        });
    };
    let indent = plan.labels + GAP + 16.0 + COLUMN_GAP;
    let enabled = chosen.same(|c| c.triggers.wall_clock.enabled);
    wrapping(
        ui,
        view,
        plan.wrapped,
        indent,
        |ui, view| {
            label_at(ui, plan.labels, strings::TRIGGERS_CLOCK, LINE, false);
            if bare_check(ui, tick_of(enabled), strings::CLOCK_ON).clicked() {
                let on = enabled != Some(true);
                change(view, &|c| c.enabled = on);
            }
            entry(
                ui,
                view,
                chosen,
                strings::CLOCK,
                |cue| clock_text(&cue.triggers.wall_clock),
                clock_command,
                Entry::new(72.0)
                    .hint("00:00:00")
                    .faint(enabled != Some(true)),
            );
            // The same time on a 12-hour clock, AM or PM, or on 24 hours.
            let faces = faces();
            let width = popup_width(ui, faces.iter().map(|(_, t)| t.as_str()), Size::Small);
            let now = chosen.same(|c| face(&c.triggers.wall_clock));
            let picked = cell(ui, width, Size::Small.height(), |ui| {
                pick_sized(
                    ui,
                    strings::CLOCK_FACE,
                    width,
                    Size::Small,
                    now.as_ref(),
                    &faces,
                )
            });
            if let Some(to) = picked {
                change(view, &|c| {
                    c.twelve_hour = to.is_some();
                    c.hours = match to {
                        Some(true) if c.hours < 12 => c.hours + 12,
                        Some(false) if c.hours >= 12 => c.hours - 12,
                        _ => c.hours,
                    };
                });
            }
        },
        |ui, view| days(ui, view, chosen, plan),
    );
}

/// The days pull-down: every day, then each day ticked where every chosen cue has it.
fn days(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let title = days_shown(chosen);
    let room = ui.available_width().max(60.0);
    let width = popup_width(ui, [title.as_str()], Size::Small).min(room);
    let look = view.look;
    let line = plan.line(SMALL_LINE);
    let picked = cell_in(ui, line, width, Size::Small.height(), |ui| {
        let (response, picked) = ctl::popup(ui, &title, Some(width), Size::Small, true, |ui| {
            let mut picked = None;
            let every = chosen
                .iter()
                .all(|c| c.triggers.wall_clock.days == Weekdays::EVERY_DAY);
            if menu_item(ui, every, strings::CLOCK_EVERY_DAY, &look) {
                picked = Some(None);
            }
            ui.separator();
            for day in MONDAY_FIRST {
                let on = chosen
                    .iter()
                    .all(|c| c.triggers.wall_clock.days.contains(day));
                if menu_item(ui, on, strings::weekday_name(day), &look) {
                    picked = Some(Some(day));
                }
            }
            picked
        });
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            let mut info =
                egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, strings::CLOCK_DAYS);
            info.current_text_value = Some(title.clone());
            info
        });
        picked.flatten()
    });
    let Some(picked) = picked else {
        return;
    };
    match picked {
        None => set(view, chosen, |cue| {
            triggers(cue, |t| t.wall_clock.days = Weekdays::EVERY_DAY)
        }),
        Some(day) => {
            let on = !chosen
                .iter()
                .all(|c| c.triggers.wall_clock.days.contains(day));
            // With no day it could never start.
            let last = chosen
                .iter()
                .any(|c| c.triggers.wall_clock.days.with(day, false).is_empty());
            if !on && last {
                view.out
                    .push(Do::Refuse(strings::CLOCK_LAST_DAY.to_owned()));
                return;
            }
            set(view, chosen, |cue| {
                triggers(cue, |t| t.wall_clock.days = t.wall_clock.days.with(day, on))
            });
        }
    }
}

/// A menu item with a tick before it when `on`: whether it was clicked.
fn menu_item(ui: &mut Ui, on: bool, text: &str, look: &Look) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(150.0, 20.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, look.accent);
    }
    if on {
        ui.painter().text(
            egui::pos2(rect.left() + 10.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            "\u{2713}",
            ctl::font(Size::Regular),
            look.text,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        ctl::font(Size::Regular),
        look.text,
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItem, true, on, text));
    if response.clicked() {
        ui.close();
    }
    response.clicked()
}

fn others(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let change = |view: &mut View<'_>, change: &dyn Fn(&mut FadeAndStopOthers)| {
        set(view, chosen, |cue| {
            let mut value = cue.fade_and_stop_others;
            change(&mut value);
            CueProperty::FadeAndStopOthers { value }
        });
    };
    let enabled = chosen.iter().any(|c| c.fade_and_stop_others.enabled);
    wrapping(
        ui,
        view,
        plan.wrapped,
        RIGHT_INDENT,
        |ui, view| {
            let line = plan.line(SMALL_LINE);
            let on = cell_in(
                ui,
                line,
                check_width(ui, strings::FADE_OTHERS),
                line,
                |ui| {
                    let tip = plan.others_tip();
                    tick_told(ui, chosen, strings::FADE_OTHERS, Size::Regular, tip, |c| {
                        c.fade_and_stop_others.enabled
                    })
                },
            );
            if let Some(on) = on {
                change(view, &|f| f.enabled = on);
            }
            ui.add_enabled_ui(enabled, |ui| {
                let scopes = plan.scopes();
                let width = popup_width(ui, scopes.iter().map(|(_, t)| t.as_str()), Size::Small);
                let now = chosen.same(|c| c.fade_and_stop_others.scope);
                let picked = cell_in(ui, line, width, Size::Small.height(), |ui| {
                    pick_sized(
                        ui,
                        strings::FADE_OTHERS_SCOPE,
                        width,
                        Size::Small,
                        now.as_ref(),
                        &scopes,
                    )
                });
                if let Some(to) = picked {
                    change(view, &|f| f.scope = to);
                }
            });
        },
        |ui, view| {
            word(ui, LINE, strings::OVER);
            ui.add_enabled_ui(enabled, |ui| {
                entry(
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
                    Entry::new(TIME_FIELD),
                );
            });
        },
    );
}

/// A regular box with its title: its width.
fn check_width(ui: &Ui, text: &str) -> f32 {
    16.0 + 6.0 + ctl::text_width(ui, text, Size::Regular).ceil()
}

/// A level as the duck field shows it: a whole number, or one decimal.
fn duck_level(db: f64) -> String {
    if db <= openlab_core::SILENCE_DB {
        "-inf".to_owned()
    } else if db == db.round() {
        format!("{db:.0}")
    } else {
        format!("{db:.1}")
    }
}

/// A duck level as typed, "dB" after it or not.
fn typed_level(text: &str) -> Option<f64> {
    let text = text.trim().to_ascii_lowercase();
    let number = text.trim_end_matches("db").trim();
    let number = number.replace('\u{2212}', "-").replace(',', ".");
    // Silence as the field itself shows it.
    if number == "-inf" || number == "-\u{221e}" {
        return Some(openlab_core::SILENCE_DB);
    }
    number.parse::<f64>().ok().filter(|db| db.is_finite())
}

fn duck(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    // The words follow the sign, as it is typed too: a level above 0 dB boosts.
    let level = match view.win.inspector.typed_text(chosen, strings::DUCK_LEVEL) {
        Some(text) => typed_level(text),
        None => chosen.same(|c| c.duck_others.db),
    };
    let boost = level.is_some_and(|db| db > 0.0);
    let words = plan.duck_words(boost);
    let tip = plan.others_tip();
    let room = ui.available_width();
    let on = ui
        .horizontal_top(|ui| {
            cell_in(
                ui,
                TICK_LINE,
                check_width(ui, words).min(room),
                TICK_LINE,
                |ui| {
                    tick_told(ui, chosen, words, Size::Regular, tip, |c| {
                        c.duck_others.enabled
                    })
                },
            )
        })
        .inner;
    if let Some(enabled) = on {
        set(view, chosen, |cue| CueProperty::DuckOthers {
            value: DuckOthers {
                enabled,
                ..cue.duck_others
            },
        });
    }
    let enabled = chosen.iter().any(|c| c.duck_others.enabled);
    ui.horizontal_top(|ui| {
        ui.add_space(RIGHT_INDENT - GAP);
        word(ui, LINE, strings::DUCK_BY);
        ui.add_enabled_ui(enabled, |ui| {
            entry(
                ui,
                view,
                chosen,
                strings::DUCK_LEVEL,
                |cue| duck_level(cue.duck_others.db),
                |_, cue, text| {
                    let number = typed_level(text).ok_or(strings::BAD_LEVEL)?;
                    let value = DuckOthers {
                        db: number.clamp(openlab_core::SILENCE_DB, openlab_core::MAX_DB),
                        ..cue.duck_others
                    };
                    Ok(Some(cues::set(cue.id, CueProperty::DuckOthers { value })))
                },
                Entry::new(DB_FIELD),
            );
        });
        word(ui, LINE, strings::DUCK_DB_OVER);
        ui.add_enabled_ui(enabled, |ui| {
            entry(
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
                Entry::new(TIME_FIELD),
            );
        });
    });
}

fn second_items(chosen: Chosen<'_>) -> Vec<(SecondTrigger, String)> {
    let playlist = chosen.iter().all(|cue| {
        matches!(
            &cue.kind,
            CueKind::Group {
                mode: GroupMode::Playlist { .. },
                ..
            }
        )
    });
    let now = chosen.same(|c| c.second_trigger);
    [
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
    .collect()
}

/// Whether the engine can hear a trigger of the cue, or of the list or cart it stands in for, let go
/// of: its hotkey or the note of a note-on trigger, each while it is switched on, or the start button
/// of its tile in a cart.
fn releases(cue: &Cue) -> bool {
    let midi = &cue.triggers.midi;
    cue.triggers.active_hotkey().is_some()
        || midi.enabled && midi.command == MidiCommand::NoteOn
        || cue.cart_position.is_some()
}

fn second_width(ui: &Ui, chosen: Chosen<'_>) -> f32 {
    let items = second_items(chosen);
    popup_width(ui, items.iter().map(|(_, t)| t.as_str()), Size::Regular)
}

fn second(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let items = second_items(chosen);
    let width = second_width(ui, chosen);
    let now = chosen.same(|c| c.second_trigger);
    wrapping(
        ui,
        view,
        plan.wrapped,
        0.0,
        |ui, _| word(ui, plan.line(WORDS_LINE), strings::SECOND),
        |ui, view| {
            if let Some(value) = pick_sized(
                ui,
                strings::SECOND,
                width,
                Size::Regular,
                now.as_ref(),
                &items,
            ) {
                set(view, chosen, |_| CueProperty::SecondTrigger { value });
            }
        },
    );
    // One cue's, list's or cart's box is on only while something can be let go of; several cues' always.
    let on = chosen.many() || releases(chosen.first());
    let tip = (!on).then_some(strings::NOTHING_RELEASED);
    let on = ui
        .horizontal_top(|ui| {
            cell_in(
                ui,
                TICK_LINE,
                check_width(ui, strings::SECOND_ON_RELEASE),
                TICK_LINE,
                |ui| {
                    ui.add_enabled_ui(on, |ui| {
                        let name = strings::SECOND_ON_RELEASE;
                        tick_told(ui, chosen, name, Size::Regular, tip, |c| {
                            c.second_trigger_on_release
                        })
                    })
                    .inner
                },
            )
        })
        .inner;
    if let Some(value) = on {
        set(view, chosen, |_| CueProperty::SecondTriggerOnRelease {
            value,
        });
    }
}

// The timecode trigger (CUE-09, TRG-04; QLab 5 manual p. 129): a box, the time (frames at the
// cue list's format, or real time in hundredths), the pop-up that chooses between the two, and
// Capture, which takes the code the cue's list reads now.

/// The time field's width, as the Mac's.
const TIMECODE_FIELD: f32 = 96.0;

fn timecode_formats() -> [(TriggerTimeFormat, String); 2] {
    [
        (
            TriggerTimeFormat::Timecode,
            words::TRIGGER_FRAMES.to_owned(),
        ),
        (
            TriggerTimeFormat::RealTime,
            words::TRIGGER_REAL_TIME.to_owned(),
        ),
    ]
}

fn timecode_capture() -> ctl::Button<'static> {
    ctl::Button::new(words::CAPTURE)
        .size(Size::Small)
        .bezel(ctl::Bezel::RoundRect)
}

/// The row's head (box and time) and tail (the pop-up and Capture), wide.
fn timecode_widths(ui: &Ui) -> (f32, f32) {
    let formats = timecode_formats();
    let format = popup_width(ui, formats.iter().map(|(_, t)| t.as_str()), Size::Small);
    (
        TIMECODE_FIELD,
        format + GAP + timecode_capture().fitting(ui).x,
    )
}

/// The edit a typed time makes: the time read from the right, refused out of range.
fn timecode_command(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let now = cue.triggers.timecode;
    let real_time = now.format == TriggerTimeFormat::RealTime;
    let format = timecode::format_of(store, cue.id);
    let Some([hours, minutes, seconds, fraction]) =
        timecode::parse_trigger(text, real_time, format)
    else {
        return Err(if real_time {
            words::TRIGGER_REFUSED_REAL_TIME
        } else {
            words::TRIGGER_REFUSED
        });
    };
    let typed = openlab_core::TimecodeTrigger {
        hours,
        minutes,
        seconds,
        fraction,
        ..now
    };
    if typed == now {
        return Ok(None);
    }
    Ok(Some(set_triggers(cue, |t| t.timecode = typed)))
}

fn timecode_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, plan: &Plan) {
    let doc = view.doc;
    let enabled = chosen.same(|c| c.triggers.timecode.enabled);
    let indent = plan.labels + GAP + 16.0 + COLUMN_GAP;
    wrapping(
        ui,
        view,
        plan.wrapped,
        indent,
        |ui, view| {
            label_at(ui, plan.labels, words::TRIGGER, LINE, false);
            if bare_check(ui, tick_of(enabled), words::TRIGGER_ON).clicked() {
                let on = enabled != Some(true);
                set(view, chosen, |cue| {
                    triggers(cue, |t| t.timecode.enabled = on)
                });
            }
            cell(ui, TIMECODE_FIELD, Size::Small.field_height(), |ui| {
                entry(
                    ui,
                    view,
                    chosen,
                    words::TRIGGER_TIME,
                    |cue| {
                        let format = timecode::format_of(&doc.store, cue.id);
                        timecode::trigger_text(&cue.triggers.timecode, format)
                    },
                    timecode_command,
                    Entry::new(TIMECODE_FIELD)
                        .small()
                        .faint(enabled != Some(true)),
                );
            });
        },
        |ui, view| {
            let formats = timecode_formats();
            let width = popup_width(ui, formats.iter().map(|(_, t)| t.as_str()), Size::Small);
            let now = chosen.same(|c| c.triggers.timecode.format);
            let picked = cell_in(
                ui,
                plan.line(SMALL_LINE),
                width,
                Size::Small.height(),
                |ui| {
                    pick_sized(
                        ui,
                        words::TRIGGER_FORMAT,
                        width,
                        Size::Small,
                        now.as_ref(),
                        &formats,
                    )
                },
            );
            // Written the other way, each trigger keeps the moment it names.
            if let Some(to) = picked {
                set(view, chosen, |cue| {
                    let format = timecode::format_of(&doc.store, cue.id);
                    triggers(cue, |t| timecode::rewrite(&mut t.timecode, to, format))
                });
            }
            let button = timecode_capture();
            let width = button.fitting(ui).x;
            let response = cell_in(
                ui,
                plan.line(SMALL_LINE),
                width,
                Size::Small.height(),
                |ui| button.show(ui),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, words::CAPTURE_NAME)
            });
            if response.clicked() {
                response.surrender_focus();
                capture_timecode(view, chosen);
            }
        },
    );
}

/// Capture: each cue shown takes the code its list reads now, the box ticked, as one undo step.
/// With no code arriving for a cue's list nothing changes and the footer says why.
fn capture_timecode(view: &mut View<'_>, chosen: Chosen<'_>) {
    let store = &view.doc.store;
    let mut commands = Vec::new();
    for cue in chosen.iter() {
        let Some(list) = timecode::list_of(store, cue.id) else {
            continue;
        };
        let status = store.timecode_inputs.get(&list.id);
        match timecode::capture_frame(&list.timecode, status, &list.name) {
            Err(why) => {
                view.out.push(Do::Refuse(why));
                return;
            }
            Ok(frame) => {
                let format = list.timecode.format;
                commands.push(set_triggers(&view.win.sent.cue(view.out, cue), |t| {
                    t.timecode.enabled = true;
                    timecode::take(&mut t.timecode, frame, format);
                }));
            }
        }
    }
    if let Some(command) = cues::all(commands) {
        view.edit(command);
    }
}
