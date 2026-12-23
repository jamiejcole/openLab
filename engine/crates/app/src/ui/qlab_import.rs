// SPDX-License-Identifier: GPL-3.0-or-later

//! A new workspace from a QLab 5 workspace file: the engine reads the file and says what it
//! cannot convert and what changes; the operator chooses what becomes of each cue it cannot
//! convert, where each QLab audio patch plays and which display each QLab video output is shown
//! on; the engine then opens the converted workspace, unsaved. The file is never written.

use std::path::PathBuf;

use eframe::egui::{self, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use openlab_core::PatchMapping;
use openlab_core::protocol::{DeviceEntry, Request, ResultData};
use openlab_core::stage_link::Display;
use openlab_core::{
    QlabCueAction, QlabCueChoice, QlabNote, QlabNoteSeverity, QlabOutputChoice, QlabPatchChoice,
    QlabReport, QlabUnsupportedReason,
};

use super::controls::{self, Button, Size};
use super::questions::{Kind, Question, Reply};
use super::theme::Look;
use super::{App, Purpose, files::Wanted};
use crate::strings::{self, settings as words};

/// Where a QLab audio patch plays on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchChoice {
    /// On nothing: its cues are silent until a device is chosen.
    NotMapped,
    SystemOutput,
    Device(String),
}

/// What the operator chooses, beside the engine's report.
#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    pub path: String,
    pub report: QlabReport,
    /// What becomes of each cue the report lists as not converted.
    pub cues: Vec<QlabCueAction>,
    /// Where each QLab audio patch plays.
    pub patches: Vec<PatchChoice>,
    /// The display each QLab video output is shown on, by id.
    pub outputs: Vec<Option<String>>,
    pub devices: Vec<DeviceEntry>,
    pub displays: Vec<Display>,
    /// The second page, where the outputs play; the first lists the cues not converted.
    pub outputs_page: bool,
}

/// The one of `items` called `wanted`, exactly, then ignoring case.
fn named<'a, T>(items: &'a [T], wanted: &str, name: impl Fn(&T) -> &str) -> Option<&'a T> {
    if wanted.is_empty() {
        return None;
    }
    let lower = wanted.to_lowercase();
    items
        .iter()
        .find(|item| name(item) == wanted)
        .or_else(|| items.iter().find(|item| name(item).to_lowercase() == lower))
}

impl Choices {
    /// What the sheet opens with, as the Mac's (QlabOutputChoices): every cue not converted is
    /// deleted, a patch on QLab's system output plays on this computer's, and every other patch
    /// and video output is on the device or display of its name, or on nothing.
    fn new(
        path: String,
        report: QlabReport,
        devices: Vec<DeviceEntry>,
        displays: Vec<Display>,
    ) -> Self {
        let patches = report
            .audio_patches
            .iter()
            .map(|patch| {
                if patch.system {
                    return PatchChoice::SystemOutput;
                }
                named(&devices, &patch.device_name, |d| &d.name)
                    .map_or(PatchChoice::NotMapped, |d| {
                        PatchChoice::Device(d.name.clone())
                    })
            })
            .collect();
        let outputs = report
            .video_outputs
            .iter()
            .map(|output| named(&displays, &output.screen, |d| &d.name).map(|d| d.id.clone()))
            .collect();
        Self {
            path,
            cues: vec![QlabCueAction::Delete; report.unsupported.len()],
            patches,
            outputs,
            outputs_page: report.unsupported.is_empty(),
            report,
            devices,
            displays,
        }
    }

