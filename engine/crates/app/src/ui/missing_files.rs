// SPDX-License-Identifier: GPL-3.0-or-later

//! Find Missing Files: the cues' files and the stages' masks that cannot be found; the operator
//! points at a folder, the engine searches it and lists what it found without changing anything,
//! the operator ticks the matches to use (and picks one where a file was found more than once),
//! and Relink points the ticked cues and stages at them as one undo step. Not offered in Show
//! Mode.

use eframe::egui::{self, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use openlab_core::protocol::{RelinkReport, Request, ResultData, WireProblem};
use openlab_core::{Command, CueId, CueProperty, MediaRef, StageId, StageProperty, Workspace};

use super::controls::{self, Bezel, Button, Size, Tick};
use super::files::Wanted;
use super::inspector::basics::whole_path;
use super::questions::{Kind, Question, Reply};
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::client::DocKey;
use crate::store::Store;
use crate::strings::settings as words;
use crate::{cues, strings};

/// What a missing file belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Cue(CueId),
    /// A stage, whose mask it is.
    Mask(StageId),
}

/// One missing file that was found, once or several times.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    owner: Owner,
    title: String,
    /// The reference its owner had when the search answered: an edit made meanwhile wins.
    was: Option<MediaRef>,
    /// The files of its name, as the engine sends them.
    files: Vec<String>,
    chosen: Option<String>,
    ticked: bool,
}

/// The search and what the operator chose of it.
#[derive(Default)]
pub struct State {
    folder: Option<String>,
    /// A search or a relink is waiting for the engine.
    busy: bool,
    rows: Vec<Found>,
    /// How the search or the relink went, under the table.
    summary: String,
}

/// The sheet that asks which of several same-named files a cue or stage should use: Use This File hands
/// back the one selected, Skip leaves it as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    owner: Owner,
    question: String,
    candidates: Vec<String>,
    /// How each is listed: from the searched folder down.
    shown: Vec<String>,
    pub selected: usize,
}

impl Choice {
    fn new(row: &Found, store: &Store, folder: Option<&str>) -> Self {
        let first = row.files.first().map_or("", String::as_str);
        let file = first.rsplit(['/', '\\']).next().unwrap_or(first);
        let chosen = row.chosen.as_ref();
        Self {
            owner: row.owner,
            question: words::found_question(&row.title, row.files.len(), file),
            shown: (row.files.iter())
                .map(|f| shown_from(folder, &whole_path(store, f)))
                .collect(),
            selected: chosen
                .and_then(|c| row.files.iter().position(|f| f == c))
                .unwrap_or(0),
            candidates: row.files.clone(),
        }
    }

