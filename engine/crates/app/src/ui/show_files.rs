// SPDX-License-Identifier: GPL-3.0-or-later

//! Choosing a cue's file in a show on another computer (NET-06). The file has to be on the show
//! computer, so the system's file dialog, which looks at this one, is no use: the show computer
//! lists what is in its show folder, the operator picks one, and the cue is pointed at it there
//! by an ordinary edit. Laid out as Find Missing Files, and as the macOS app's window.
//!
//! What the list says may be over by the time a file is chosen (a right taken away, Show Mode,
//! the link down, the file gone): the window then says so and nothing is changed.

use std::collections::HashMap;

use eframe::egui::{self, Key, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use openlab_core::protocol::{ErrorCode, Request, ResultData};
use openlab_core::{CueId, CueProperty, MediaRef, ShowFileKind, ShowFiles, normalize_nfc};

use super::controls::{self, Button, Size};
use super::missing_files::{BUTTON, GAP, INSET, ROW, cell_text, row_bands, table_ground};
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::client::{Answer, Doc, DocKey};
use crate::store::Store;
use crate::strings::{self, collab as words};
use crate::{cues, times};

/// One file of the list: its path as it was listed, which is what opens it, and composed, cut
/// into what the table shows.
struct Row {
    path: String,
    shown: String,
    /// Where its name begins.
    name: usize,
    /// The path as it is searched.
    folded: String,
}

impl Row {
    fn new(path: String) -> Self {
        let shown = normalize_nfc(&path);
        Self {
            name: shown.rfind('/').map_or(0, |at| at + 1),
            folded: shown.to_lowercase(),
            path,
            shown,
        }
    }

    fn name(&self) -> &str {
        self.shown.get(self.name..).unwrap_or(&self.shown)
    }

    fn folder(&self) -> &str {
        let folder = self.shown.get(..self.name).unwrap_or_default();
        folder.trim_end_matches('/')
    }
}

/// What the window waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Nothing,
    List,
    /// The cue is being pointed at the file.
    Choice,
}

pub struct State {
    cue: CueId,
    kind: ShowFileKind,
    waiting: Waiting,
    /// Counts what was asked: an answer for a window closed meanwhile is known as such.
    asked: u64,
    /// The files, by folder and name; `None`: not listed.
    rows: Option<Vec<Row>>,
    cut: bool,
    query: String,
    /// The rows the query leaves, by their place in `rows`.
    shown: Vec<usize>,
    chosen: Option<String>,
    /// Why the last choice failed, and why the list could not be read.
    failed: Option<String>,
    unread: Option<String>,
    /// It could not be chosen from for a while: what it lists may be out of date.
    stale: bool,
    /// The caret goes to the search as the window opens.
    new: bool,
    /// How far the table is scrolled, and whether the chosen file is still to be brought into view.
    offset: f32,
    reveal: bool,
    lengths: Lengths,
}

impl State {
    fn new(cue: CueId, kind: ShowFileKind, chosen: Option<String>, asked: u64) -> Self {
        Self {
            cue,
            kind,
            waiting: Waiting::Nothing,
            asked,
            rows: None,
            cut: false,
            query: String::new(),
            shown: Vec::new(),
            chosen,
            failed: None,
            unread: None,
            stale: false,
            new: true,
            offset: 0.0,
            reveal: false,
            lengths: Lengths::default(),
        }
    }

    fn take(&mut self, list: ShowFiles) {
        let mut rows: Vec<Row> = list.files.into_iter().map(Row::new).collect();
        // A folder's files together, whatever the case of their names.
        rows.sort_by_cached_key(|r| {
            (
                r.folder().to_lowercase(),
                r.name().to_lowercase(),
                r.path.clone(),
            )
        });
        self.cut = list.cut;
        self.rows = Some(rows);
        self.reveal = true;
        self.search();
    }

    fn search(&mut self) {
        let wanted = normalize_nfc(self.query.trim()).to_lowercase();
        let rows = self.rows.iter().flatten().enumerate();
        self.shown = rows
            .filter(|(_, r)| r.folded.contains(&wanted))
            .map(|(i, _)| i)
            .collect();
    }

    fn row(&self, at: usize) -> Option<&Row> {
        self.rows.as_ref()?.get(*self.shown.get(at)?)
    }

    /// Where the chosen file is among those shown.
    fn chosen_at(&self) -> Option<usize> {
        let chosen = self.chosen.as_deref()?;
        (0..self.shown.len()).find(|at| self.row(*at).is_some_and(|r| r.path == chosen))
    }

