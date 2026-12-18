// SPDX-License-Identifier: GPL-3.0-or-later

//! A new workspace from a QLab 5 workspace file: the engine reads the file and says what it
//! cannot convert and what changes; the operator chooses what becomes of each cue it cannot
//! convert, where each QLab audio patch plays and which display each QLab video output is shown
//! on; the engine then opens the converted workspace, unsaved. The file is never written.

use std::path::PathBuf;

use eframe::egui::{
    self, Key, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use openlab_core::PatchMapping;
use openlab_core::protocol::{DeviceEntry, Request, ResultData};
use openlab_core::stage_link::Display;
use openlab_core::{
    QlabCueAction, QlabCueChoice, QlabNoteSeverity, QlabOutputChoice, QlabPatchChoice, QlabReport,
};

use super::controls::{self, Button, Size};
use super::questions::{Kind, Question, Reply};
use super::theme::Look;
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
    /// The second page, where the outputs play; the first lists the cues not converted.
    pub outputs_page: bool,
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
                    // Delete first, as the Mac's: the operator keeps what is wanted.
                    cues: vec![QlabCueAction::Delete; report.unsupported.len()],
                    patches: vec![None; report.audio_patches.len()],
                    outputs: vec![None; report.video_outputs.len()],
                    outputs_page: report.unsupported.is_empty(),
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

/// The sheet's height, the table's row, and its buttons' least width.
const HEIGHT: f32 = 460.0;
const ROW: f32 = 26.0;
const BUTTON: f32 = 80.0;

/// The choices as the macOS app's sheet, in two pages: first what becomes of each cue openLab
/// cannot make, then where each output plays. Each page is a heading, a line on what it is for,
/// a table, and its buttons: Cancel at the left, the page's own at the right.
pub fn contents(ui: &mut Ui, choices: &mut Choices) -> Option<Reply> {
    let look = Look::from(ui);
    let width = ui.available_width();
    let top = ui.max_rect().top();
    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
    let unsupported = choices.report.unsupported.len();
    let (heading, explanation) = if choices.outputs_page {
        (
            words::QLAB_OUTPUTS_HEADING.to_owned(),
            words::QLAB_OUTPUTS_TEXT,
        )
    } else {
        (
            words::qlab_unsupported_heading(unsupported),
            words::QLAB_UNSUPPORTED_TEXT,
        )
    };
    text(
        ui,
        &heading,
        super::theme::semibold(15.0),
        look.label,
        width,
    );
    ui.add_space(6.0);
    text(
        ui,
        explanation,
        egui::FontId::proportional(11.0),
        look.label_dim,
        width,
    );
    ui.add_space(12.0);
    let button_height = Button::new(strings::CANCEL).fitting(ui).y;
    let bottom = top + HEIGHT - 18.0 - 16.0 - button_height - 14.0;
    let table = Rect::from_min_max(
        pos2(ui.cursor().left(), ui.cursor().top()),
        pos2(
            ui.cursor().left() + width,
            bottom.max(ui.cursor().top() + 80.0),
        ),
    );
    ui.allocate_rect(table, Sense::hover());
    if choices.outputs_page {
        outputs_table(ui, table, choices, &look);
    } else {
        cues_table(ui, table, choices, &look);
    }
    ui.add_space(14.0);
    buttons(ui, choices, width, button_height)
}

/// A table's frame, header and banded rows; gives each column's left and right and the rect the
/// rows are drawn in.
fn frame(
    ui: &Ui,
    table: Rect,
    titles: &[&str],
    widths: &[f32],
    look: &Look,
) -> (Vec<(f32, f32)>, Rect) {
    let painter = ui.painter();
    painter.rect_filled(table, 0, look.row);
    let inner = table.shrink(1.0);
    let columns = controls::table_columns(inner.left(), widths);
    let header = Rect::from_min_size(inner.min, vec2(inner.width(), controls::HEADER_HEIGHT));
    painter.rect_filled(header, 0, look.bar);
    for (i, (column, title)) in columns.iter().zip(titles).enumerate() {
        controls::header_cell(
            painter,
            header.top(),
            *column,
            title,
            look,
            i + 1 == titles.len(),
        );
    }
    painter.line_segment(
        [
            pos2(header.left(), header.bottom() - 0.5),
            pos2(header.right(), header.bottom() - 0.5),
        ],
        Stroke::new(1.0, look.line),
    );
    let body = Rect::from_min_max(pos2(inner.left(), header.bottom()), inner.max);
    let mut y = body.top();
    let mut band = 0;
    while y < body.bottom() {
        let row = Rect::from_min_max(
            pos2(body.left(), y),
            pos2(body.right(), (y + ROW).min(body.bottom())),
        );
        painter.rect_filled(row, 0, controls::row_fill(look, band, false, true));
        band += 1;
        y += ROW;
    }
    painter.rect_stroke(table, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    (columns, body)
}

/// The last column takes what the others leave.
fn fill_last(table: Rect, widths: &mut [f32]) {
    let used: f32 = widths.iter().rev().skip(1).sum();
    let gaps = controls::CELL_SPACING * widths.len().saturating_sub(1) as f32;
    if let Some(last) = widths.last_mut() {
        *last = (table.width() - 2.0 - controls::TABLE_LEAD - used - gaps - 4.0).max(40.0);
    }
}

fn cues_table(ui: &mut Ui, table: Rect, choices: &mut Choices, look: &Look) {
    // Name takes the room the others leave, as the Mac's flexible column.
    let mut widths = [56.0, 120.0, 180.0, 120.0, 0.0];
    fill_last(table, &mut widths);
    let name = widths[4];
    let widths = [56.0, name + 10.0, 110.0, 180.0, 116.0];
    let (columns, body) = frame(ui, table, &words::QLAB_CUE_COLUMNS, &widths, look);
    let &[number, name_column, kind, reason, action] = columns.as_slice() else {
        return;
    };
    rows(ui, body, "qlab cues", |ui| {
        for (cue, choice) in choices
            .report
            .unsupported
            .iter()
            .zip(choices.cues.iter_mut())
        {
            let row = row(ui, &cue.name);
            cell(ui, row, number, &cue.number, look.label);
            cell(ui, row, name_column, &cue.name, look.label);
            cell(ui, row, kind, &cue.qlab_type, look.label);
            cell(ui, row, reason, words::qlab_reason(cue.reason), look.label);
            let mut picked = None;
            in_cell(ui, row, action, |ui| {
                controls::popup(
                    ui,
                    words::qlab_action(*choice),
                    Some(action.1 - action.0),
                    Size::Regular,
                    false,
                    |ui| {
                        for value in [QlabCueAction::Delete, QlabCueAction::Placeholder] {
                            if ui.button(words::qlab_action(value)).clicked() {
                                picked = Some(value);
                            }
                        }
                    },
                );
            });
            if let Some(value) = picked {
                *choice = value;
            }
        }
    });
}

fn outputs_table(ui: &mut Ui, table: Rect, choices: &mut Choices, look: &Look) {
    let mut widths = [128.0, 56.0, 86.0, 220.0, 0.0];
    fill_last(table, &mut widths);
    let (columns, body) = frame(ui, table, &words::QLAB_OUTPUT_COLUMNS, &widths, look);
    let &[output, kind, size, device, tag] = columns.as_slice() else {
        return;
    };
    let Choices {
        report,
        patches,
        outputs,
        devices,
        displays,
        ..
    } = choices;
    rows(ui, body, "qlab outputs", |ui| {
        for (patch, chosen) in report.audio_patches.iter().zip(patches.iter_mut()) {
            let row = row(ui, &patch.name);
            cell(ui, row, output, &patch.name, look.label);
            cell(ui, row, kind, words::QLAB_AUDIO, look.label);
            cell(
                ui,
                row,
                size,
                &words::qlab_outputs(patch.outputs),
                look.label,
            );
            let mut picked = None;
            in_cell(ui, row, device, |ui| {
                let shown = chosen.as_deref().unwrap_or(words::AS_NEW);
                controls::popup(
                    ui,
                    shown,
                    Some(device.1 - device.0),
                    Size::Regular,
                    false,
                    |ui| {
                        if ui.button(words::AS_NEW).clicked() {
                            picked = Some(None);
                        }
                        for d in devices.iter() {
                            if ui.button(&d.name).clicked() {
                                picked = Some(Some(d.name.clone()));
                            }
                        }
                    },
                );
            });
            if let Some(value) = picked {
                *chosen = value;
            }
            let found = devices.iter().any(|d| d.name == patch.device_name);
            // A patch on the system output is matched by a new workspace's, which plays there.
            let system = patch.system && chosen.is_none();
            if system || chosen.as_deref() == Some(patch.device_name.as_str()) {
                cell(ui, row, tag, words::QLAB_MATCHED, look.green);
            } else if !found && !patch.device_name.is_empty() {
                cell(ui, row, tag, words::QLAB_NOT_FOUND, look.orange);
            }
        }
        for (video, chosen) in report.video_outputs.iter().zip(outputs.iter_mut()) {
            let row = row(ui, &video.name);
            cell(ui, row, output, &video.name, look.label);
            cell(ui, row, kind, words::QLAB_VIDEO, look.label);
            let detail = if video.width > 0 {
                format!("{} \u{d7} {}", video.width, video.height)
            } else {
                words::QLAB_VIDEO.to_owned()
            };
            cell(ui, row, size, &detail, look.label);
            let mut picked = None;
            in_cell(ui, row, device, |ui| {
                let shown = chosen
                    .as_ref()
                    .and_then(|id| displays.iter().find(|d| d.id == *id))
                    .map_or(words::NO_DISPLAY, |d| d.name.as_str());
                controls::popup(
                    ui,
                    shown,
                    Some(device.1 - device.0),
                    Size::Regular,
                    false,
                    |ui| {
                        if ui.button(words::NO_DISPLAY).clicked() {
                            picked = Some(None);
                        }
                        for d in displays.iter() {
                            if ui.button(&d.name).clicked() {
                                picked = Some(Some(d.id.clone()));
                            }
                        }
                    },
                );
            });
            if let Some(value) = picked {
                *chosen = value;
            }
            if chosen.is_some() {
                cell(ui, row, tag, words::QLAB_MATCHED, look.green);
            }
        }
        // What changes in the conversion, a row each, under the outputs.
        for note in &report.notes {
            let colour = match note.severity {
                QlabNoteSeverity::Error => look.orange,
                QlabNoteSeverity::Warning => look.label_dim,
            };
            let who = format!("{} {}", note.number, note.name);
            let said = match who.trim() {
                "" => note.detail.clone(),
                who => format!("{who}: {}", note.detail),
            };
            let row = row(ui, &said);
            cell(ui, row, (output.0, tag.1), &said, colour);
        }
        if report.notes_omitted > 0 {
            let said = words::notes_omitted(report.notes_omitted);
            let row = row(ui, &said);
            cell(ui, row, (output.0, tag.1), &said, look.label_dim);
        }
    });
}

/// The rows, scrolled inside the table's body.
fn rows(ui: &mut Ui, body: Rect, id: &str, add: impl FnOnce(&mut Ui)) {
    let mut inside = ui.new_child(UiBuilder::new().max_rect(body));
    inside.set_clip_rect(body.intersect(inside.clip_rect()));
    ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt(id)
        .show(&mut inside, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            add(ui);
        });
}

fn row(ui: &mut Ui, name: &str) -> Rect {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Row, true, name));
    rect
}

