// SPDX-License-Identifier: GPL-3.0-or-later

//! Find Missing Files: the cues whose files cannot be found; the operator points at a folder, the
//! engine searches it and lists what it found without changing anything, the operator ticks the
//! matches to use (and picks one where a file was found more than once), and Relink points the
//! ticked cues at them as one undo step. Not offered in Show Mode.

use std::collections::BTreeMap;

use eframe::egui::{self, ComboBox, Grid, RichText, ScrollArea};
use openlab_core::protocol::{RelinkReport, Request, ResultData, WireProblem};
use openlab_core::{Command, CueId, CueProperty, MediaRef};

use super::files::Wanted;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::strings::settings as words;
use crate::{cues, strings};

/// The search and what the operator chose of it.
#[derive(Default)]
pub struct State {
    pub folder: Option<String>,
    pub searching: bool,
    pub report: Option<RelinkReport>,
    /// Each cue found and the file chosen for it; `None`: left as it is.
    pub chosen: BTreeMap<CueId, Option<String>>,
}

/// The cues whose files are missing now.
pub fn missing(view: &View<'_>) -> Vec<CueId> {
    let store = &view.doc.store;
    let mut out: Vec<CueId> = store
        .broken()
        .filter(|(_, problems)| {
            problems
                .iter()
                .any(|p| matches!(p, WireProblem::MediaMissing { .. }))
        })
        .map(|(id, _)| id)
        .collect();
    out.sort_by_key(|id| store.index().path(*id));
    out
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if view.win.settings.missing.is_none() {
        return;
    }
    let mut open = true;
    let title = words::missing_title(view.doc.name());
    let which = Which::of(Tool::MissingFiles);
    tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        let doc = view.doc;
        let store = &doc.store;
        let name = |id: CueId| {
            store
                .cue(id)
                .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
        };
        let missing = missing(view);
        if missing.is_empty() {
            ui.label(words::NOTHING_MISSING);
        } else {
            ui.label(words::missing_count(missing.len()));
        }
        ui.horizontal(|ui| {
            let busy = view
                .win
                .settings
                .missing
                .as_ref()
                .is_some_and(|m| m.searching);
            if ui
                .add_enabled(
                    !busy && !missing.is_empty(),
                    egui::Button::new(words::SEARCH_FOLDER),
                )
                .clicked()
            {
                view.out.push(Do::Pick(
                    Wanted::Folder,
                    Box::new(|app, key, path| {
                        let Some(folder) = path.to_str().map(str::to_owned) else {
                            return;
                        };
                        app.search_folder(key, folder);
                    }),
                ));
            }
            if busy {
                ui.label(words::SEARCHING);
            }
        });
        let Some(state) = view.win.settings.missing.as_mut() else {
            return;
        };
        let Some(report) = &state.report else {
            ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for id in &missing {
                    ui.label(name(*id));
                }
            });
            return;
        };
        if let Some(folder) = &state.folder {
            ui.label(RichText::new(words::searched(folder)).small());
        }
        ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            Grid::new("matches")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for found in &report.matches {
                        let mut on = state.chosen.get(&found.cue).is_some_and(Option::is_some);
                        if ui.checkbox(&mut on, name(found.cue)).changed() {
                            state
                                .chosen
                                .insert(found.cue, on.then(|| found.file.clone()));
                        }
                        ui.label(RichText::new(&found.file).small());
                        ui.end_row();
                    }
                    for several in &report.ambiguous {
                        let now = state.chosen.get(&several.cue).cloned().flatten();
                        let mut pick = now.clone();
                        ui.label(name(several.cue));
                        ComboBox::from_id_salt(("candidates", several.cue.0))
                            .selected_text(pick.as_deref().unwrap_or(words::CHOOSE_ONE))
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut pick, None, words::LEAVE_IT);
                                for file in &several.candidates {
                                    ui.selectable_value(&mut pick, Some(file.clone()), file);
                                }
                            });
                        if pick != now {
                            state.chosen.insert(several.cue, pick);
                        }
                        ui.end_row();
                    }
                });
            if !report.unmatched.is_empty() {
                ui.label(words::not_found(report.unmatched.len()));
            }
            if report.truncated || report.capped {
                ui.label(words::SEARCH_CUT_SHORT);
            }
        });
        let ticked: Vec<(CueId, String)> = state
            .chosen
            .iter()
            .filter_map(|(cue, file)| Some((*cue, file.clone()?)))
            .collect();
        if ui
            .add_enabled(!ticked.is_empty(), egui::Button::new(words::RELINK))
            .clicked()
        {
            let commands: Vec<Command> = ticked
                .into_iter()
                .map(|(cue, file)| {
                    cues::set(
                        cue,
                        CueProperty::Media {
                            value: Some(MediaRef::new(file)),
                        },
                    )
                })
                .collect();
            view.out
                .push(Do::Edit(Command::Transaction { commands }, None));
            view.win.settings.missing = Some(State::default());
        }
    });
    if !open || view.doc.show_mode() {
        view.win.settings.missing = None;
    }
}

impl super::App {
    /// Searches a folder for the missing files, changing nothing.
    pub(super) fn search_folder(&mut self, key: crate::client::DocKey, folder: String) {
        if let Some(window) = self.window_mut(key)
            && let Some(state) = window.settings.missing.as_mut()
        {
            state.searching = true;
            state.folder = Some(folder.clone());
        }
        let call = self.client.request(
            key,
            Request::Relink {
                folder,
                preview: true,
            },
        );
        self.then(call, move |app, answer| {
            let Some(state) = app
                .window_mut(key)
                .and_then(|w| w.settings.missing.as_mut())
            else {
                return;
            };
            state.searching = false;
            match answer {
                Ok(body) => {
                    if let Some(ResultData::Relink(report)) = body.data {
                        state.chosen = report
                            .matches
                            .iter()
                            .map(|m| (m.cue, Some(m.file.clone())))
                            .collect();
                        state.report = Some(*report);
                    }
                }
                Err(failure) => {
                    let text = strings::failure(&failure);
                    if let Some(window) = app.window_mut(key) {
                        window.settings.problem = Some(text);
                    }
                }
            }
        });
    }
}