    /// Every audio patch and where it plays. None is left out: a patch the request does not name
    /// the engine maps as a new workspace's, on this computer's own output.
    fn patch_choices(&self) -> Vec<QlabPatchChoice> {
        self.report
            .audio_patches
            .iter()
            .zip(&self.patches)
            .map(|(patch, choice)| {
                let count = patch.outputs.max(1);
                let mapping = match choice {
                    PatchChoice::NotMapped => None,
                    PatchChoice::SystemOutput => {
                        Some(PatchMapping::system_output((0..count).collect()))
                    }
                    PatchChoice::Device(name) => self
                        .devices
                        .iter()
                        .find(|d| d.name == *name && d.output_channels > 0)
                        .map(|d| PatchMapping {
                            device: name.clone(),
                            channels: (0..count.min(d.output_channels)).collect(),
                            system: false,
                        }),
                };
                QlabPatchChoice {
                    qlab_id: patch.qlab_id.clone(),
                    mapping,
                }
            })
            .collect()
    }

    /// The import asked for. Only the cues that differ from the rest are named, as on the Mac: a
    /// large show's whole list is over the size a message may have, which ends the connection.
    fn request(&self) -> Request {
        let report = &self.report;
        let deleted = (self.cues.iter())
            .filter(|a| **a == QlabCueAction::Delete)
            .count();
        let other_cues = if deleted * 2 > self.cues.len() {
            QlabCueAction::Delete
        } else {
            QlabCueAction::Placeholder
        };
        let cues = report
            .unsupported
            .iter()
            .zip(&self.cues)
            .filter(|(_, action)| **action != other_cues)
            .map(|(cue, action)| QlabCueChoice {
                qlab_id: cue.qlab_id.clone(),
                action: *action,
            })
            .collect();
        let video_outputs = report
            .video_outputs
            .iter()
            .zip(&self.outputs)
            .map(|(output, display)| QlabOutputChoice {
                qlab_id: output.qlab_id.clone(),
                display: display.clone(),
            })
            .collect();
        Request::ImportQlab {
            path: self.path.clone(),
            cues,
            other_cues,
            audio_patches: self.patch_choices(),
            video_outputs,
        }
    }
}

/// What the new workspace comes with, for the notes shown once it is open.
#[derive(Clone, Debug, PartialEq)]
pub struct Notes {
    pub file: String,
    pub converted: u32,
    pub placeholders: usize,
    pub deleted: usize,
    notes: Vec<QlabNote>,
    omitted: u32,
}

impl Notes {
    fn of(choices: &Choices) -> Self {
        let report = &choices.report;
        // A cart is a cue list, so it is in none of the counts.
        let cues: Vec<QlabCueAction> = report
            .unsupported
            .iter()
            .zip(&choices.cues)
            .filter(|(u, _)| u.reason != QlabUnsupportedReason::Cart)
            .map(|(_, action)| *action)
            .collect();
        let deleted = cues.iter().filter(|a| **a == QlabCueAction::Delete).count();
        let converted = report
            .cue_count
            .saturating_sub(u32::try_from(cues.len()).unwrap_or(u32::MAX));
        Self {
            file: std::path::Path::new(&choices.path).file_name().map_or_else(
                || choices.path.clone(),
                |n| n.to_string_lossy().into_owned(),
            ),
            converted,
            placeholders: cues.len() - deleted,
            deleted,
            notes: report.notes.clone(),
            omitted: report.notes_omitted,
        }
    }

