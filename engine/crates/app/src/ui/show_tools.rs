// SPDX-License-Identifier: GPL-3.0-or-later

//! Little windows for getting a show ready: the Pre-Show Check (everything the engine knows is
//! wrong, in one list), Output Overrides (Network, Timecode and MIDI cues send nothing, and MIDI input is
//! ignored, for the whole engine, until switched back or the engine restarts) and Copy Media into the show folder.

use eframe::egui::{self, RichText, ScrollArea, Ui};
use openlab_core::CueId;
use openlab_core::protocol::{PreshowReport, Request, ResultData};

use super::settings;
use super::tool_window::{self, Tool, Which};
use super::window::View;
use crate::cues;
use crate::strings::{self, settings as words};

pub fn windows(ctx: &egui::Context, view: &mut View<'_>) {
    preshow(ctx, view);
    overrides(ctx, view);
    copy_media(ctx, view);
}

/// Asks for a new report.
pub fn check(view: &mut View<'_>) {
    view.win.settings.preshow = Some(None);
    settings::ask(view, Request::PreshowCheck, |state, data| {
        if let ResultData::PreshowCheck(report) = data {
            state.preshow = Some(Some(report));
        }
    });
}

fn preshow(ctx: &egui::Context, view: &mut View<'_>) {
    let Some(report) = view.win.settings.preshow.clone() else {
        return;
    };
    let mut open = true;
    let mut again = false;
    let which = Which::of(Tool::PreshowCheck);
    tool_window::show(
        ctx,
        view,
        which,
        words::PRESHOW_TITLE,
        &mut open,
        |ui, view| {
            match &report {
                None => {
                    ui.label(words::ASKING);
                }
                Some(report) => preshow_report(ui, view, report),
            }
            again = ui.button(words::CHECK_AGAIN).clicked();
        },
    );
    if again {
        check(view);
    }
    if !open {
        view.win.settings.preshow = None;
    }
}

fn preshow_report(ui: &mut Ui, view: &mut View<'_>, report: &PreshowReport) {
    let store = &view.doc.store;
    let name = |id: CueId| {
        store
            .cue(id)
            .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
    };
    if report.ok {
        ui.colored_label(view.look.green, words::PRESHOW_OK);
        return;
    }
    ui.colored_label(view.look.orange, words::preshow_total(report.summary.total));
    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
        let part = |ui: &mut Ui, title: &str, lines: Vec<String>| {
            if lines.is_empty() {
                return;
            }
            ui.label(RichText::new(title).strong());
            for line in lines {
                ui.label(line);
            }
            ui.separator();
        };
        let lines = report
            .broken_cues
            .iter()
            .map(|c| {
                let problems: Vec<String> = c
                    .problems
                    .iter()
                    .map(|p| strings::problem(p, &name))
                    .collect();
                format!("{}: {}", name(c.cue), problems.join(" "))
            })
            .collect();
        part(ui, words::PRESHOW_CUES, lines);
        let lines = report
            .media
            .iter()
            .map(|m| words::preshow_media(&m.path, m.cues.len()))
            .collect();
        part(ui, words::PRESHOW_MEDIA, lines);
        let lines = report
            .patches
            .iter()
            .map(|p| {
                let patch = p.name.clone().unwrap_or_default();
                match &p.resolution {
                    Some(r) => format!("{patch}: {}", words::resolution(r)),
                    None => patch,
                }
            })
            .collect();
        part(ui, words::PRESHOW_PATCHES, lines);
        let lines = report
            .network
            .iter()
            .map(|t| words::preshow_target(t.name.as_deref(), t.host.as_deref(), t.port))
            .collect();
        part(ui, words::PRESHOW_NETWORK, lines);
        let lines = report
            .system
            .iter()
            .map(|w| strings::warning(w, &name).0)
            .collect();
        part(ui, words::PRESHOW_SYSTEM, lines);
    });
}

fn overrides(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings.overrides_open {
        return;
    }
    let status = view.doc.store.status.as_ref();
    let network = status.is_some_and(|s| s.network_output_disabled);
    let timecode = status.is_some_and(|s| s.timecode_output_disabled);
    let midi = status.map(|s| s.midi_overrides).unwrap_or_default();
    let mut open = true;
    let mut change = None;
    let which = Which::of(Tool::Overrides);
    tool_window::show(
        ctx,
        view,
        which,
        words::OVERRIDES_TITLE,
        &mut open,
        |ui, view| {
            let (mut n, mut t, mut m) = (network, timecode, midi);
            let mut changed = ui.checkbox(&mut n, words::OVERRIDE_NETWORK).changed();
            changed |= ui.checkbox(&mut t, words::OVERRIDE_TIMECODE).changed();
            ui.add_space(4.0);
            ui.label(RichText::new(words::OVERRIDE_MIDI).strong());
            for (value, name) in [
                (&mut m.voice_input_disabled, words::OVERRIDE_VOICE_IN),
                (&mut m.voice_output_disabled, words::OVERRIDE_VOICE_OUT),
                (&mut m.msc_input_disabled, words::OVERRIDE_MSC_IN),
                (&mut m.msc_output_disabled, words::OVERRIDE_MSC_OUT),
                (&mut m.sysex_input_disabled, words::OVERRIDE_SYSEX_IN),
                (&mut m.sysex_output_disabled, words::OVERRIDE_SYSEX_OUT),
            ] {
                changed |= ui.checkbox(value, name).changed();
            }
            if changed {
                change = Some((n, t, m));
            }
            ui.label(
                RichText::new(words::OVERRIDES_NOTE)
                    .small()
                    .color(view.look.dim),
            );
        },
    );
    // The engine sets every switch with each request, so what is sent is all that the window
    // shows.
    if let Some((network_disabled, timecode_disabled, midi)) = change {
        settings::tell(
            view,
            Request::SetOutputOverrides {
                network_disabled,
                timecode_disabled,
                midi,
            },
        );
    }
    view.win.settings.overrides_open = open;
}

fn copy_media(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings.copy_open {
        return;
    }
    let store = &view.doc.store;
    let mut open = true;
    let copying = store.copying.cues.len();
    let report = store.copied.clone();
    let which = Which::of(Tool::CopyMedia);
    tool_window::show(
        ctx,
        view,
        which,
        words::COPY_TITLE,
        &mut open,
        |ui, view| {
            if copying > 0 {
                ui.label(words::copying(copying));
            } else if let Some(report) = &report {
                ui.label(words::copy_report(
                    report.copied,
                    report.reused,
                    report.in_folder,
                ));
                if report.failed_count > 0 {
                    ui.colored_label(
                        view.look.orange,
                        strings::copied(report.copied, report.failed_count),
                    );
                    for failure in &report.failed {
                        ui.label(RichText::new(&failure.file).small());
                    }
                }
            } else {
                ui.label(words::COPY_STARTING);
            }
            if let Some(problem) = &view.win.settings.problem {
                ui.colored_label(view.look.red, problem);
            }
        },
    );
    view.win.settings.copy_open = open;
}

/// Starts copying the workspace's files into its show folder.
pub fn start_copy(view: &mut View<'_>) {
    view.win.settings.copy_open = true;
    view.win.settings.problem = None;
    settings::tell(view, Request::CopyMedia);
}
