// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's questions, one at a time over the window they are about. Keys for GO and panic go on
//! working under them.

use eframe::egui::{self, Key, RichText, ScrollArea, TextEdit, Ui};
use openlab_core::protocol::RecoveryEntryInfo;
use openlab_core::{Cue, CueListId};

use super::theme::Look;
use crate::{paste, strings};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Something did not work, and it needs saying.
    Problem {
        title: &'static str,
        text: String,
    },
    QuitPlaying,
    ClosePlaying,
    Unsaved {
        name: String,
    },
    /// The file has a newer autosave.
    Recovery {
        path: String,
        name: String,
        modified_ms: i64,
    },
    /// The autosaves there are.
    Recover {
        entries: Vec<RecoveryEntryInfo>,
    },
    Renumber,
    LoadToTime,
    SelectCue,
    RenameList {
        list: CueListId,
    },
    DeleteList {
        list: CueListId,
        name: String,
        cues: usize,
    },
    /// What becomes of a QLab workspace's parts in the new workspace.
    QlabImport(Box<super::qlab_import::Choices>),
    /// Which properties of the copied cue go onto the selected cues.
    PasteProperties {
        source: Box<Cue>,
        count: usize,
        offered: Vec<(paste::Category, Vec<paste::Prop>)>,
        ticked: Vec<paste::Prop>,
    },
}

#[derive(Clone, Debug)]
pub struct Question {
    pub kind: Kind,
    /// What is typed, where something is.
    pub text: String,
    /// The second field.
    pub second: String,
    /// Why what was typed cannot be.
    pub problem: Option<&'static str>,
    /// An autosave whose Delete was pressed once.
    sure: Option<usize>,
    new: bool,
}

impl Question {
    pub fn new(kind: Kind) -> Self {
        Self::with(kind, String::new())
    }