    /// What stands under the table, and whether it is why something failed.
    fn line(&self, refusal: Option<String>) -> (String, bool) {
        let failed = || self.failed.clone().or_else(|| self.unread.clone());
        if let Some(why) = refusal.or_else(failed) {
            return (why, true);
        }
        let said = match (self.waiting, &self.rows) {
            (Waiting::Choice, _) => words::FILES_CHOOSING.to_owned(),
            (_, None) => words::FILES_READING.to_owned(),
            // The table says it.
            (_, Some(rows)) if rows.is_empty() && !self.cut => String::new(),
            (_, Some(rows)) if self.cut => words::files_cut(rows.len()),
            (_, Some(rows)) => words::files_count(rows.len()),
        };
        (said, false)
    }

    /// The one line in a table with nothing in it.
    fn empty(&self) -> Option<&'static str> {
        let rows = self.rows.as_ref()?;
        if rows.is_empty() && self.cut {
            return Some(words::FILES_NONE_YET);
        }
        match (rows.is_empty(), self.kind) {
            (true, ShowFileKind::Audio) => Some(words::FILES_NONE_AUDIO),
            (true, ShowFileKind::Video) => Some(words::FILES_NONE_VIDEO),
            (false, _) => self.shown.is_empty().then_some(words::FILES_NO_MATCH),
        }
    }
}

/// How long files are: known of those a cue of the show has, which the show computer has read.
#[derive(Default)]
struct Lengths {
    /// The state of the show they were taken from.
    of: Option<(u64, u64)>,
    by_file: HashMap<String, f64>,
}

impl Lengths {
    fn follow(&mut self, store: &Store) {
        let now = (store.revision(), store.durations_changed);
        if self.of == Some(now) {
            return;
        }
        self.of = Some(now);
        self.by_file = (store.durations.values())
            .filter_map(|d| {
                let file = store.cue(d.cue)?.kind.media()?.as_str().to_owned();
                Some((file, d.file?))
            })
            .collect();
    }
}

/// Why no file of the show's folder can be chosen from here, in words; `None`: it can, as ever in
/// a show of this computer.
pub fn why_not(doc: &Doc) -> Option<String> {
    if !doc.is_remote() {
        return None;
    }
    if let Some(code) = doc.edit_refusal() {
        return Some(words::refused_for(code));
    }
    (doc.store.document.path.is_none()).then(|| words::FILES_NO_FOLDER.to_owned())
}