/// A cell's words on the row's line, cut with an ellipsis at the column's end as AppKit's.
fn cell(ui: &Ui, row: Rect, (left, right): (f32, f32), text: &str, colour: egui::Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        controls::font(Size::Regular),
        colour,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(right - left);
    let galley = ui.painter().layout_job(job);
    let at = pos2(left, row.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, colour);
}

fn in_cell(ui: &mut Ui, row: Rect, (left, right): (f32, f32), add: impl FnOnce(&mut Ui)) {
    let rect = Rect::from_min_max(pos2(left, row.top()), pos2(right, row.bottom()));
    let mut cell = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add(&mut cell);
}

fn text(ui: &mut Ui, words: &str, font: egui::FontId, colour: egui::Color32, width: f32) {
    let galley = ui.painter().layout(words.to_owned(), font, colour, width);
    let (rect, response) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
    ui.painter().galley(rect.min, galley, colour);
}

/// Cancel at the left; at the right the first page's bulk buttons (as the Mac's: when every
/// row says the same, the default does that to all and the other does the opposite; mixed, one
/// Continue), or Back and Create Workspace on the second.
fn buttons(ui: &mut Ui, choices: &mut Choices, width: f32, height: f32) -> Option<Reply> {
    let mut reply = None;
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let right = egui::Layout::right_to_left(egui::Align::Center);
    let bar = Rect::from_min_size(ui.cursor().min, vec2(width, height));
    ui.allocate_rect(bar, Sense::hover());
    let mut row = ui.new_child(UiBuilder::new().max_rect(bar).layout(right));
    row.spacing_mut().item_spacing.x = 12.0;
    let button = |ui: &mut Ui, name: &str, default: bool| {
        let fitting = Button::new(name).fitting(ui).x.max(BUTTON);
        Button::new(name)
            .default_button(default)
            .width(fitting)
            .show(ui)
            .clicked()
    };
    if choices.outputs_page {
        if button(&mut row, words::QLAB_CREATE, true) || enter {
            reply = Some(Reply::Yes);
        }
        let back = !choices.report.unsupported.is_empty();
        let pressed = row
            .add_enabled_ui(back, |ui| button(ui, words::QLAB_BACK, false))
            .inner;
        if pressed {
            choices.outputs_page = false;
        }
    } else {
        let first = choices.cues.first().copied();
        let uniform = first.filter(|f| choices.cues.iter().all(|c| c == f));
        let (primary, secondary) = match uniform {
            Some(QlabCueAction::Delete) => (
                Some(QlabCueAction::Delete),
                Some(QlabCueAction::Placeholder),
            ),
            Some(QlabCueAction::Placeholder) => (
                Some(QlabCueAction::Placeholder),
                Some(QlabCueAction::Delete),
            ),
            None => (None, None),
        };
        if button(&mut row, words::qlab_all(primary), true) || enter {
            if let Some(all) = primary {
                choices.cues.fill(all);
            }
            choices.outputs_page = true;
        }
        if let Some(other) = secondary
            && button(&mut row, words::qlab_all(Some(other)), false)
        {
            choices.cues.fill(other);
            choices.outputs_page = true;
        }
    }
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if button(&mut left, strings::CANCEL, false) {
        reply = Some(Reply::No);
    }
    reply
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use openlab_core::{QlabUnsupported, QlabUnsupportedReason};

    fn choices() -> Choices {
        let cue = |n: &str| QlabUnsupported {
            qlab_id: n.to_owned(),
            number: n.to_owned(),
            name: format!("cue {n}"),
            qlab_type: "Light".to_owned(),
            reason: QlabUnsupportedReason::CueType,
        };
        Choices {
            path: String::new(),
            report: QlabReport {
                unsupported: vec![cue("1"), cue("2")],
                ..QlabReport::default()
            },
            cues: vec![QlabCueAction::Delete; 2],
            patches: Vec::new(),
            outputs: Vec::new(),
            devices: Vec::new(),
            displays: Vec::new(),
            outputs_page: false,
        }
    }

    /// The first page as the Mac's: every row Delete, the default is Delete All and the other
    /// button leaves them all as placeholders; either goes on to the outputs, and Back returns.
    #[test]
    fn the_cues_page_sets_all_rows_and_goes_on_to_the_outputs() {
        // The first frame installs the app's fonts; the sheet is drawn from the next.
        let mut harness = Harness::new_ui_state(
            |ui, (ready, choices): &mut (bool, Choices)| {
                if *ready {
                    let _ = contents(ui, choices);
                } else {
                    assert!(super::super::theme::install(ui.ctx()), "no system font");
                    *ready = true;
                }
            },
            (false, choices()),
        );
        harness.run();
        assert!(
            harness
                .query_by_label(words::qlab_all(Some(QlabCueAction::Delete)))
                .is_some()
        );
        harness
            .get_by_label(words::qlab_all(Some(QlabCueAction::Placeholder)))
            .click();
        harness.run();
        assert!(harness.state().1.outputs_page);
        assert_eq!(harness.state().1.cues, vec![QlabCueAction::Placeholder; 2]);
        harness.get_by_label(words::QLAB_BACK).click();
        harness.run();
        assert!(!harness.state().1.outputs_page);
        // Rows that differ offer one Continue, which keeps them as they are.
        harness.state_mut().1.cues[0] = QlabCueAction::Delete;
        harness.run();
        harness.get_by_label(words::qlab_all(None)).click();
        harness.run();
        assert!(harness.state().1.outputs_page);
        assert_eq!(
            harness.state().1.cues,
            vec![QlabCueAction::Delete, QlabCueAction::Placeholder]
        );
    }
}
