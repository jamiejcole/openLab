// SPDX-License-Identifier: GPL-3.0-or-later

//! A Timecode cue's settings: the patch output it sends on, its frame rate, and the times it
//! starts and ends at.

use eframe::egui::{RichText, Ui};
use openlab_core::{Command, Cue, CueKind, PatchId, TimecodeRate};

use super::{Chosen, change, label, pick, short, typed};
use crate::store::Store;
use crate::ui::window::View;
use crate::{cues, strings};

const LABELS: f32 = 84.0;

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

fn start(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let Some((rate, end)) = read(cue, |c| (*c.rate, *c.end)) else {
        return Ok(None);
    };
    let frame = rate.parse(text).ok_or(strings::BAD_TIMECODE)?;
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
        Some(rate.parse(text).ok_or(strings::BAD_TIMECODE)?)
    };
    if to.is_some_and(|end| end < start) {
        return Err(strings::TIMECODE_ORDER);
    }
    Ok(edit(cue, |c| *c.end = to))
}

type Typed = fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str>;

fn field(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    text: fn(&Cue) -> String,
    commit: Typed,
) {
    ui.horizontal(|ui| {
        label(ui, LABELS, name);
        typed(ui, view, chosen, name, text, commit, short);
    });
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::TIMECODE_TYPE);
        ui.label(strings::TIMECODE_LTC);
    });
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::OUTPUT_PATCH);
        let patches = view.doc.store.workspace().patches.iter();
        let items: Vec<_> = patches.map(|p| (p.id, p.name.clone())).collect();
        let now = chosen.same(|c| read(c, |c| *c.patch)).flatten();
        if let Some(to) = pick(ui, strings::OUTPUT_PATCH, 220.0, now.as_ref(), &items) {
            change(view, chosen, None, |kind| {
                if let Some(code) = code(kind) {
                    *code.patch = to;
                }
            });
        }
    });
    field(
        ui,
        view,
        chosen,
        strings::CHANNEL,
        |cue| read(cue, |c| *c.channel).unwrap_or(0).to_string(),
        channel,
    );
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::FRAME_RATE);
        let rates = TimecodeRate::ALL.map(|r| (r, strings::frame_rate(r).to_owned()));
        let now = chosen.same(|c| read(c, |c| *c.rate)).flatten();
        if let Some(to) = pick(ui, strings::FRAME_RATE, 160.0, now.as_ref(), &rates) {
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
    });
    field(
        ui,
        view,
        chosen,
        strings::START_TIME,
        |cue| read(cue, |c| c.rate.label(*c.start)).unwrap_or_default(),
        start,
    );
    field(
        ui,
        view,
        chosen,
        strings::END_TIME,
        |cue| {
            // A cue that runs until it is stopped ends where it starts.
            read(cue, |c| c.rate.label(c.end.unwrap_or(*c.start))).unwrap_or_default()
        },
        end,
    );
    if chosen
        .iter()
        .any(|c| read(c, |c| c.end.is_none()) == Some(true))
    {
        ui.label(RichText::new(strings::TIMECODE_ENDLESS).color(view.look.dim));
    }
}