    /// A note's line: its cue's number and name, then the engine's sentence.
    fn line(note: &QlabNote) -> String {
        let head = [note.number.as_str(), note.name.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        if head.is_empty() {
            note.detail.clone()
        } else {
            format!("{head}: {}", note.detail)
        }
    }

    /// One row of the table per note; the lines that are no note have no severity.
    fn rows(&self) -> Vec<(Option<QlabNoteSeverity>, String)> {
        let mut rows: Vec<_> = self
            .notes
            .iter()
            .map(|n| (Some(n.severity), Self::line(n)))
            .collect();
        if rows.is_empty() {
            rows.push((None, words::QLAB_NOTES_NONE.to_owned()));
        }
        if self.omitted > 0 {
            rows.push((None, words::notes_omitted(self.omitted)));
        }
        rows
    }

    /// What Save Notes writes.
    pub fn text(&self) -> String {
        let mut lines = vec![
            words::qlab_notes_title(&self.file),
            String::new(),
            words::qlab_notes_converted(self.converted),
            words::qlab_notes_placeholders(self.placeholders),
            words::qlab_notes_deleted(self.deleted),
            String::new(),
        ];
        if self.notes.is_empty() {
            lines.push(words::QLAB_NOTES_NONE.to_owned());
        } else {
            lines.extend(self.notes.iter().map(|n| format!("- {}", Self::line(n))));
            if self.omitted > 0 {
                lines.push(words::notes_omitted(self.omitted));
            }
        }
        lines.join("\n") + "\n"
    }
}

impl App {
    /// Save Notes: asks where, and writes the notes as plain text; the sheet stays.
    pub(super) fn save_notes(&mut self, notes: &Notes) {
        let name = words::qlab_notes_file_name(&notes.file);
        let text = notes.text();
        let then = Box::new(move |app: &mut App, path: PathBuf| {
            if let Err(error) = std::fs::write(&path, text) {
                app.problem(None, words::QLAB_NOTES_NOT_SAVED, error.to_string());
            }
        });
        self.pick(Wanted::Text { name }, Purpose::Then(then));
    }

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
                app.ask_outputs(path, *report);
            }
            Err(failure) => app.problem(None, words::QLAB_NOT_READ, strings::failure(&failure)),
        });
    }

    /// Asks for this computer's devices, then its displays, then shows the sheet: not before,
    /// or a Return pressed at once would leave every output on nothing. A list that does not
    /// come is an empty one.
    fn ask_outputs(&mut self, path: String, report: QlabReport) {
        let call = self.client.app_request(Request::ListDevices);
        self.then(call, |app, answer| {
            let devices = match answer.ok().and_then(|body| body.data) {
                Some(ResultData::Devices { devices, .. }) => devices,
                _ => Vec::new(),
            };
            let call = app.client.app_request(Request::ListDisplays);
            app.then(call, |app, answer| {
                let displays = match answer.ok().and_then(|body| body.data) {
                    Some(ResultData::Displays { displays, .. }) => displays,
                    _ => Vec::new(),
                };
                // Show Mode came on while the engine answered: the sheet would hold GO.
                if app
                    .client
                    .docs()
                    .iter()
                    .any(|d| d.show_mode() && !d.is_remote())
                {
                    return;
                }
                let choices = Choices::new(path, report, devices, displays);
                let question = Question::new(Kind::QlabImport(Box::new(choices)));
                app.questions.push_back((None, question));
            });
        });
    }

    /// Opens the converted workspace.
    pub(super) fn import_qlab(&mut self, choices: &Choices) {
        let notes = Notes::of(choices);
        let request = choices.request();
        self.opening += 1;
        let call = self.client.document_request(request);
        self.then(call, move |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            match answer {
                // The notes come once the workspace is open.
                Ok(_) => {
                    let question = Question::new(Kind::QlabNotes(Box::new(notes)));
                    app.questions.push_back((None, question));
                }
                Err(failure) => app.problem(None, words::QLAB_NOT_READ, strings::failure(&failure)),
            }
        });
    }
}

/// The sheet's height, the table's row, and its buttons' least width.
const HEIGHT: f32 = 460.0;
const ROW: f32 = 26.0;
/// A row's pop-up: small, so that the row shows above and under it, in the row's own font.
const POPUP: (Size, Size) = (Size::Small, Size::Regular);
const BUTTON: f32 = 80.0;

/// The choices as the macOS app's sheet, in two pages: first what becomes of each cue openLab
/// cannot make, then where each output plays. Each page is a heading, a line on what it is for,
/// a table, and its buttons: Cancel at the left, the page's own at the right.
pub fn contents(ui: &mut Ui, choices: &mut Choices) -> Option<Reply> {
    let enter = super::questions::return_pressed(ui);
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
    buttons(ui, choices, width, button_height, enter)
}

