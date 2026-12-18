// SPDX-License-Identifier: GPL-3.0-or-later

//! Find Missing Files: the cues whose files cannot be found; the operator points at a folder, the
//! engine searches it and lists what it found without changing anything, the operator ticks the
//! matches to use (and picks one where a file was found more than once), and Relink points the
//! ticked cues at them as one undo step. Not offered in Show Mode.

use std::collections::BTreeMap;

use eframe::egui::{self, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use openlab_core::protocol::{RelinkReport, Request, ResultData, WireProblem};
use openlab_core::{Command, CueId, CueProperty, MediaRef};

use super::controls::{self, Bezel, Button, Size, Tick};
use super::files::Wanted;
use super::questions::{Kind, Question, Reply};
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
    /// The file picked for a cue found more than once, kept while its tick is off.
    pub picked: BTreeMap<CueId, String>,
}

/// The sheet that asks which of several same-named files a cue should use: Use This File hands
/// back the one selected, Skip leaves the cue as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub cue: CueId,
    question: String,
    candidates: Vec<String>,
    /// How each is listed: from the searched folder down.
    shown: Vec<String>,
    pub selected: usize,
}

impl Choice {
    fn new(
        cue: CueId,
        title: &str,
        candidates: &[String],
        folder: Option<&str>,
        selected: usize,
    ) -> Self {
        let first = candidates.first().map_or("", String::as_str);
        let file = first.rsplit(['/', '\\']).next().unwrap_or(first);
        Self {
            cue,
            question: words::found_question(title, candidates.len(), file),
            shown: candidates.iter().map(|c| shown_from(folder, c)).collect(),
            candidates: candidates.to_vec(),
            selected,
        }
    }

    pub fn file(&self, at: usize) -> Option<&String> {
        self.candidates.get(at)
    }
}

