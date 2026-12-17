// SPDX-License-Identifier: GPL-3.0-or-later

//! A new workspace from a QLab 5 workspace file: the engine reads the file and says what it
//! cannot convert and what changes; the operator chooses what becomes of each cue it cannot
//! convert, where each QLab audio patch plays and which display each QLab video output is shown
//! on; the engine then opens the converted workspace, unsaved. The file is never written.

use std::path::PathBuf;

use eframe::egui::{ComboBox, Grid, RichText, ScrollArea, Ui};
use openlab_core::PatchMapping;
use openlab_core::protocol::{DeviceEntry, Request, ResultData};
use openlab_core::stage_link::Display;
use openlab_core::{
    QlabCueAction, QlabCueChoice, QlabNoteSeverity, QlabOutputChoice, QlabPatchChoice, QlabReport,
};

use super::questions::{Kind, Question, Reply};
use super::{App, Purpose, files::Wanted};
use crate::strings::{self, settings as words};

/// What the operator chooses, beside the engine's report.
#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    pub path: String,
    pub report: QlabReport,
    /// What becomes of each cue the report lists as not converted.
    pub cues: Vec<QlabCueAction>,
    /// The device each QLab audio patch plays on: `None` is as a new workspace's patch.
    pub patches: Vec<Option<String>>,
    /// The display each QLab video output is shown on, by id.
    pub outputs: Vec<Option<String>>,
    pub devices: Vec<DeviceEntry>,
    pub displays: Vec<Display>,
}

impl App {
    /// File > New from QLab Workspace: asks for the file.
    pub(super) fn new_from_qlab(&mut self) {
        let then = Box::new(|app: &mut App, path: PathBuf| app.inspect_qlab(path));
        self.pick(Wanted::Qlab, Purpose::Then(then));
    }

    fn inspect_qlab(&mut self, path: PathBuf) {
        let Some(path) = path.to_str().map(str::to_owned) else {
            self.problem(None, words::QLAB_NOT_READ, strings::NOT_A_PATH.to_owned());
            return;
        };
        let call = self
            .client
            .document_request(Request::InspectQlab { path: path.clone() });
        self.then(call, move |app, answer| match answer {
            Ok(body) => {
                let Some(ResultData::QlabReport(report)) = body.data else {
                    return;
                };
                let choices = Choices {
                    path,
                    cues: vec![QlabCueAction::Placeholder; report.unsupported.len()],
                    patches: vec![None; report.audio_patches.len()],
                    outputs: vec![None; report.video_outputs.len()],
                    report: *report,
                    devices: Vec::new(),
                    displays: Vec::new(),
                };
                let question = Question::new(Kind::QlabImport(Box::new(choices)));
                app.questions.push_back((None, question));
                app.ask_machine();
            }
            Err(failure) => app.problem(None, words::QLAB_NOT_READ, strings::failure(&failure)),
        });
    }

    /// The devices and displays the choices offer.
    fn ask_machine(&mut self) {
        let call = self.client.app_request(Request::ListDevices);
        self.then(call, |app, answer| {
            if let Ok(body) = answer
                && let Some(ResultData::Devices { devices, .. }) = body.data
                && let Some(choices) = app.qlab_choices()
            {
                choices.devices = devices;
            }
        });
        let call = self.client.app_request(Request::ListDisplays);
        self.then(call, |app, answer| {
            if let Ok(body) = answer
                && let Some(ResultData::Displays { displays, .. }) = body.data
                && let Some(choices) = app.qlab_choices()
            {
                choices.displays = displays;
            }
        });
    }

    fn qlab_choices(&mut self) -> Option<&mut Choices> {
        self.questions
            .iter_mut()
            .find_map(|(_, q)| match &mut q.kind {
                Kind::QlabImport(choices) => Some(&mut **choices),
                _ => None,
            })
    }