/// The notes the new workspace comes with, as the Mac's window: the file's name, the counts, one
/// row a note with its severity mark, and Save Notes and Done at the right.
pub fn notes(ui: &mut Ui, notes: &Notes) -> Option<Reply> {
    use super::icons::{self, Icon};
    let look = Look::from(ui);
    let width = ui.available_width();
    let top = ui.max_rect().top();
    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
    text(
        ui,
        &words::qlab_notes_title(&notes.file),
        super::theme::semibold(15.0),
        look.label,
        width,
    );
    ui.add_space(8.0);
    let counts = [
        words::qlab_notes_converted(notes.converted),
        words::qlab_notes_placeholders(notes.placeholders),
        words::qlab_notes_deleted(notes.deleted),
    ]
    .join("\n");
    text(
        ui,
        &counts,
        controls::font(Size::Regular),
        look.label,
        width,
    );
    ui.add_space(12.0);
    let button_height = Button::new(strings::CANCEL).fitting(ui).y;
    let bottom = top + NOTES_HEIGHT - 18.0 - 16.0 - button_height - 14.0;
    let table = Rect::from_min_max(
        pos2(ui.cursor().left(), ui.cursor().top()),
        pos2(
            ui.cursor().left() + width,
            bottom.max(ui.cursor().top() + 80.0),
        ),
    );
    ui.allocate_rect(table, Sense::hover());
    ui.painter().rect_filled(table, 0, look.row);
    let inner = table.shrink(1.0);
    let icon_column = 28.0;
    let wrap = inner.width() - icon_column - 8.0;
    let small = egui::FontId::proportional(11.0);
    // The empty table is banded to its foot, as AppKit's.
    let mut y = inner.top();
    let mut band = 0;
    while y < inner.bottom() {
        let rect = Rect::from_min_max(
            pos2(inner.left(), y),
            pos2(inner.right(), (y + 25.0).min(inner.bottom())),
        );
        ui.painter()
            .rect_filled(rect, 0, controls::row_fill(&look, band, false, true));
        band += 1;
        y += 25.0;
    }
    rows(ui, inner, "qlab notes", |ui| {
        for (i, (severity, said)) in notes.rows().iter().enumerate() {
            let galley = ui
                .painter()
                .layout(said.clone(), small.clone(), look.label, wrap);
            let height = (galley.size().y.ceil() + 10.0).max(24.0);
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), height + 1.0), Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Row, true, said));
            let row = Rect::from_min_size(rect.min, vec2(rect.width(), height));
            ui.painter()
                .rect_filled(row, 0, controls::row_fill(&look, i, false, true));
            if let Some(severity) = severity {
                let (icon, colour, name) = match severity {
                    QlabNoteSeverity::Error => (Icon::Broken, look.red, words::QLAB_NOTES_ERROR),
                    QlabNoteSeverity::Warning => {
                        (Icon::Warning, look.orange, words::QLAB_NOTES_WARNING)
                    }
                };
                let mark = Rect::from_min_size(
                    pos2(row.left() + (icon_column - 16.0) / 2.0, row.top() + 5.0),
                    vec2(16.0, 16.0),
                );
                icons::draw(ui.painter(), mark, icon, colour);
                ui.interact(mark, ui.scope_id().with(("note mark", i)), Sense::hover())
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
            }
            ui.painter().galley(
                pos2(row.left() + icon_column + 4.0, row.top() + 5.0),
                galley,
                look.label,
            );
        }
    });
    ui.painter()
        .rect_stroke(table, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    ui.add_space(14.0);
    let mut reply = None;
    let bar = Rect::from_min_size(ui.cursor().min, vec2(width, button_height));
    ui.allocate_rect(bar, Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 10.0;
    let button = |ui: &mut Ui, name: &str, default: bool| {
        let fitting = Button::new(name).fitting(ui).x.max(BUTTON);
        Button::new(name)
            .default_button(default)
            .width(fitting)
            .show(ui)
            .clicked()
    };
    if button(&mut row, words::QLAB_NOTES_DONE, true) || super::questions::return_pressed(ui) {
        reply = Some(Reply::No);
    }
    if button(&mut row, words::QLAB_NOTES_SAVE, false) {
        reply = Some(Reply::SaveNotes);
    }
    reply
}

const NOTES_HEIGHT: f32 = 420.0;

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
                controls::popup_titled(
                    ui,
                    words::qlab_action(*choice),
                    Some(action.1 - action.0),
                    POPUP,
                    false,
                    |ui| {
                        for value in [QlabCueAction::Delete, QlabCueAction::Placeholder] {
                            if controls::menu_choice(
                                ui,
                                value == *choice,
                                words::qlab_action(value),
                            )
                            .clicked()
                            {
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
                let chosen = &*chosen;
                let shown = match chosen {
                    PatchChoice::NotMapped => words::QLAB_NOT_MAPPED,
                    PatchChoice::SystemOutput => words::QLAB_SYSTEM_OUTPUT,
                    PatchChoice::Device(name) => name.as_str(),
                };
                controls::popup_titled(ui, shown, Some(device.1 - device.0), POPUP, false, |ui| {
                    if controls::menu_choice(
                        ui,
                        *chosen == PatchChoice::NotMapped,
                        words::QLAB_NOT_MAPPED,
                    )
                    .clicked()
                    {
                        picked = Some(PatchChoice::NotMapped);
                    }
                    if controls::menu_choice(
                        ui,
                        *chosen == PatchChoice::SystemOutput,
                        words::QLAB_SYSTEM_OUTPUT,
                    )
                    .clicked()
                    {
                        picked = Some(PatchChoice::SystemOutput);
                    }
                    for d in devices.iter() {
                        let on = matches!(chosen, PatchChoice::Device(n) if *n == d.name);
                        if controls::menu_choice(ui, on, &d.name).clicked() {
                            picked = Some(PatchChoice::Device(d.name.clone()));
                        }
                    }
                });
            });
            if let Some(value) = picked {
                *chosen = value;
            }
            // Matched whenever it plays on something, found by name or chosen.
            if *chosen == PatchChoice::NotMapped {
                cell(ui, row, tag, words::QLAB_NOT_FOUND, look.orange);
            } else {
                cell(ui, row, tag, words::QLAB_MATCHED, look.green);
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
                    .map_or(words::QLAB_NOT_MAPPED, |d| d.name.as_str());
                controls::popup_titled(ui, shown, Some(device.1 - device.0), POPUP, false, |ui| {
                    if controls::menu_choice(ui, chosen.is_none(), words::QLAB_NOT_MAPPED).clicked()
                    {
                        picked = Some(None);
                    }
                    for d in displays.iter() {
                        let on = chosen.as_ref() == Some(&d.id);
                        if controls::menu_choice(ui, on, &d.name).clicked() {
                            picked = Some(Some(d.id.clone()));
                        }
                    }
                });
            });
            if let Some(value) = picked {
                *chosen = value;
            }
            if chosen.is_some() {
                cell(ui, row, tag, words::QLAB_MATCHED, look.green);
            } else {
                cell(ui, row, tag, words::QLAB_NOT_FOUND, look.orange);
            }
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
fn buttons(
    ui: &mut Ui,
    choices: &mut Choices,
    width: f32,
    height: f32,
    enter: bool,
) -> Option<Reply> {
    let mut reply = None;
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
        let report = QlabReport {
            unsupported: vec![cue("1"), cue("2")],
            ..QlabReport::default()
        };
        Choices::new(String::new(), report, Vec::new(), Vec::new())
    }

    /// The sheet opens with each patch on the device of its name (exactly, then ignoring case),
    /// a system patch on the system output and one that finds nothing on nothing, a video output
    /// the same by its display; and every patch is in the request, the last with no mapping.
    #[test]
    fn outputs_are_matched_by_name_and_every_patch_is_sent() {
        use openlab_core::{QlabAudioPatch, QlabVideoOutput};
        let patch = |id: &str, device: &str, system| QlabAudioPatch {
            qlab_id: id.to_owned(),
            name: id.to_owned(),
            outputs: 4,
            system,
            device_uid: String::new(),
            device_name: device.to_owned(),
            device_outputs: 4,
        };
        let device = |name: &str| -> DeviceEntry {
            serde_json::from_value(serde_json::json!({
                "name": name, "output_channels": 2, "buffer_frames": 512
            }))
            .unwrap()
        };
        let report = QlabReport {
            audio_patches: vec![
                patch("a", "Desk", false),
                patch("b", "DESK TWÖ", false),
                patch("c", "Gone", false),
                patch("d", "", true),
            ],
            video_outputs: vec![QlabVideoOutput {
                qlab_id: "v".to_owned(),
                name: "v".to_owned(),
                screen: "projector".to_owned(),
                width: 1920,
                height: 1080,
            }],
            ..QlabReport::default()
        };
        let displays = vec![
            serde_json::from_value(serde_json::json!({
                "id": "id-1", "name": "Projector", "width": 1920, "height": 1080
            }))
            .unwrap(),
        ];
        let devices = vec![device("Desk"), device("Desk Twö")];
        let c = Choices::new(String::new(), report, devices, displays);
        assert_eq!(c.outputs, [Some("id-1".to_owned())]);
        let on = |name: &str| {
            Some(PatchMapping {
                device: name.to_owned(),
                channels: vec![0, 1],
                system: false,
            })
        };
        let sent: Vec<_> = c.patch_choices().into_iter().map(|p| p.mapping).collect();
        assert_eq!(
            sent,
            [
                on("Desk"),
                on("Desk Twö"),
                None,
                Some(PatchMapping::system_output(vec![0, 1, 2, 3]))
            ]
        );
    }

    /// A file with as many cues as can be read, none of which openLab makes: the import asked for
    /// fits the engine's frame limit whatever the rows say (a larger one costs the connection),
    /// and says for each cue what its row does.
    #[test]
    fn a_large_files_import_fits_a_message_and_says_what_each_row_does() {
        use openlab_core::protocol::{ClientMessage, MAX_CLIENT_FRAME_BYTES, RequestId};
        let unsupported = (0..openlab_core::MAX_QLAB_CUES as u128)
            .map(|n| QlabUnsupported {
                qlab_id: uuid::Uuid::from_u128(n).to_string(),
                number: String::new(),
                name: String::new(),
                qlab_type: "Light".to_owned(),
                reason: QlabUnsupportedReason::CueType,
            })
            .collect();
        let report = QlabReport {
            unsupported,
            ..QlabReport::default()
        };
        let mut c = Choices::new(String::new(), report, Vec::new(), Vec::new());
        let mixed: Vec<_> = (0..c.cues.len())
            .map(|i| match i % 3 {
                0 => QlabCueAction::Placeholder,
                _ => QlabCueAction::Delete,
            })
            .collect();
        let uniform = |action| vec![action; mixed.len()];
        for rows in [
            uniform(QlabCueAction::Delete),
            uniform(QlabCueAction::Placeholder),
            mixed.clone(),
        ] {
            c.cues = rows;
            let request = c.request();
            let Request::ImportQlab {
                cues, other_cues, ..
            } = &request
            else {
                panic!("not an import");
            };
            let named: std::collections::HashMap<_, _> =
                cues.iter().map(|c| (&c.qlab_id, c.action)).collect();
            for (cue, action) in c.report.unsupported.iter().zip(&c.cues) {
                let done = named.get(&cue.qlab_id).unwrap_or(other_cues);
                assert_eq!(done, action, "{}", cue.qlab_id);
            }
            let message = ClientMessage::Request {
                id: RequestId(1),
                request,
            };
            let size = serde_json::to_vec(&message).unwrap().len();
            assert!(size <= MAX_CLIENT_FRAME_BYTES, "{size} bytes");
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
