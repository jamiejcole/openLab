// SPDX-License-Identifier: GPL-3.0-or-later

//! A Timecode cue's settings: the patch output it sends on, its frame rate, and the times it
//! starts and ends at.

use eframe::egui::{self, Ui};
use openlab_core::{Command, Cue, CueKind, PatchId, TimecodeRate};

use super::{Chosen, change, label_sized, pick, popup_width, short, typed};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::window::View;
use crate::{cues, strings};

/// Between rows, and between a row's words and its control.
const ROW_GAP: f32 = 8.5;
const LABEL_GAP: f32 = 8.0;

struct Code<'a> {
    patch: &'a mut PatchId,
    channel: &'a mut u16,
    rate: &'a mut TimecodeRate,
    start: &'a mut u32,
    end: &'a mut Option<u32>,
}

fn code(kind: &mut CueKind) -> Option<Code<'_>> {
    match kind {
        CueKind::Timecode {
            patch,
            channel,
            rate,
            start_frame,
            end_frame,
        } => Some(Code {
            patch,
            channel,
            rate,
            start: start_frame,
            end: end_frame,
        }),
        _ => None,
    }
}

fn read<T>(cue: &Cue, read: impl Fn(&Code<'_>) -> T) -> Option<T> {
    code(&mut cue.kind.clone()).map(|c| read(&c))
}

fn edit(cue: &Cue, edit: impl Fn(&mut Code<'_>)) -> Option<Command> {
    cues::change(cue, |kind| {
        if let Some(mut code) = code(kind) {
            edit(&mut code);
        }
    })
}

fn channel(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let text = text.trim();
    let to: u16 = if text.is_empty() {
        0
    } else {
        text.parse().map_err(|_| strings::BAD_CHANNEL)?
    };
    Ok(edit(cue, |c| *c.channel = to))
}

/// The frame of a time typed with `:`, `;` or `.` between its parts, as the macOS app takes it.
fn frame(rate: TimecodeRate, text: &str) -> Option<u32> {
    rate.parse(&text.replace('.', ":"))
}

fn start(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let Some((rate, end)) = read(cue, |c| (*c.rate, *c.end)) else {
        return Ok(None);
    };
    let frame = frame(rate, text).ok_or(strings::BAD_TIMECODE)?;
    if end.is_some_and(|end| end < frame) {
        return Err(strings::TIMECODE_ORDER);
    }
    Ok(edit(cue, |c| *c.start = frame))
}

/// Emptied, the cue runs until it is stopped.
fn end(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let Some((rate, start)) = read(cue, |c| (*c.rate, *c.start)) else {
        return Ok(None);
    };
    let to = if text.trim().is_empty() {
        None
    } else {
        Some(frame(rate, text).ok_or(strings::BAD_TIMECODE)?)
    };
    if to.is_some_and(|end| end < start) {
        return Err(strings::TIMECODE_ORDER);
    }
    Ok(edit(cue, |c| *c.end = to))
}

type Typed = fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str>;

/// The words column: as wide as its longest words, which end at its right.
fn labels_width(ui: &Ui) -> f32 {
    [
        strings::TIMECODE_TYPE,
        strings::TIMECODE_PATCH,
        strings::CHANNEL,
        strings::FRAME_RATE,
        strings::TIMECODE_START,
        strings::TIMECODE_END,
    ]
    .iter()
    .map(|t| ctl::text_width(ui, t, Size::Small).ceil() + 2.0 * ctl::LABEL_INSET)
    .fold(0.0, f32::max)
}

/// A row: its words at the right of the words column, then its control, `height` high.
fn row(ui: &mut Ui, labels: f32, name: &str, height: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LABEL_GAP;
        label_sized(ui, labels, name, height);
        add(ui);
    });
}

#[allow(clippy::too_many_arguments)]
fn field(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    labels: f32,
    name: &str,
    width: f32,
    text: fn(&Cue) -> String,
    commit: Typed,
) {
    // The Mac's fields are regular text fields in a 12-point font: 24 points high
    // (InspectorTimecode.swift's grid), the pop-ups small.
    let height = Size::Regular.field_height();
    row(ui, labels, name, height, |ui| {
        typed(ui, view, chosen, name, text, commit, |t| {
            short(t)
                .desired_width(width)
                .min_size(egui::vec2(width, height))
                .font(egui::FontId::proportional(Size::Small.font() + 1.0))
                .align(egui::Align2::CENTER_CENTER)
        });
    });
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let labels = labels_width(ui);
    ui.spacing_mut().item_spacing.y = ROW_GAP;
    ui.spacing_mut().interact_size.y = Size::Small.field_height();
    ui.add_space(6.0);
    row(
        ui,
        labels,
        strings::TIMECODE_TYPE,
        Size::Small.field_height(),
        |ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            // Only linear timecode is sent: the other kind is drawn and cannot be taken.
            ui.add_enabled_ui(false, |ui| {
                ctl::radio_sized(ui, false, strings::TIMECODE_MTC, Size::Regular, Size::Small)
                    .on_disabled_hover_text(strings::TIMECODE_NO_MTC);
            });
            ctl::radio_sized(ui, true, strings::TIMECODE_LTC, Size::Regular, Size::Small);
        },
    );
    row(
        ui,
        labels,
        strings::TIMECODE_PATCH,
        Size::Small.field_height(),
        |ui| {
            let patches = view.doc.store.workspace().patches.iter();
            let items: Vec<_> = patches.map(|p| (p.id, p.name.clone())).collect();
            let now = chosen.same(|c| read(c, |c| *c.patch)).flatten();
            let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small).max(240.0);
            if let Some(to) = pick(ui, strings::TIMECODE_PATCH, width, now.as_ref(), &items) {
                change(view, chosen, None, |kind| {
                    if let Some(code) = code(kind) {
                        *code.patch = to;
                    }
                });
            }
        },
    );
    field(
        ui,
        view,
        chosen,
        labels,
        strings::CHANNEL,
        56.0,
        |cue| read(cue, |c| *c.channel).unwrap_or(0).to_string(),
        channel,
    );
    row(
        ui,
        labels,
        strings::FRAME_RATE,
        Size::Small.field_height(),
        |ui| {
            let rates = TimecodeRate::ALL.map(|r| (r, strings::frame_rate(r).to_owned()));
            let now = chosen.same(|c| read(c, |c| *c.rate)).flatten();
            let width = popup_width(ui, rates.iter().map(|r| r.1.as_str()), Size::Small);
            if let Some(to) = pick(ui, strings::FRAME_RATE, width, now.as_ref(), &rates) {
                // The times keep the numbers they read.
                change(view, chosen, None, |kind| {
                    if let Some(code) = code(kind) {
                        let from = *code.rate;
                        *code.start = from.relabel(to, *code.start);
                        *code.end = code.end.map(|end| from.relabel(to, end));
                        *code.rate = to;
                    }
                });
            }
        },
    );
    field(
        ui,
        view,
        chosen,
        labels,
        strings::TIMECODE_START,
        110.0,
        |cue| read(cue, |c| c.rate.label(*c.start)).unwrap_or_default(),
        start,
    );
    field(
        ui,
        view,
        chosen,
        labels,
        strings::TIMECODE_END,
        110.0,
        |cue| {
            // A cue that runs until it is stopped ends where it starts.
            read(cue, |c| c.rate.label(c.end.unwrap_or(*c.start))).unwrap_or_default()
        },
        end,
    );
}