    pub fn with(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            second: String::new(),
            problem: None,
            sure: None,
            new: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// Cancel, or a problem read.
    No,
    Yes,
    /// Unsaved changes: close without them.
    Discard,
    /// The autosave at this place of the list.
    OpenAutosave(usize),
    DeleteAutosave(usize),
}

pub fn show(ctx: &egui::Context, question: &mut Question) -> Option<Reply> {
    let mut reply = None;
    let modal = egui::Modal::new(egui::Id::unique("question")).show(ctx, |ui| {
        let wide = matches!(question.kind, Kind::PasteProperties { .. });
        let wide_import = matches!(question.kind, Kind::QlabImport(_));
        ui.set_width(if wide_import {
            560.0
        } else if wide {
            620.0
        } else {
            380.0
        });
        ui.spacing_mut().item_spacing.y = 8.0;
        reply = contents(ui, question);
    });
    if reply.is_none() && modal.should_close() && !matches!(question.kind, Kind::Problem { .. }) {
        reply = Some(Reply::No);
    }
    reply
}

fn title(kind: &Kind) -> String {
    match kind {
        Kind::Problem { title, .. } => (*title).to_owned(),
        Kind::QuitPlaying | Kind::ClosePlaying => strings::PLAYING_TITLE.to_owned(),
        Kind::Unsaved { name } => strings::unsaved_title(name),
        Kind::Recovery { .. } => strings::RECOVERY_TITLE.to_owned(),
        Kind::Recover { .. } => strings::RECOVER_TITLE.to_owned(),
        Kind::Renumber => strings::RENUMBER_TITLE.to_owned(),
        Kind::LoadToTime => strings::LOAD_TITLE.to_owned(),
        Kind::SelectCue => strings::SELECT_TITLE.to_owned(),
        Kind::RenameList { .. } => strings::RENAME_TITLE.to_owned(),
        Kind::DeleteList { name, .. } => strings::delete_list_title(name),
        Kind::QlabImport(_) => strings::settings::QLAB_TITLE.to_owned(),
        Kind::PasteProperties { source, count, .. } => {
            strings::paste_title(&source.display_name(), *count)
        }
    }
}

fn contents(ui: &mut Ui, question: &mut Question) -> Option<Reply> {
    ui.label(RichText::new(title(&question.kind)).size(17.0).strong());
    if let Kind::QlabImport(choices) = &mut question.kind {
        return super::qlab_import::contents(ui, choices);
    }
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let mut reply = None;
    let kind = question.kind.clone();
    match &kind {
        Kind::Problem { text, .. } => {
            ui.label(text);
            buttons(ui, &mut reply, &[(strings::OK, Reply::No)]);
            if enter {
                reply = Some(Reply::No);
            }
        }
        Kind::QuitPlaying | Kind::ClosePlaying => {
            ui.label(if kind == Kind::QuitPlaying {
                strings::QUIT_PLAYING
            } else {
                strings::CLOSE_PLAYING
            });
            // Enter answers neither: stopping a show takes a click.
            buttons(
                ui,
                &mut reply,
                &[
                    (strings::CANCEL, Reply::No),
                    (strings::STOP_AND_CLOSE, Reply::Yes),
                ],
            );
        }
        Kind::Unsaved { .. } => {
            ui.label(strings::UNSAVED_TEXT);
            buttons(
                ui,
                &mut reply,
                &[
                    (strings::SAVE, Reply::Yes),
                    (strings::DONT_SAVE, Reply::Discard),
                    (strings::CANCEL, Reply::No),
                ],
            );
            if enter {
                reply = Some(Reply::Yes);
            }
        }
        Kind::Recovery {
            name, modified_ms, ..
        } => {
            ui.label(strings::recovery_text(name));
            ui.label(strings::ago(now_ms(), *modified_ms));
            buttons(
                ui,
                &mut reply,
                &[
                    (strings::RECOVERY_RESTORE, Reply::Yes),
                    (strings::RECOVERY_IGNORE, Reply::Discard),
                    (strings::CANCEL, Reply::No),
                ],
            );
        }
        Kind::Recover { entries } => recover(ui, question, entries, &mut reply),
        Kind::Renumber => {
            field(ui, question, strings::RENUMBER_START, false);
            field(ui, question, strings::RENUMBER_STEP, true);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::LoadToTime => {
            field(ui, question, strings::LOAD_TIME, false);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::SelectCue => {
            field(ui, question, strings::SELECT_PROMPT, false);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::RenameList { .. } => {
            field(ui, question, strings::LIST_NAME, false);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::DeleteList { cues, .. } => {
            ui.label(strings::delete_list_text(*cues));
            buttons(
                ui,
                &mut reply,
                &[
                    (strings::action(super::actions::Action::Delete), Reply::Yes),
                    (strings::CANCEL, Reply::No),
                ],
            );
        }
        Kind::QlabImport(_) => {}
        Kind::PasteProperties { .. } => paste_properties(ui, question, &mut reply, enter),
    }
    reply
}

/// A tick per property, under its category, with ticks for all and none.
fn paste_properties(ui: &mut Ui, question: &mut Question, reply: &mut Option<Reply>, enter: bool) {
    let Kind::PasteProperties {
        offered, ticked, ..
    } = &mut question.kind
    else {
        return;
    };
    ui.horizontal(|ui| {
        if ui.button(strings::TICK_ALL).clicked() {
            *ticked = offered
                .iter()
                .flat_map(|(_, props)| props.iter().copied())
                .collect();
        }
        if ui.button(strings::TICK_NONE).clicked() {
            ticked.clear();
        }
    });
    // Two columns, as tall as the window lets them be, so most lists need no scrolling.
    let tall = (ui.ctx().content_rect().height() * 0.6).max(160.0);
    let rows: usize = offered.iter().map(|(_, props)| props.len() + 1).sum();
    let mut left = 0;
    let split = offered
        .iter()
        .position(|(_, props)| {
            left += props.len() + 1;
            left * 2 >= rows
        })
        .map_or(offered.len(), |i| i + 1);
    ScrollArea::vertical().max_height(tall).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let (first, second) = offered.split_at(split);
        ui.columns(2, |columns| {
            for (column, part) in columns.iter_mut().zip([first, second]) {
                for (category, props) in part {
                    column.add_space(4.0);
                    column.label(RichText::new(strings::paste_category(*category)).strong());
                    for prop in props {
                        let mut on = ticked.contains(prop);
                        if column
                            .checkbox(&mut on, strings::paste_property(*prop))
                            .changed()
                        {
                            ticked.retain(|p| p != prop);
                            if on {
                                ticked.push(*prop);
                            }
                        }
                    }
                }
            }
        });
    });
    let any = !ticked.is_empty();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let paste = egui::Button::new(strings::PASTE_APPLY).min_size(egui::vec2(76.0, 26.0));
        if ui.add_enabled(any, paste).clicked() {
            *reply = Some(Reply::Yes);
        }
        let cancel = egui::Button::new(strings::CANCEL).min_size(egui::vec2(76.0, 26.0));
        if ui.add(cancel).clicked() {
            *reply = Some(Reply::No);
        }
    });
    if enter && any {
        *reply = Some(Reply::Yes);
    }
}

fn buttons(ui: &mut Ui, reply: &mut Option<Reply>, all: &[(&str, Reply)]) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (name, answer) in all {
            let button = egui::Button::new(*name).min_size(egui::vec2(76.0, 26.0));
            if ui.add(button).clicked() {
                *reply = Some(answer.clone());
            }
        }
    });
}