/// The kind of file the cue takes; `None`: it is gone, or takes none.
fn kind_of(store: &Store, cue: CueId) -> Option<ShowFileKind> {
    match store.cue(cue)?.kind.type_name() {
        "audio" => Some(ShowFileKind::Audio),
        "video" => Some(ShowFileKind::Video),
        _ => None,
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let store = &view.doc.store;
    let Some(state) = &view.win.settings.show_files else {
        return;
    };
    // The cue was deleted, or made another kind, by somebody else.
    if kind_of(store, state.cue) != Some(state.kind) {
        view.win.settings.show_files = None;
        return;
    }
    let cue = store.cue(state.cue);
    let title =
        words::files_title(&cue.map_or(String::new(), |c| super::warnings::cue_title(store, c)));
    let mut open = true;
    let mut closed = false;
    tool_window::show(
        ctx,
        view,
        Which::of(Tool::ShowFiles),
        &title,
        &mut open,
        |ui, view| closed = contents(ui, view),
    );
    if !open || closed {
        view.win.settings.show_files = None;
    }
}

const LENGTH_WIDTH: f32 = 72.0;
const SEARCH_WIDTH: f32 = 220.0;

/// The window: what to do and the search, the table (Name, Folder, Length), a line saying how
/// many there are or why none can be chosen, then Cancel and Choose at the right. Returns whether
/// it is to close.
fn contents(ui: &mut Ui, view: &mut View<'_>) -> bool {
    let look = view.look;
    let whole = super::status::whole(ui);
    ui.expand_to_include_rect(ui.max_rect());
    let area = whole.shrink2(vec2(INSET, 14.0));
    let store = &view.doc.store;
    let refusal = why_not(view.doc);
    let Some(state) = view.win.settings.show_files.as_mut() else {
        return true;
    };
    // A list from before it could not be used is read again once it can be.
    state.stale |= refusal.is_some();
    if state.stale && refusal.is_none() && state.waiting == Waiting::Nothing {
        state.stale = false;
        view.out.push(Do::ListShowFiles);
    }
    state.lengths.follow(store);
    let free = refusal.is_none() && state.waiting == Waiting::Nothing;

    let mut layout = ui.new_child(UiBuilder::new().max_rect(area));
    let ui = &mut layout;
    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
    let host = store.host.as_deref().unwrap_or_default();
    let intro = words::files_intro(host);
    let top = Rect::from_min_size(area.min, vec2(area.width(), 24.0));
    ui.allocate_rect(top, Sense::hover());
    cell_text(
        ui,
        top,
        (top.left(), top.right() - SEARCH_WIDTH - 12.0),
        &intro,
        look.label,
        &intro,
    );
    let field = Rect::from_min_max(pos2(top.right() - SEARCH_WIDTH, top.top()), top.max);
    let typed = ui
        .new_child(UiBuilder::new().max_rect(field))
        .add_enabled_ui(refusal.is_none(), |ui| {
            let (name, hint) = (words::FILES_SEARCH, strings::LOG_SEARCH);
            let query = &mut state.query;
            controls::search(ui, query, SEARCH_WIDTH, Size::Regular, name, hint)
        })
        .inner;
    if std::mem::take(&mut state.new) {
        typed.request_focus();
    }
    if typed.changed() {
        state.search();
    }
    ui.add_space(GAP);

    // The line and the buttons take the bottom; the table the rest.
    let button_height = Button::new(words::FILES_CHOOSE).fitting(ui).y.max(32.0);
    let (line, failed) = state.line(refusal);
    let ink = if failed { look.red } else { look.label };
    let font = controls::font(Size::Regular);
    let said = (ui.painter()).layout(line.clone(), font.clone(), ink, area.width());
    let line_height = said.size().y.max(Size::Regular.line());
    let bottom = area.bottom() - button_height - GAP - line_height - GAP;
    let table = Rect::from_min_max(
        pos2(area.left(), ui.cursor().top()),
        pos2(area.right(), bottom.max(ui.cursor().top() + 60.0)),
    );
    ui.allocate_rect(table, Sense::hover());
    let (columns, body) = table_ground(ui.painter(), table, &words::FILES_COLUMNS, &look, |room| {
        let rest = room - LENGTH_WIDTH;
        vec![rest * 0.5, rest * 0.5, LENGTH_WIDTH]
    });
    let mut chosen = None;
    if let &[name_column, folder_column, length_column] = columns.as_slice() {
        let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
        rows.set_clip_rect(body.intersect(rows.clip_rect()));
        if !free {
            rows.disable();
        }
        let at = state.chosen_at();
        let moved = free.then(|| step(&rows, at, state.shown.len())).flatten();
        let mut scroll = ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("show files");
        // The rows out of view are not made, so the list is moved by where the row is.
        let revealed = std::mem::take(&mut state.reveal);
        if let Some(to) = moved.or(at.filter(|_| revealed)) {
            let (top, foot) = (to as f32 * ROW, (to + 1) as f32 * ROW);
            if top < state.offset {
                scroll = scroll.vertical_scroll_offset(top);
            } else if foot > state.offset + body.height() {
                scroll = scroll.vertical_scroll_offset(foot - body.height());
            }
        }
        if let Some(to) = moved {
            chosen = state.row(to).map(|r| (r.path.clone(), false));
        }
        rows.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let shown = state.shown.len();
        let output = scroll.show_rows(&mut rows, ROW, shown, |ui, range| {
            row_bands(ui, ROW, range.start, &look);
            for i in range {
                let Some(row) = state.row(i) else { continue };
                let size = vec2(ui.available_width(), ROW);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let ui = &mut controls::keyed(ui, &row.path);
                let id = ui.scope_id().with("row");
                let response = ui.interact(rect, id, Sense::click());
                let on = state.chosen.as_deref() == Some(row.path.as_str());
                let enabled = ui.is_enabled();
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Row, enabled, on, &row.path)
                });
                if on {
                    let fill = controls::row_fill(&look, i, true, true);
                    ui.painter().rect_filled(rect, 0, fill);
                }
                let (main, dim) = if on {
                    (look.on_selection, look.on_selection)
                } else {
                    (look.label, look.label_dim)
                };
                let length = state.lengths.by_file.get(&row.path);
                let length = length.map_or(String::new(), |l| times::running(*l));
                cell_text(ui, rect, name_column, row.name(), main, row.name());
                cell_text(ui, rect, folder_column, row.folder(), dim, row.folder());
                cell_text(ui, rect, length_column, &length, dim, "");
                if response.clicked() {
                    chosen = Some((row.path.clone(), response.double_clicked()));
                }
            }
        });
        state.offset = output.state.clamped_offset().y;
        if let Some(words) = state.empty() {
            let mut over = rows.new_child(UiBuilder::new().max_rect(body));
            over.centered_and_justified(|ui| {
                ui.label(RichText::new(words).font(font).color(look.label_dim));
            });
        }
    }
    ui.painter().rect_stroke(
        table,
        0,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    ui.add_space(GAP);
    let (at, response) = ui.allocate_exact_size(vec2(area.width(), line_height), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &line));
    ui.painter().galley(at.min, said, ink);

    let mut double = false;
    if let Some((path, twice)) = chosen {
        state.chosen = Some(path);
        state.failed = None;
        double = twice;
    }
    let ready = free && state.chosen_at().is_some();
    let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - button_height), area.max);
    let mut buttons = ui.new_child(
        UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 8.0;
    let choose = buttons.add_enabled_ui(ready, |ui| {
        Button::new(words::FILES_CHOOSE)
            .default_button(true)
            .width(BUTTON)
            .show(ui)
            .clicked()
    });
    let closed = Button::new(strings::CANCEL)
        .width(BUTTON)
        .show(&mut buttons)
        .clicked();
    let enter = buttons.input(|i| i.key_pressed(Key::Enter));
    if (choose.inner || enter || double)
        && ready
        && let Some(path) = state.chosen.clone()
    {
        view.out.push(Do::UseShowFile(path));
    }
    closed
}

