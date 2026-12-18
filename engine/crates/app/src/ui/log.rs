// SPDX-License-Identifier: GPL-3.0-or-later

//! The show log's window: what the engine did, newest last, only the lines in view drawn.

use eframe::egui::{self, RichText, ScrollArea, Ui};
use openlab_core::protocol::{LogEntry, LogLevel, Request, ResultData};
use openlab_core::{Command, WorkspaceSetting};

use super::actions::Action;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::strings;

/// How many records a window starts with.
const TAIL: u32 = 1_000;

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.log_open {
        return;
    }
    if view.doc.store.log_gap && !view.win.log_asked && view.bound {
        view.win.log_asked = true;
        view.out.push(Do::Ask(
            Request::LogTail { max: Some(TAIL) },
            Box::new(|app, key, answer| {
                if let Some(window) = app.window_mut(key) {
                    window.log_asked = false;
                }
                if let Ok(body) = answer
                    && let Some(ResultData::LogTail { entries, seq, .. }) = body.data
                    && let Some(doc) = app.client.doc_mut(key)
                {
                    doc.store.set_log(entries, seq);
                }
            }),
        ));
    }
    let mut open = true;
    let which = Which::part(Tool::Status, 1);
    let title = strings::action(Action::Log);
    tool_window::show(ctx, view, which, title, &mut open, contents);
    view.win.log_open = open;
}

fn contents(ui: &mut Ui, view: &mut View<'_>) {
    let settings = &view.doc.store.workspace().settings;
    let (mut midi_in, mut midi_out) = (settings.log_midi_in, settings.log_midi_out);
    let mut set = None;
    ui.horizontal(|ui| {
        ui.checkbox(&mut view.win.log_problems_only, strings::LOG_ERRORS);
        if ui.checkbox(&mut midi_in, strings::LOG_MIDI_IN).changed() {
            set = Some(WorkspaceSetting::LogMidiIn { value: midi_in });
        }
        if ui.checkbox(&mut midi_out, strings::LOG_MIDI_OUT).changed() {
            set = Some(WorkspaceSetting::LogMidiOut { value: midi_out });
        }
    });
    if let Some(setting) = set {
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    }
    let only = view.win.log_problems_only;
    let lines: Vec<&LogEntry> = view
        .doc
        .store
        .log
        .iter()
        .map(|(_, e)| e)
        .filter(|e| !only || matches!(e.level, LogLevel::Error | LogLevel::Warn))
        .collect();
    if lines.is_empty() {
        ui.label(strings::LOG_EMPTY);
        return;
    }
    let look = view.look;
    ScrollArea::both()
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_rows(ui, 18.0, lines.len(), |ui, range| {
            for entry in lines.get(range).unwrap_or_default() {
                let colour = match entry.level {
                    LogLevel::Error => look.red,
                    LogLevel::Warn => look.yellow,
                    _ => look.text,
                };
                ui.horizontal(|ui| {
                    ui.set_height(18.0);
                    ui.label(
                        RichText::new(clock(entry.time_ms))
                            .size(12.0)
                            .color(look.dim),
                    );
                    let text = match &entry.source {
                        Some(source) => format!("{} ({source})", entry.message),
                        None => entry.message.clone(),
                    };
                    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(colour)).extend());
                });
            }
        });
}

/// The time of day in UTC, as the log file has it: std cannot tell the computer's own time zone.
fn clock(time_ms: i64) -> String {
    let seconds = time_ms.div_euclid(1_000).rem_euclid(86_400);
    let (h, m, s) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    format!("{h:02}:{m:02}:{s:02}.{:03}", time_ms.rem_euclid(1_000))
}
