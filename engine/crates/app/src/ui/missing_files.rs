// SPDX-License-Identifier: GPL-3.0-or-later

//! Find Missing Files: the cues whose files cannot be found; the operator points at a folder, the
//! engine searches it and lists what it found without changing anything, the operator ticks the
//! matches to use (and picks one where a file was found more than once), and Relink points the
//! ticked cues at them as one undo step. Not offered in Show Mode.

use std::collections::BTreeMap;

use eframe::egui::{self, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use openlab_core::protocol::{RelinkReport, Request, ResultData, WireProblem};
use openlab_core::{Command, CueId, CueProperty, MediaRef};

use super::controls::{self, Button, Size, Tick};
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
        if contents(ui, view) {
            view.win.settings.missing = None;
        }
    });
    if !open || view.doc.show_mode() {
        view.win.settings.missing = None;
    }
}

/// Room round the window's parts and between them, the table's row, and its first two columns.
const INSET: f32 = 16.0;
const GAP: f32 = 10.0;
const ROW: f32 = 24.0;
const USE_WIDTH: f32 = 36.0;
const CUE_WIDTH: f32 = 170.0;
const BUTTON: f32 = 90.0;

/// The window as the macOS app's: what to do, Choose Folder and the folder searched, the table of
/// what was found (Use, Used by, File found), a line saying how the search went, then Close and
/// Relink at the right. Returns whether Close was pressed.
fn contents(ui: &mut Ui, view: &mut View<'_>) -> bool {
    let look = view.look;
    let whole = super::status::whole(ui);
    ui.expand_to_include_rect(ui.max_rect());
    let area = whole.shrink2(vec2(INSET, 14.0));
    let doc = view.doc;
    let store = &doc.store;
    let name = |id: CueId| {
        store
            .cue(id)
            .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
    };
    let missing = missing(view);
    let mut closed = false;
    let mut layout = ui.new_child(UiBuilder::new().max_rect(area));
    let ui = &mut layout;
    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
    let intro = ui.painter().layout(
        strings::MISSING_INTRO.to_owned(),
        controls::font(Size::Regular),
        look.label,
        area.width(),
    );
    let (at, _) = ui.allocate_exact_size(intro.size(), Sense::hover());
    ui.painter().galley(at.min, intro, look.label);
    ui.add_space(GAP);
    let busy = view
        .win
        .settings
        .missing
        .as_ref()
        .is_some_and(|m| m.searching);
    ui.horizontal(|ui| {
        let choose = ui
            .add_enabled_ui(!busy && !missing.is_empty(), |ui| {
                Button::new(strings::MISSING_CHOOSE).show(ui).clicked()
            })
            .inner;
        if choose {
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
        let folder = view
            .win
            .settings
            .missing
            .as_ref()
            .and_then(|m| m.folder.clone());
        if let Some(folder) = folder {
            let room = ui.available_width();
            let shown = super::status::middle_cut(ui, &folder, room);
            ui.label(RichText::new(shown).color(look.label));
        }
    });
    ui.add_space(GAP);
    let Some(state) = view.win.settings.missing.as_mut() else {
        return false;
    };
    // The summary and the buttons take the bottom; the table the rest.
    let button_height = Button::new(words::RELINK).fitting(ui).y.max(32.0);
    let line = Size::Regular.line();
    let table_bottom = area.bottom() - button_height - GAP - line - GAP;
    let table = Rect::from_min_max(
        pos2(area.left(), ui.cursor().top()),
        pos2(area.right(), table_bottom.max(ui.cursor().top() + 60.0)),
    );
    ui.allocate_rect(table, Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(table, 0, look.row);
    let inner = table.shrink(1.0);
    let found_width = (inner.width()
        - controls::TABLE_LEAD
        - USE_WIDTH
        - CUE_WIDTH
        - 2.0 * controls::CELL_SPACING
        - 4.0)
        .max(80.0);
    let columns = controls::table_columns(inner.left(), &[USE_WIDTH, CUE_WIDTH, found_width]);
    let &[use_column, cue_column, found_column] = columns.as_slice() else {
        return false;
    };
    let header = Rect::from_min_size(inner.min, vec2(inner.width(), controls::HEADER_HEIGHT));
    painter.rect_filled(header, 0, look.bar);
    for (i, (column, title)) in columns.iter().zip(strings::MISSING_COLUMNS).enumerate() {
        controls::header_cell(&painter, header.top(), *column, title, &look, i == 2);
    }
    painter.line_segment(
        [
            pos2(header.left(), header.bottom() - 0.5),
            pos2(header.right(), header.bottom() - 0.5),
        ],
        egui::Stroke::new(1.0, look.line),
    );
    let body = Rect::from_min_max(pos2(inner.left(), header.bottom()), inner.max);
    // The empty table is banded to its foot, as AppKit's.
    let mut band = 0;
    let mut y = body.top();
    while y < body.bottom() {
        let rect = Rect::from_min_max(
            pos2(body.left(), y),
            pos2(body.right(), (y + ROW).min(body.bottom())),
        );
        painter.rect_filled(rect, 0, controls::row_fill(&look, band, false, true));
        band += 1;
        y += ROW;
    }
    if let Some(report) = &state.report {
        let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
        rows.set_clip_rect(body.intersect(rows.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("missing rows")
            .show(&mut rows, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for found in &report.matches {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let on = state.chosen.get(&found.cue).is_some_and(Option::is_some);
                    let (use_left, use_right) = use_column;
                    let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                        pos2((use_left + use_right) / 2.0 - 8.0, rect.top()),
                        pos2(use_right, rect.bottom()),
                    )));
                    cell.set_height(ROW);
                    let tick = if on { Tick::On } else { Tick::Off };
                    let label = name(found.cue);
                    let clicked = cell
                        .centered_and_justified(|ui| controls::check(ui, tick, "", Size::Regular))
                        .inner;
                    clicked.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &label)
                    });
                    if clicked.clicked() {
                        state
                            .chosen
                            .insert(found.cue, (!on).then(|| found.file.clone()));
                    }
                    cell_text(ui, rect, cue_column, &label, &look);
                    cell_text(ui, rect, found_column, &found.file, &look);
                }
                for several in &report.ambiguous {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    cell_text(ui, rect, cue_column, &name(several.cue), &look);
                    let now = state.chosen.get(&several.cue).cloned().flatten();
                    let (left, right) = found_column;
                    let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                        pos2(left, rect.top()),
                        pos2(right, rect.bottom()),
                    )));
                    cell.set_height(ROW);
                    let shown = now.as_deref().unwrap_or(words::CHOOSE_ONE);
                    let mut pick = None;
                    cell.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        controls::popup(ui, shown, None, Size::Small, false, |ui| {
                            if ui.button(words::LEAVE_IT).clicked() {
                                pick = Some(None);
                            }
                            for file in &several.candidates {
                                if ui.button(file).clicked() {
                                    pick = Some(Some(file.clone()));
                                }
                            }
                        });
                    });
                    if let Some(pick) = pick {
                        state.chosen.insert(several.cue, pick);
                    }
                }
            });
    }
    painter.rect_stroke(
        table,
        0,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    ui.add_space(GAP);
    let summary = summary(state, missing.len(), busy);
    let said = ui.painter().layout(
        summary.clone(),
        controls::font(Size::Regular),
        look.label,
        area.width(),
    );
    let (at, response) = ui.allocate_exact_size(vec2(area.width(), said.size().y), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &summary));
    ui.painter().galley(at.min, said, look.label);
    let ticked: Vec<(CueId, String)> = state
        .chosen
        .iter()
        .filter_map(|(cue, file)| Some((*cue, file.clone()?)))
        .collect();
    let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - button_height), area.max);
    let mut buttons = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 8.0;
    let relink = buttons
        .add_enabled_ui(!ticked.is_empty(), |ui| {
            Button::new(words::RELINK)
                .default_button(true)
                .width(BUTTON)
                .show(ui)
                .clicked()
        })
        .inner;
    if Button::new(strings::MISSING_CLOSE)
        .width(BUTTON)
        .show(&mut buttons)
        .clicked()
    {
        closed = true;
    }
    let enter =
        buttons.input(|i| i.key_pressed(egui::Key::Enter)) && !buttons.ctx().text_edit_focused();
    if (relink || enter) && !ticked.is_empty() {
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
    closed
}

/// A cell's words, cut to its column, on the row's text line.
fn cell_text(ui: &Ui, row: Rect, (left, right): (f32, f32), text: &str, look: &super::theme::Look) {
    let shown = super::status::middle_cut(ui, text, right - left);
    ui.painter().text(
        pos2(left, row.center().y),
        egui::Align2::LEFT_CENTER,
        shown,
        controls::font(Size::Regular),
        look.label,
    );
}

/// How the search went, in one line under the table.
fn summary(state: &State, missing: usize, busy: bool) -> String {
    if busy {
        return words::SEARCHING.to_owned();
    }
    let Some(report) = &state.report else {
        return if missing == 0 {
            words::NOTHING_MISSING.to_owned()
        } else {
            words::missing_count(missing)
        };
    };
    let found = report.matches.len() + report.ambiguous.len();
    let mut parts = vec![strings::missing_found(
        found,
        found + report.unmatched.len(),
    )];
    if !report.unmatched.is_empty() {
        parts.push(words::not_found(report.unmatched.len()));
    }
    if report.truncated || report.capped {
        parts.push(words::SEARCH_CUT_SHORT.to_owned());
    }
    parts.join(" ")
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