/// Where Up and Down lead from the row `at`, of `count`.
fn step(ui: &Ui, at: Option<usize>, count: usize) -> Option<usize> {
    let (down, up) = ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp)));
    let last = count.checked_sub(1)?;
    match (down, up, at) {
        (true, false, None) => Some(0),
        (true, false, Some(at)) => Some((at + 1).min(last)),
        (false, true, Some(at)) => Some(at.saturating_sub(1)),
        _ => None,
    }
}

impl super::App {
    /// Opens the list of the show computer's files for `cue`, or says why there is none.
    pub(super) fn choose_show_file(&mut self, key: DocKey, cue: CueId) {
        let Some(doc) = self.client.doc(key) else {
            return;
        };
        if let Some(why) = why_not(doc) {
            let code = doc.edit_refusal();
            return self.refuse_remote(key, why, code);
        }
        let Some(kind) = kind_of(&doc.store, cue) else {
            return;
        };
        let has = doc.store.cue(cue).and_then(|c| c.kind.media());
        let has = has.map(|m| m.as_str().to_owned());
        let Some(window) = self.window_mut(key) else {
            return;
        };
        let asked = window.settings.show_files_asked;
        window.settings.show_files = Some(State::new(cue, kind, has, asked));
        self.list_show_files(key);
    }

    /// The window, if it still waits for what was asked as `asked`.
    fn show_files_of(&mut self, key: DocKey, asked: u64) -> Option<&mut State> {
        let state = self.window_mut(key)?.settings.show_files.as_mut()?;
        (state.asked == asked).then_some(state)
    }

    /// Notes that the window waits for an answer: its kind and the number it is known by.
    fn show_files_ask(&mut self, key: DocKey, waiting: Waiting) -> Option<(ShowFileKind, u64)> {
        let settings = &mut self.window_mut(key)?.settings;
        settings.show_files_asked += 1;
        let state = settings.show_files.as_mut()?;
        state.asked = settings.show_files_asked;
        state.waiting = waiting;
        if waiting == Waiting::List {
            state.unread = None;
        }
        Some((state.kind, state.asked))
    }

    pub(super) fn list_show_files(&mut self, key: DocKey) {
        let Some((kind, asked)) = self.show_files_ask(key, Waiting::List) else {
            return;
        };
        let call = self.client.request(key, Request::ListShowFiles { kind });
        self.then(call, move |app, answer| {
            let Some(state) = app.show_files_of(key, asked) else {
                return;
            };
            state.waiting = Waiting::Nothing;
            match answer.map(|body| body.data) {
                Ok(Some(ResultData::ShowFiles(list))) => state.take(list.within_limits()),
                Ok(_) => state.unread = Some(words::FILES_UNREADABLE.to_owned()),
                Err(failure) => {
                    state.unread = Some(match failure.code() {
                        Some(ErrorCode::Io) => words::FILES_UNREADABLE.to_owned(),
                        _ => strings::failure(&failure),
                    });
                }
            }
        });
    }