fn confirm(ui: &mut Ui, question: &Question, reply: &mut Option<Reply>, enter: bool) {
    if let Some(problem) = question.problem {
        ui.label(RichText::new(problem).color(Look::from(ui).red));
    }
    buttons(
        ui,
        reply,
        &[(strings::OK, Reply::Yes), (strings::CANCEL, Reply::No)],
    );
    if enter {
        *reply = Some(Reply::Yes);
    }
}

fn field(ui: &mut Ui, question: &mut Question, name: &str, second: bool) {
    ui.horizontal(|ui| {
        ui.label(name);
        let text = if second {
            &mut question.second
        } else {
            &mut question.text
        };
        let response = ui.add(TextEdit::singleline(text).desired_width(200.0));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
        if question.new && !second {
            response.request_focus();
            question.new = false;
        }
    });
}

fn recover(
    ui: &mut Ui,
    question: &mut Question,
    entries: &[RecoveryEntryInfo],
    reply: &mut Option<Reply>,
) {
    if entries.is_empty() {
        ui.label(strings::RECOVER_NONE);
    } else {
        ui.label(strings::RECOVER_TEXT);
    }
    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        for (i, entry) in entries.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(210.0);
                    let name = entry.show_name.as_deref().unwrap_or(strings::UNTITLED);
                    ui.add(egui::Label::new(name).truncate());
                    if let Some(ms) = entry.modified_ms {
                        let ago = strings::ago(now_ms(), ms);
                        ui.label(RichText::new(ago).size(12.0).weak());
                    }
                });
                if ui.button(strings::RECOVER_OPEN).clicked() {
                    *reply = Some(Reply::OpenAutosave(i));
                }
                // Gone for good: pressed twice.
                let sure = question.sure == Some(i);
                let name = if sure {
                    strings::RECOVER_DELETE_SURE
                } else {
                    strings::RECOVER_DELETE
                };
                if ui.button(name).clicked() {
                    if sure {
                        question.sure = None;
                        *reply = Some(Reply::DeleteAutosave(i));
                    } else {
                        question.sure = Some(i);
                    }
                }
            });
            ui.separator();
        }
    });
    buttons(ui, reply, &[(strings::OK, Reply::No)]);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