    /// Opens the converted workspace.
    pub(super) fn import_qlab(&mut self, choices: &Choices) {
        let report = &choices.report;
        let cues = report
            .unsupported
            .iter()
            .zip(&choices.cues)
            .map(|(cue, action)| QlabCueChoice {
                qlab_id: cue.qlab_id.clone(),
                action: *action,
            })
            .collect();
        let audio_patches = report
            .audio_patches
            .iter()
            .zip(&choices.patches)
            .filter_map(|(patch, device)| {
                let device = device.as_ref()?;
                let channels = choices
                    .devices
                    .iter()
                    .find(|d| d.name == *device)
                    .map_or(2, |d| d.output_channels);
                let count = patch.outputs.clamp(1, channels.max(1));
                Some(QlabPatchChoice {
                    qlab_id: patch.qlab_id.clone(),
                    mapping: Some(PatchMapping {
                        device: device.clone(),
                        channels: (0..count).collect(),
                        system: false,
                    }),
                })
            })
            .collect();
        let video_outputs = report
            .video_outputs
            .iter()
            .zip(&choices.outputs)
            .map(|(output, display)| QlabOutputChoice {
                qlab_id: output.qlab_id.clone(),
                display: display.clone(),
            })
            .collect();
        let request = Request::ImportQlab {
            path: choices.path.clone(),
            cues,
            other_cues: QlabCueAction::Placeholder,
            audio_patches,
            video_outputs,
        };
        self.opening += 1;
        let call = self.client.document_request(request);
        self.then(call, |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            if let Err(failure) = answer {
                app.problem(None, words::QLAB_NOT_READ, strings::failure(&failure));
            }
        });
    }
}

/// The choices, over the window that asked.
pub fn contents(ui: &mut Ui, choices: &mut Choices) -> Option<Reply> {
    let report = &choices.report;
    ui.label(words::qlab_summary(
        &report.workspace_name,
        report.cue_count,
    ));
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        if !report.unsupported.is_empty() {
            ui.label(RichText::new(words::QLAB_UNSUPPORTED).strong());
            Grid::new("qlab cues")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for (cue, action) in report.unsupported.iter().zip(choices.cues.iter_mut()) {
                        let title = format!("{} {} ({})", cue.number, cue.name, cue.qlab_type);
                        ui.label(title.trim());
                        ComboBox::from_id_salt(("qlab cue", &cue.qlab_id))
                            .selected_text(words::qlab_action(*action))
                            .show_ui(ui, |ui| {
                                for value in [QlabCueAction::Placeholder, QlabCueAction::Delete] {
                                    ui.selectable_value(action, value, words::qlab_action(value));
                                }
                            });
                        ui.end_row();
                    }
                });
        }
        if !report.audio_patches.is_empty() {
            ui.label(RichText::new(words::QLAB_PATCHES).strong());
            Grid::new("qlab patches").num_columns(2).show(ui, |ui| {
                for (patch, device) in report.audio_patches.iter().zip(choices.patches.iter_mut()) {
                    ui.label(format!("{} ({})", patch.name, patch.device_name));
                    ComboBox::from_id_salt(("qlab patch", &patch.qlab_id))
                        .selected_text(device.as_deref().unwrap_or(words::AS_NEW))
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(device, None, words::AS_NEW);
                            for d in &choices.devices {
                                ui.selectable_value(device, Some(d.name.clone()), &d.name);
                            }
                        });
                    ui.end_row();
                }
            });
        }
        if !report.video_outputs.is_empty() {
            ui.label(RichText::new(words::QLAB_OUTPUTS).strong());
            Grid::new("qlab outputs").num_columns(2).show(ui, |ui| {
                for (output, display) in report.video_outputs.iter().zip(choices.outputs.iter_mut())
                {
                    ui.label(&output.name);
                    let shown = display
                        .as_ref()
                        .and_then(|id| choices.displays.iter().find(|d| d.id == *id))
                        .map_or(words::NO_DISPLAY, |d| d.name.as_str());
                    ComboBox::from_id_salt(("qlab output", &output.qlab_id))
                        .selected_text(shown)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(display, None, words::NO_DISPLAY);
                            for d in &choices.displays {
                                ui.selectable_value(display, Some(d.id.clone()), &d.name);
                            }
                        });
                    ui.end_row();
                }
            });
        }
        if !report.notes.is_empty() {
            ui.label(RichText::new(words::QLAB_NOTES).strong());
            for note in &report.notes {
                let colour = match note.severity {
                    QlabNoteSeverity::Error => super::theme::Look::from(ui).orange,
                    QlabNoteSeverity::Warning => super::theme::Look::from(ui).dim,
                };
                let who = format!("{} {}", note.number, note.name);
                ui.colored_label(colour, format!("{}: {}", who.trim(), note.detail));
            }
            if report.notes_omitted > 0 {
                ui.label(words::notes_omitted(report.notes_omitted));
            }
        }
    });
    let mut reply = None;
    ui.horizontal(|ui| {
        if ui.button(words::QLAB_OPEN).clicked() {
            reply = Some(Reply::Yes);
        }
        if ui.button(strings::CANCEL).clicked() {
            reply = Some(Reply::No);
        }
    });
    reply
}