    /// Points the window's cue at `file` of the list. The window goes once the show computer has
    /// done it, and says why where it has not.
    pub(super) fn use_show_file(&mut self, key: DocKey, file: String) {
        let cue = (self.window_mut(key)).and_then(|w| Some(w.settings.show_files.as_ref()?.cue));
        let asked = self.show_files_ask(key, Waiting::Choice);
        let (Some(cue), Some((_, asked))) = (cue, asked) else {
            return;
        };
        let value = Some(MediaRef::new(file));
        let command = cues::set(cue, CueProperty::Media { value });
        let call = self.client.edit_call(key, command);
        self.then(call, move |app, answer| {
            app.show_file_used(key, asked, answer)
        });
    }

    fn show_file_used(&mut self, key: DocKey, asked: u64, answer: Answer) {
        let failure = match answer {
            Ok(_) => {
                if self.show_files_of(key, asked).is_some()
                    && let Some(window) = self.window_mut(key)
                {
                    window.settings.show_files = None;
                }
                return;
            }
            Err(failure) => failure,
        };
        let gone = failure.code() == Some(ErrorCode::FileOutsideShow);
        let why = words::file_not_chosen(&failure);
        let Some(state) = self.show_files_of(key, asked) else {
            // Cancelled while it was on its way: it still did not happen.
            return self.refuse_remote(key, why, None);
        };
        state.waiting = Waiting::Nothing;
        state.failed = Some(why);
        if gone {
            self.list_show_files(key);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn listed(files: &[&str], cut: bool) -> State {
        let id = CueId(uuid::Uuid::from_u128(1));
        let mut state = State::new(id, ShowFileKind::Audio, None, 0);
        let files = files.iter().map(|f| (*f).to_owned()).collect();
        state.take(ShowFiles { files, cut });
        state
    }

    fn shown(state: &State) -> Vec<(&str, &str)> {
        let rows = (0..state.shown.len()).filter_map(|i| state.row(i));
        rows.map(|r| (r.folder(), r.name())).collect()
    }

    #[test]
    fn files_stand_by_folder_and_name_and_the_search_looks_in_both() {
        let mut state = listed(&["b.wav", "Act 2/Rain.wav", "act 1/Z.wav", "A.wav"], false);
        let all = [
            ("", "A.wav"),
            ("", "b.wav"),
            ("act 1", "Z.wav"),
            ("Act 2", "Rain.wav"),
        ];
        assert_eq!(shown(&state), all);
        for (query, found) in [("rAIN", &all[3..]), ("act", &all[2..]), (" ", &all[..])] {
            state.query = query.to_owned();
            state.search();
            assert_eq!(shown(&state), found, "{query:?}");
        }
        // One the search hides is not the one that is taken.
        state.chosen = Some("A.wav".to_owned());
        state.query = "rain".to_owned();
        state.search();
        assert_eq!(state.chosen_at(), None);
    }

    /// However an accent is stored it is shown and searched composed, and sent as it was listed.
    #[test]
    fn a_decomposed_name_is_shown_composed_and_kept_as_listed() {
        let mut state = listed(&["Cafe\u{301}.wav", "Caf\u{e9}.wav"], false);
        assert_eq!(shown(&state), [("", "Caf\u{e9}.wav"); 2]);
        state.query = "caf\u{e9}".to_owned();
        state.search();
        assert_eq!(state.shown.len(), 2);
        state.chosen = Some("Cafe\u{301}.wav".to_owned());
        let at = state.chosen_at().unwrap();
        assert_eq!(state.row(at).unwrap().path, "Cafe\u{301}.wav");
    }

    #[test]
    fn an_empty_list_and_a_cut_one_say_so() {
        let none = listed(&[], false);
        assert_eq!(none.empty(), Some(words::FILES_NONE_AUDIO));
        assert_eq!(none.line(None), (String::new(), false));
        let nothing_yet = listed(&[], true);
        assert_eq!(nothing_yet.empty(), Some(words::FILES_NONE_YET));
        assert_eq!(nothing_yet.line(None), (words::files_cut(0), false));
        assert!(!words::files_cut(0).contains('0'));
        let cut = listed(&["a.wav"], true);
        assert_eq!(cut.empty(), None);
        assert_eq!(cut.line(None), (words::files_cut(1), false));
        let why = Some("no".to_owned());
        assert_eq!(cut.line(why), ("no".to_owned(), true));
        // Why a choice failed stands over the list read again after it.
        let mut again = listed(&["a.wav"], false);
        again.failed = Some("gone".to_owned());
        assert_eq!(again.line(None), ("gone".to_owned(), true));
    }
}
