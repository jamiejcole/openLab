// SPDX-License-Identifier: GPL-3.0-or-later

//! Time & Loops: where an audio cue's sound starts and ends, and how often it plays.

use std::num::NonZeroU32;

use eframe::egui::{RichText, Ui};
use openlab_core::{Command, Cue, CueKind, CueProperty, PlayCount};

use super::{Chosen, label, short, typed};
use crate::store::Store;
use crate::ui::window::View;
use crate::{cues, strings, times};

const LABELS: f32 = 90.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let CueKind::Audio {
        start_time,
        slices,
        last_slice_play_count,
        ..
    } = &cue.kind
    else {
        return;
    };
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::START_TIME);
        let shown = times::precise(*start_time);
        typed(
            ui,
            view,
            chosen,
            strings::START_TIME,
            move |_| shown.clone(),
            start,
            short,
        );
    });
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::END_TIME);
        let shown = end_text(&view.doc.store, cue);
        typed(
            ui,
            view,
            chosen,
            strings::END_TIME,
            move |_| shown.clone(),
            end,
            short,
        );
    });
    let endless = *last_slice_play_count == PlayCount::Endless;
    ui.horizontal(|ui| {
        ui.add_space(LABELS - 60.0);
        if ui.radio(!endless, strings::PLAY_TIMES).clicked() && endless {
            view.edit(play(cue, PlayCount::Times(NonZeroU32::MIN)));
        }
        ui.add_enabled_ui(!endless, |ui| {
            let shown = count_text(*last_slice_play_count);
            typed(
                ui,
                view,
                chosen,
                strings::PLAY_TIMES,
                move |_| shown.clone(),
                count,
                |text| short(text).desired_width(64.0),
            );
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(LABELS - 60.0);
        if ui.radio(endless, strings::PLAY_ENDLESS).clicked() && !endless {
            view.edit(play(cue, PlayCount::Endless));
        }
    });
    if !slices.is_empty() {
        ui.label(RichText::new(strings::slices(slices.len())).color(view.look.dim));
    }
}

fn fields(cue: &Cue, name: &str, value: serde_json::Value) -> Command {
    cues::set(
        cue.id,
        CueProperty::KindFields {
            value: serde_json::Map::from_iter([(name.to_owned(), value)]),
        },
    )
}

fn play(cue: &Cue, count: PlayCount) -> Command {
    let value = serde_json::to_value(count).unwrap_or_default();
    fields(cue, "last_slice_play_count", value)
}

fn count_text(count: PlayCount) -> String {
    match count {
        PlayCount::Times(n) => n.to_string(),
        PlayCount::Endless => String::new(),
        PlayCount::Skip => "0".to_owned(),
    }
}

/// 0 plays the last slice not at all, which only means something after another slice.
fn count(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let CueKind::Audio {
        slices,
        last_slice_play_count,
        ..
    } = &cue.kind
    else {
        return Ok(None);
    };
    let typed: u32 = text.trim().parse().map_err(|_| strings::BAD_COUNT)?;
    let count = match NonZeroU32::new(typed) {
        Some(n) => PlayCount::Times(n),
        None if !slices.is_empty() => PlayCount::Skip,
        None => return Err(strings::BAD_COUNT),
    };
    Ok((count != *last_slice_play_count).then(|| play(cue, count)))
}

fn start(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let CueKind::Audio { start_time, .. } = &cue.kind else {
        return Ok(None);
    };
    if text == times::precise(*start_time) {
        return Ok(None);
    }
    let seconds = if text.trim().is_empty() {
        0.0
    } else {
        times::parse(text).ok_or(strings::BAD_TIME)?
    };
    Ok(Some(fields(cue, "start_time", serde_json::json!(seconds))))
}

/// The end trim, or the file's end where there is none.
fn end_text(store: &Store, cue: &Cue) -> String {
    let CueKind::Audio { end_time, .. } = &cue.kind else {
        return String::new();
    };
    end_time
        .or_else(|| store.durations.get(&cue.id).and_then(|d| d.file))
        .map(times::precise)
        .unwrap_or_default()
}

/// Emptied, or at or past the file's end, the cue plays to the end of its file.
fn end(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    if text == end_text(store, cue) {
        return Ok(None);
    }
    let file = store.durations.get(&cue.id).and_then(|d| d.file);
    let value = if text.trim().is_empty() {
        serde_json::Value::Null
    } else {
        let seconds = times::parse(text).ok_or(strings::BAD_TIME)?;
        if file.is_some_and(|f| seconds >= f) {
            serde_json::Value::Null
        } else {
            serde_json::json!(seconds)
        }
    };
    Ok(Some(fields(cue, "end_time", value)))
}