    fn file(&self, at: usize) -> Option<&String> {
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

/// Whether a cue or a stage's mask is missing its file.
pub fn any(store: &Store) -> bool {
    still_missing(store, &[]) > 0
}

/// How many files are missing now, but for those of `but`.
fn still_missing(store: &Store, but: &[Owner]) -> usize {
    let cues = store.broken().filter(|(id, problems)| {
        !but.contains(&Owner::Cue(*id))
            && problems
                .iter()
                .any(|p| matches!(p, WireProblem::MediaMissing { .. }))
    });
    let masks = store.stages.iter().filter(|e| {
        e.mask_missing
            && !but.contains(&Owner::Mask(e.stage))
            && file_of(store.workspace(), store, Owner::Mask(e.stage)).is_some()
    });
    cues.count() + masks.count()
}

/// The file an owner names now.
fn file_of(ws: &Workspace, store: &Store, owner: Owner) -> Option<MediaRef> {
    match owner {
        Owner::Cue(id) => store.cue(id)?.kind.media().cloned(),
        Owner::Mask(id) => ws.stages.iter().find(|s| s.id == id)?.mask.clone(),
    }
}

/// What a search found: the cues in cue-list order, then the stages' masks in stage order.
fn found(store: &Store, report: &RelinkReport) -> Vec<Found> {
    let mut cues: Vec<(CueId, Vec<String>)> = report
        .matches
        .iter()
        .map(|m| (m.cue, vec![m.file.clone()]))
        .chain(
            report
                .ambiguous
                .iter()
                .map(|a| (a.cue, a.candidates.clone())),
        )
        .collect();
    cues.sort_by_key(|(cue, _)| store.index().path(*cue));
    let ws = store.workspace();
    let row = |owner, title, files: Vec<String>| {
        let chosen = match files.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        };
        Found {
            owner,
            title,
            was: file_of(ws, store, owner),
            ticked: chosen.is_some(),
            chosen,
            files,
        }
    };
    let cues = cues.into_iter().filter_map(|(id, files)| {
        let title = super::warnings::cue_title(store, store.cue(id)?);
        Some(row(Owner::Cue(id), title, files))
    });
    let masks = ws.stages.iter().filter_map(|stage| {
        let found = report.masks.iter().find(|m| m.stage == stage.id)?;
        let title = strings::problems::mask_title(&stage.name);
        (!found.files.is_empty()).then(|| row(Owner::Mask(stage.id), title, found.files.clone()))
    });
    cues.chain(masks).collect()
}

/// How a search went, in one line.
fn search_summary(rows: usize, report: &RelinkReport) -> String {
    let masks = report.masks.iter().filter(|m| m.files.is_empty()).count();
    let lost = report.unmatched.len() + masks;
    let mut parts = vec![strings::missing_found(rows, rows + lost)];
    if lost > 0 {
        parts.push(words::not_found(lost));
    }
    if report.truncated {
        parts.push(words::SEARCH_CUT_SHORT.to_owned());
    }
    if report.capped {
        parts.push(words::SEARCH_CAPPED.to_owned());
    }
    parts.join(" ")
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
pub(super) const INSET: f32 = 16.0;
pub(super) const GAP: f32 = 10.0;
pub(super) const ROW: f32 = 24.0;
const USE_WIDTH: f32 = 36.0;
const CUE_WIDTH: f32 = 170.0;
pub(super) const BUTTON: f32 = 90.0;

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
    let Some(state) = view.win.settings.missing.as_mut() else {
        return false;
    };
    let busy = state.busy;
    let folder = state.folder.clone();
    ui.horizontal(|ui| {
        let choose = ui
            .add_enabled_ui(!busy, |ui| {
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
        if let Some(folder) = &folder {
            let room = ui.available_width();
            let shown =
                controls::middle_cut(ui.painter(), folder, room, &controls::font(Size::Regular));
            ui.label(RichText::new(shown).color(look.label_dim))
                .on_hover_text(folder);
        }
    });
    ui.add_space(GAP);
    // The summary and the buttons take the bottom; the table the rest.
    let button_height = Button::new(words::RELINK).fitting(ui).y.max(32.0);
    let said = ui.painter().layout(
        state.summary.clone(),
        controls::font(Size::Regular),
        look.label,
        area.width(),
    );
    let line = said.size().y.max(Size::Regular.line());
    let table_bottom = area.bottom() - button_height - GAP - line - GAP;
    let table = Rect::from_min_max(
        pos2(area.left(), ui.cursor().top()),
        pos2(area.right(), table_bottom.max(ui.cursor().top() + 60.0)),
    );
    ui.allocate_rect(table, Sense::hover());
    let (columns, body) = table_ground(
        ui.painter(),
        table,
        &strings::MISSING_COLUMNS,
        &look,
        |room| vec![USE_WIDTH, CUE_WIDTH, room - USE_WIDTH - CUE_WIDTH],
    );
    let &[use_column, cue_column, found_column] = columns.as_slice() else {
        return false;
    };
    let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
    rows.set_clip_rect(body.intersect(rows.clip_rect()));
    ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("missing rows")
        .show(&mut rows, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            row_bands(ui, ROW, 0, &look);
            for item in &mut state.rows {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                let ui = &mut controls::keyed(ui, item.owner);
                let (use_left, use_right) = use_column;
                let mut cell = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
                    pos2((use_left + use_right) / 2.0 - 8.0, rect.top()),
                    pos2(use_right, rect.bottom()),
                )));
                cell.set_height(ROW);
                let on = item.ticked;
                let tick = if on { Tick::On } else { Tick::Off };
                let clicked = cell
                    .add_enabled_ui(item.chosen.is_some() && !busy, |ui| {
                        ui.centered_and_justified(|ui| controls::check(ui, tick, "", Size::Regular))
                            .inner
                    })
                    .inner;
                clicked.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &item.title)
                });
                if clicked.clicked() {
                    item.ticked = !on;
                }
                cell_text(ui, rect, cue_column, &item.title, look.label, &item.title);
                // The file, or how many there are to pick from, at the column's left; where
                // there are several, the button that asks at its right.
                let (left, right) = found_column;
                let whole = item.chosen.as_ref().map(|f| whole_path(store, f));
                let (said, colour) = match &whole {
                    Some(file) => (shown_from(folder.as_deref(), file), look.label),
                    None => (words::found_several(item.files.len()), look.label_dim),
                };
                let tip = whole.unwrap_or_default();
                if item.files.len() < 2 {
                    cell_text(ui, rect, found_column, &said, colour, &tip);
                    continue;
                }
                let button = if item.chosen.is_some() {
                    words::FOUND_CHANGE
                } else {
                    words::FOUND_PICK
                };
                let width = Button::new(button).size(Size::Small).fitting(ui).x + 14.0;
                cell_text(ui, rect, (left, right - width - 6.0), &said, colour, &tip);
                let mut cell = ui.new_child(
                    UiBuilder::new()
                        .max_rect(Rect::from_min_max(
                            pos2(right - width, rect.top()),
                            pos2(right, rect.bottom()),
                        ))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                let open = cell
                    .add_enabled_ui(!busy, |ui| {
                        Button::new(button)
                            .size(Size::Small)
                            .width(width)
                            .bezel(Bezel::Inline)
                            .show(ui)
                            .clicked()
                    })
                    .inner;
                if open {
                    let choice = Choice::new(item, store, folder.as_deref());
                    view.out
                        .push(Do::Question(Question::new(Kind::MissingFile(Box::new(
                            choice,
                        )))));
                }
            }
        });
    ui.painter().rect_stroke(
        table,
        0,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    ui.add_space(GAP);
    let (at, response) = ui.allocate_exact_size(vec2(area.width(), line), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &state.summary));
    ui.painter().galley(at.min, said, look.label);
    let ready = !busy && state.rows.iter().any(|r| r.ticked && r.chosen.is_some());
    let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - button_height), area.max);
    let mut buttons = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 8.0;
    let relink = buttons
        .add_enabled_ui(ready, |ui| {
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
    if (relink || enter) && ready {
        let (owners, commands): (Vec<_>, Vec<_>) = (state.rows.iter())
            .filter(|r| r.ticked && file_of(store.workspace(), store, r.owner) == r.was)
            .filter_map(|r| {
                let value = Some(MediaRef::new(r.chosen.clone()?));
                let command = match r.owner {
                    Owner::Cue(id) => cues::set(id, CueProperty::Media { value }),
                    Owner::Mask(id) => Command::SetStageProperty {
                        id,
                        property: StageProperty::Mask { value },
                    },
                };
                Some((r.owner, command))
            })
            .unzip();
        if !commands.is_empty() {
            state.busy = true;
            view.out
                .push(Do::Relink(Command::Transaction { commands }, owners));
        }
    }
    closed
}

/// An empty table in `table`: its header with `titles` over the columns `widths` gives for the
/// room they share. Gives each column's left and right, and the part under the header, whose rows
/// begin with their [`row_bands`].
pub(super) fn table_ground(
    painter: &egui::Painter,
    table: Rect,
    titles: &[&str],
    look: &super::theme::Look,
    widths: impl FnOnce(f32) -> Vec<f32>,
) -> (Vec<(f32, f32)>, Rect) {
    painter.rect_filled(table, 0, look.row);
    let inner = table.shrink(1.0);
    let last = titles.len().saturating_sub(1);
    let between = controls::TABLE_LEAD + last as f32 * controls::CELL_SPACING + 4.0;
    let widths = widths(inner.width() - between);
    let columns = controls::table_columns(inner.left(), &widths);
    let header = Rect::from_min_size(inner.min, vec2(inner.width(), controls::HEADER_HEIGHT));
    painter.rect_filled(header, 0, look.bar);
    for (i, (column, title)) in columns.iter().zip(titles).enumerate() {
        controls::header_cell(painter, header.top(), *column, title, look, i == last);
    }
    painter.line_segment(
        [
            pos2(header.left(), header.bottom() - 0.5),
            pos2(header.right(), header.bottom() - 0.5),
        ],
        egui::Stroke::new(1.0, look.line),
    );
    let body = Rect::from_min_max(pos2(inner.left(), header.bottom()), inner.max);
    (columns, body)
}

/// The bands of a table's rows from the `first` one made, and on to the table's foot, as AppKit's.
/// `ui`: inside the scroll area, before its first row.
pub(super) fn row_bands(ui: &Ui, height: f32, first: usize, look: &super::theme::Look) {
    let seen = ui.clip_rect();
    let top = ui.cursor().top();
    let rect = Rect::from_x_y_ranges(seen.x_range(), top..=seen.bottom().max(top));
    super::cue_list::bands(ui.painter(), rect, height, first, look);
}

/// A cell's words, cut to its column, on the row's text line; resting on them shows `tip`.
pub(super) fn cell_text(
    ui: &Ui,
    row: Rect,
    (left, right): (f32, f32),
    text: &str,
    colour: egui::Color32,
    tip: &str,
) {
    let shown = controls::middle_cut(
        ui.painter(),
        text,
        right - left,
        &controls::font(Size::Regular),
    );
    let at = ui.painter().text(
        pos2(left, row.center().y),
        egui::Align2::LEFT_CENTER,
        shown,
        controls::font(Size::Regular),
        colour,
    );
    let id = ui.scope_id().with((row.top().to_bits(), left.to_bits()));
    let response = ui.interact(at, id, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    if !tip.is_empty() {
        response.on_hover_text(tip);
    }
}

impl super::App {
    fn missing_state(&mut self, key: DocKey) -> Option<&mut State> {
        self.window_mut(key)
            .and_then(|w| w.settings.missing.as_mut())
    }

    /// Use This File: its owner takes the file and its tick comes on.
    pub(super) fn use_found_file(&mut self, key: DocKey, choice: &Choice, at: usize) {
        let Some(file) = choice.file(at).cloned() else {
            return;
        };
        if let Some(state) = self.missing_state(key)
            && let Some(row) = state.rows.iter_mut().find(|r| r.owner == choice.owner)
        {
            row.chosen = Some(file);
            row.ticked = true;
        }
    }

    /// Searches a folder for the missing files, changing nothing; then asks, one sheet after the
    /// other, which file each one found more than once should be.
    pub(super) fn search_folder(&mut self, key: DocKey, folder: String) {
        if let Some(state) = self.missing_state(key) {
            *state = State {
                folder: Some(folder.clone()),
                busy: true,
                summary: words::SEARCHING.to_owned(),
                ..State::default()
            };
        }
        let call = self.client.request(
            key,
            Request::Relink {
                folder: folder.clone(),
                preview: true,
            },
        );
        self.then(call, move |app, answer| {
            let (rows, summary) = match answer.map(|body| body.data) {
                Ok(Some(ResultData::Relink(report))) => {
                    let Some(doc) = app.client.doc(key) else {
                        return;
                    };
                    let rows = found(&doc.store, &report);
                    let summary = search_summary(rows.len(), &report);
                    (rows, summary)
                }
                Ok(_) => (Vec::new(), String::new()),
                Err(failure) => (
                    Vec::new(),
                    words::search_failed(&strings::failure(&failure)),
                ),
            };
            let asks: Vec<Choice> = match app.client.doc(key) {
                Some(doc) => (rows.iter())
                    .filter(|r| r.chosen.is_none())
                    .map(|r| Choice::new(r, &doc.store, Some(&folder)))
                    .collect(),
                None => Vec::new(),
            };
            let Some(state) = app.missing_state(key) else {
                return;
            };
            state.busy = false;
            state.rows = rows;
            state.summary = summary;
            for choice in asks {
                let question = Question::new(Kind::MissingFile(Box::new(choice)));
                app.questions.push_back((Some(key), question));
            }
        });
    }

    /// Points the ticked owners at their files; those done leave the table.
    pub(super) fn relink_found(&mut self, key: DocKey, command: Command, owners: Vec<Owner>) {
        let call = self.client.edit_call(key, command);
        self.then(call, move |app, answer| {
            let left = (app.client.doc(key)).map_or(0, |d| still_missing(&d.store, &owners));
            let Some(state) = app.missing_state(key) else {
                return;
            };
            state.busy = false;
            match answer {
                Ok(_) => {
                    state.rows.retain(|r| !owners.contains(&r.owner));
                    state.summary = words::relinked(owners.len(), left);
                }
                Err(failure) => {
                    state.summary = words::relink_failed(&strings::failure(&failure));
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
                let text = controls::middle_cut(
                    ui.painter(),
                    shown,
                    rect.width() - 8.0,
                    &controls::font(Size::Regular),
                );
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