/// `path` from the searched folder down, in this system's separators; the whole path when it
/// lies elsewhere. The engine sends paths in the show file's form, with `/`, while the folder
/// chosen is this system's own, so the two are compared with either separator alike.
fn shown_from(folder: Option<&str>, path: &str) -> String {
    let alike = |s: &str| s.replace('\\', "/");
    let path_alike = alike(path);
    folder
        .map(|f| alike(f).trim_end_matches('/').to_owned())
        .and_then(|f| {
            path_alike
                .strip_prefix(f.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
                .map(|rest| rest.replace('/', std::path::MAIN_SEPARATOR_STR))
        })
        .unwrap_or_else(|| path.to_owned())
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
        store.cue(id).map_or_else(
            || strings::CUE_GONE.to_owned(),
            |c| super::warnings::cue_title(store, c),
        )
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
    let folder = view
        .win
        .settings
        .missing
        .as_ref()
        .and_then(|m| m.folder.clone());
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
                // Cue-list order, as the Mac's rows: one file, or several to choose from.
                let mut rows: Vec<(CueId, Option<&String>, &[String])> = report
                    .matches
                    .iter()
                    .map(|m| (m.cue, Some(&m.file), &[][..]))
                    .chain(
                        report
                            .ambiguous
                            .iter()
                            .map(|a| (a.cue, None, a.candidates.as_slice())),
                    )
                    .collect();
                rows.sort_by_key(|(cue, ..)| store.index().path(*cue));
                for (cue, one, many) in rows {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let file = one.or_else(|| state.picked.get(&cue));
                    let on = state.chosen.get(&cue).is_some_and(Option::is_some);
                    let (use_left, use_right) = use_column;
                    let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                        pos2((use_left + use_right) / 2.0 - 8.0, rect.top()),
                        pos2(use_right, rect.bottom()),
                    )));
                    cell.set_height(ROW);
                    let tick = if on { Tick::On } else { Tick::Off };
                    let label = name(cue);
                    let clicked = cell
                        .add_enabled_ui(file.is_some(), |ui| {
                            ui.centered_and_justified(|ui| {
                                controls::check(ui, tick, "", Size::Regular)
                            })
                            .inner
                        })
                        .inner;
                    clicked.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &label)
                    });
                    if clicked.clicked()
                        && let Some(file) = file
                    {
                        state.chosen.insert(cue, (!on).then(|| file.clone()));
                    }
                    cell_text(ui, rect, cue_column, &label, &look);
                    if many.len() < 2 {
                        if let Some(file) = one {
                            cell_text(ui, rect, found_column, file, &look);
                        }
                        continue;
                    }
                    // Several: the file picked, or how many; Choose or Change opens the sheet.
                    let (left, right) = found_column;
                    let said = match state.picked.get(&cue) {
                        Some(file) => shown_from(folder.as_deref(), file),
                        None => words::found_several(many.len()),
                    };
                    let colour = if file.is_some() {
                        look.label
                    } else {
                        look.label_dim
                    };
                    let button = if file.is_some() {
                        words::FOUND_CHANGE
                    } else {
                        words::FOUND_PICK
                    };
                    let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                        pos2(left, rect.top()),
                        pos2(right, rect.bottom()),
                    )));
                    cell.set_height(ROW);
                    let mut open = false;
                    cell.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        open = Button::new(button)
                            .size(Size::Small)
                            .width(Button::new(button).size(Size::Small).fitting(ui).x + 14.0)
                            .bezel(Bezel::Inline)
                            .show(ui)
                            .clicked();
                        let room = ui.available_width() - 6.0;
                        let text = super::status::middle_cut(ui, &said, room);
                        ui.label(RichText::new(text).color(colour));
                    });
                    if open {
                        let selected = state
                            .picked
                            .get(&cue)
                            .and_then(|p| many.iter().position(|c| c == p))
                            .unwrap_or(0);
                        view.out
                            .push(Do::Question(Question::new(Kind::MissingFile(Box::new(
                                Choice::new(cue, &name(cue), many, folder.as_deref(), selected),
                            )))));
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
    /// Asks, one sheet after the other, which file each cue found more than once should use.
    fn ask_which(
        &mut self,
        key: crate::client::DocKey,
        folder: Option<String>,
        asks: Vec<(CueId, Vec<String>)>,
    ) {
        let mut asks = asks;
        if let Some(doc) = self.client.doc(key) {
            asks.sort_by_key(|(cue, _)| doc.store.index().path(*cue));
        }
        for (cue, files) in asks {
            let title = self.client.doc(key).map_or_else(String::new, |doc| {
                doc.store.cue(cue).map_or_else(
                    || strings::CUE_GONE.to_owned(),
                    |c| super::warnings::cue_title(&doc.store, c),
                )
            });
            let choice = Choice::new(cue, &title, &files, folder.as_deref(), 0);
            let question = Question::new(Kind::MissingFile(Box::new(choice)));
            self.questions.push_back((Some(key), question));
        }
    }

    /// Use This File: the cue takes the file and its tick comes on.
    pub(super) fn use_found_file(
        &mut self,
        key: crate::client::DocKey,
        choice: &Choice,
        at: usize,
    ) {
        let Some(file) = choice.file(at).cloned() else {
            return;
        };
        if let Some(state) = self
            .window_mut(key)
            .and_then(|w| w.settings.missing.as_mut())
        {
            state.picked.insert(choice.cue, file.clone());
            state.chosen.insert(choice.cue, Some(file));
        }
    }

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
                        state.picked.clear();
                        let folder = state.folder.clone();
                        let asks: Vec<_> = report
                            .ambiguous
                            .iter()
                            .map(|a| (a.cue, a.candidates.clone()))
                            .collect();
                        state.report = Some(*report);
                        app.ask_which(key, folder, asks);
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

/// The choice sheet as the Mac's: the question over the files, one a row, then Skip at the left
/// and Use This File at the right.
pub fn choice(ui: &mut Ui, choice: &mut Choice) -> Option<Reply> {
    use super::theme::Look;
    let look = Look::from(ui);
    let width = ui.available_width();
    let top = ui.max_rect().top();
    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
    let said = ui.painter().layout(
        choice.question.clone(),
        controls::font(Size::Regular),
        look.label,
        width,
    );
    let (at, response) = ui.allocate_exact_size(said.size(), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &choice.question));
    ui.painter().galley(at.min, said, look.label);
    ui.add_space(10.0);
    let button_height = Button::new(strings::CANCEL).fitting(ui).y;
    let bottom = top + CHOICE_HEIGHT - 16.0 - 16.0 - button_height - 14.0;
    let left = ui.cursor().left();
    let table = Rect::from_min_max(
        pos2(left, ui.cursor().top()),
        pos2(left + width, bottom.max(ui.cursor().top() + 60.0)),
    );
    ui.allocate_rect(table, Sense::hover());
    ui.painter().rect_filled(table, 0, look.row);
    let inner = table.shrink(1.0);
    let mut rows = ui.new_child(UiBuilder::new().max_rect(inner));
    rows.set_clip_rect(inner.intersect(rows.clip_rect()));
    let count = choice.candidates.len();
    let last = count.saturating_sub(1);
    let moved = ui.input(|i| {
        (i.key_pressed(egui::Key::ArrowDown) as isize)
            - (i.key_pressed(egui::Key::ArrowUp) as isize)
    });
    if moved != 0 {
        choice.selected = choice.selected.saturating_add_signed(moved).min(last);
    }
    ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("missing choice")
        .show(&mut rows, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for (i, shown) in choice.shown.iter().enumerate() {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), CHOICE_ROW), Sense::click());
                let on = choice.selected == i;
                response
                    .widget_info(|| egui::WidgetInfo::selected(egui::Role::Row, true, on, shown));
                if response.clicked() {
                    choice.selected = i;
                }
                ui.painter()
                    .rect_filled(rect, 0, controls::row_fill(&look, i, on, true));
                let colour = if on { look.on_selection } else { look.label };
                let text = super::status::middle_cut(ui, shown, rect.width() - 8.0);
                ui.painter().text(
                    pos2(rect.left() + 4.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    text,
                    controls::font(Size::Regular),
                    colour,
                );
                if on && moved != 0 {
                    ui.scroll_to_rect(rect, None);
                }
            }
        });
    ui.painter().rect_stroke(
        table,
        0,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    ui.add_space(14.0);
    let bar = Rect::from_min_size(ui.cursor().min, vec2(width, button_height));
    ui.allocate_rect(bar, Sense::hover());
    let mut reply = None;
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let use_it = Button::new(words::FOUND_USE)
        .default_button(true)
        .width(BUTTON.max(110.0))
        .show(&mut right)
        .clicked();
    let mut left_side = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let skip = Button::new(words::FOUND_SKIP)
        .width(BUTTON)
        .show(&mut left_side)
        .clicked();
    if use_it || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        reply = Some(Reply::UseFile(choice.selected));
    } else if skip {
        reply = Some(Reply::No);
    }
    reply
}

const CHOICE_HEIGHT: f32 = 300.0;
const CHOICE_ROW: f32 = 22.0;

#[cfg(test)]
mod tests {
    use super::shown_from;
    use std::path::MAIN_SEPARATOR;

    /// A file the engine found, in the show file's form with `/`, is listed from the searched
    /// folder down even when that folder is written with this system's `\`.
    #[test]
    fn a_found_file_is_listed_from_the_searched_folder_whatever_its_separators() {
        let want = format!("a{MAIN_SEPARATOR}gone.wav");
        assert_eq!(
            shown_from(Some(r"C:\show\found"), "C:/show/found/a/gone.wav"),
            want
        );
        assert_eq!(
            shown_from(Some("/show/found/"), "/show/found/a/gone.wav"),
            want
        );
        assert_eq!(
            shown_from(Some("/show/found"), "/elsewhere/gone.wav"),
            "/elsewhere/gone.wav"
        );
        assert_eq!(shown_from(None, "x/gone.wav"), "x/gone.wav");
    }
}
