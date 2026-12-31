// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue list, drawn as the macOS app's outline: one row per cue, only those in view, so its
//! cost does not grow with the show.

use eframe::egui::{
    self, Color32, CursorIcon, FontId, Id, Key, Painter, PointerButton, Pos2, Rect, Response, Role,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2,
    scroll_area::ScrollBarVisibility, vec2,
};
use openlab_core::protocol::{
    CueMediaDuration, ProgressItem, TransportAction, WireCueState, WireProblem,
};
use openlab_core::video_probe::ProbeReport;
use openlab_core::{
    Command, ContinueMode, Cue, CueColor, CueContainer, CueId, CueKind, CueProperty, GroupMode,
    Position, RowSize, Target, Workspace,
};

use super::carry::{self, Cargo};
use super::icons::{self, Icon};
use super::spoken;
use super::theme::{self, Look};
use super::window::{Do, View};
use crate::cues::{self, Field};
use crate::rows::Row;
use crate::store::{Other, Store, is_active};
use crate::strings::spoken as words;
use crate::{strings, times};

/// The header's height, and how far in each level of a group's cues is.
const HEADER: f32 = 28.0;
const INDENT: f32 = 8.0;
/// The room between columns, the list's own room at its left and what it leaves at its right for
/// the scroll bar.
const BETWEEN: f32 = 3.0;
const LEAD: f32 = 4.0;
const TRAIL: f32 = 18.0;
/// The columns' widths at the medium row size; the status and time columns scale with the rows.
const STATUS: f32 = 64.0;
const NUMBER: f32 = 46.0;
const TARGET: f32 = 42.0;
const TARGET_MOST: f32 = 160.0;
const PRE: f32 = 72.0;
const DURATION: f32 = 84.0;
const POST: f32 = 72.0;
const CONTINUE: f32 = 30.0;
/// The column of dots, there while another computer is on the show (QLab 5 manual p. 329).
const OTHERS: f32 = 40.0;
/// The least the Name column keeps, and what the time columns give up so it keeps this much.
const NAME_LEAST: f32 = 60.0;
const NAME_COMFORT: f32 = 160.0;
/// The text's inset in its cell.
const TEXT_IN: f32 = 3.0;
/// A time's inset in its cell.
const TIME_IN: f32 = 2.0;
/// A level-0 name's inset in its cell: room for a group's disclosure mark.
const NAME_IN: f32 = 16.5;
/// The least width of the field a name is typed in.
const NAME_EDITOR_LEAST: f32 = 180.0;
/// Empty rows always left under the last cue, to click on.
const SPARE_ROWS: usize = 3;
/// The playhead's pointer width, and the patterns' line pitch.
const POINTER: f32 = 10.0;
const PITCH: f32 = 8.0;
/// How strong the pointer is while GO is on another list, and a disarmed row's words.
const POINTER_ASIDE: f32 = 0.35;
pub(super) const DISARMED: f32 = 0.5;

/// A row size's height, text size and the scale of its marks and its status and time columns.
fn row_height(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 20.0,
        RowSize::Medium => 24.0,
        RowSize::Large => 34.0,
    }
}

fn font_size(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 11.0,
        RowSize::Medium => 13.0,
        RowSize::Large => 18.0,
    }
}

fn scale(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 0.875,
        RowSize::Medium => 1.0,
        RowSize::Large => 1.5,
    }
}

/// The columns' spans, each its width and the room after it; a cell is its span less half that
/// room each side.
#[derive(Clone, Copy, Debug)]
struct Columns {
    status: (f32, f32),
    number: (f32, f32),
    name: (f32, f32),
    target: (f32, f32),
    pre: (f32, f32),
    duration: (f32, f32),
    post: (f32, f32),
    mode: (f32, f32),
    /// Who else has the cue selected; no width while nobody else is on the show.
    others: (f32, f32),
    size: RowSize,
}

impl Columns {
    /// The columns across `rect` for rows of `size`; `target` is the Target column's width and
    /// `least` the least each time column keeps (its title and mark, its widest time).
    /// `others`: with the column of who else has a cue selected.
    fn new(rect: Rect, size: RowSize, target: f32, least: [f32; 3], others: bool) -> Self {
        let s = scale(size);
        let status = (STATUS * s).round();
        let mut times = [PRE, DURATION, POST].map(|w| (w * s).round());
        for (w, least) in times.iter_mut().zip(least) {
            *w = w.max(least);
        }
        let dots = if others { OTHERS + BETWEEN } else { 0.0 };
        let fixed = status + NUMBER + target + CONTINUE + dots;
        let spans = 8.0 * BETWEEN;
        let room = rect.width() - LEAD - TRAIL - spans - fixed;
        // The time columns give up their slack, down to their least, so the name keeps room.
        let wanted: f32 = times.iter().sum();
        let slack = wanted - least.iter().sum::<f32>();
        let deficit = (NAME_COMFORT - (room - wanted)).max(0.0);
        let take = if slack > 0.0 {
            (deficit / slack).min(1.0)
        } else {
            0.0
        };
        for (w, least) in times.iter_mut().zip(least) {
            *w = (*w - (*w - least) * take).ceil();
        }
        let name = (room - times.iter().sum::<f32>()).floor().max(NAME_LEAST);
        let mut x = rect.left() + LEAD;
        let mut next = |w: f32| {
            let span = (x, x + w + BETWEEN);
            x = span.1;
            span
        };
        Self {
            status: next(status),
            number: next(NUMBER),
            name: next(name),
            target: next(target),
            pre: next(times[0]),
            duration: next(times[1]),
            post: next(times[2]),
            mode: next(CONTINUE),
            others: next(if others { OTHERS } else { -BETWEEN }),
            size,
        }
    }

    /// A column's cell: its span less the room between columns.
    fn cell(span: (f32, f32), row: Rect) -> Rect {
        Rect::from_x_y_ranges(
            (span.0 + BETWEEN / 2.0)..=(span.1 - BETWEEN / 2.0),
            row.y_range(),
        )
    }

    fn all(&self) -> [(f32, f32); 9] {
        [
            self.status,
            self.number,
            self.name,
            self.target,
            self.pre,
            self.duration,
            self.post,
            self.mode,
            self.others,
        ]
    }

    fn field(&self, x: f32) -> Option<Field> {
        let within = |c: (f32, f32)| x >= c.0 && x < c.1;
        [
            (self.number, Field::Number),
            (self.name, Field::Name),
            (self.target, Field::Target),
            (self.pre, Field::PreWait),
            (self.duration, Field::Duration),
            (self.post, Field::PostWait),
        ]
        .into_iter()
        .find(|(c, _)| within(*c))
        .map(|(_, f)| f)
    }

    fn of(&self, field: Field) -> (f32, f32) {
        match field {
            Field::Number => self.number,
            Field::Name => self.name,
            Field::Target => self.target,
            Field::PreWait => self.pre,
            Field::Duration => self.duration,
            Field::PostWait => self.post,
        }
    }
}

/// The least each time column keeps, as the Mac's: its title and the mark after it, and the widest
/// time it can show at a text size, with a margin.
fn time_least(ui: &Ui, size: RowSize, hours: bool) -> [f32; 3] {
    let width = |text: &str, points: f32| {
        let font = FontId::proportional(points);
        let galley = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font, Color32::WHITE);
        galley.size().x
    };
    let widest = if hours { "4:44:44.44" } else { "44:44.44" };
    let time = (width(widest, font_size(size)) + 5.0).ceil();
    [strings::PRE_WAIT, strings::DURATION, strings::POST_WAIT]
        .map(|title| (width(title, 11.0) + HEADER_IN + CHEVRON).ceil().max(time))
}

/// The least time that is written with hours.
const HOUR: f64 = 3599.995;

/// Whether a time in the list reaches an hour, and so reads `h:mm:ss.cc`.
fn has_hours(store: &Store, list: openlab_core::CueListId) -> bool {
    let mut stack: Vec<&Cue> = store
        .list(list)
        .map(|l| l.cues.iter().collect())
        .unwrap_or_default();
    while let Some(cue) = stack.pop() {
        stack.extend(cue.children());
        // Only a group has a shown length.
        let resting = resting_shown(store.workspace(), cue, store.durations.get(&cue.id))
            .or(store.shown_length(cue.id))
            .unwrap_or(0.0);
        if cue.pre_wait.max(cues::post_wait(store, cue)).max(resting) >= HOUR {
            return true;
        }
    }
    false
}

/// Whether the cue's cell may read its progress's time gone. A group past its length, or with
/// none, does not; one loaded past its length reads the point.
pub fn reads_time_gone(store: &Store, cue: CueId, p: &ProgressItem) -> bool {
    p.remaining.is_some()
        || !matches!(store.cue(cue).map(|c| &c.kind), Some(CueKind::Group { .. }))
        || (store.state(cue).state == WireCueState::Loaded && store.shown_length(cue) > Some(0.0))
}

/// What a list's columns are fitted to, kept until the show or its files' lengths change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fitted {
    edits: u64,
    lengths: u64,
    size: RowSize,
    target: f32,
    hours: bool,
}

/// The Target column's width: wide enough for the patch names it shows, within bounds.
fn target_width(ui: &Ui, store: &Store, list: openlab_core::CueListId, size: RowSize) -> f32 {
    let font = FontId::proportional(font_size(size));
    let patches = &store.workspace().patches;
    let Some(cues) = store.list(list).map(|l| l.cues.as_slice()) else {
        return TARGET;
    };
    let mut widest: f32 = 0.0;
    let mut stack: Vec<&Cue> = cues.iter().collect();
    while let Some(cue) = stack.pop() {
        stack.extend(cue.children());
        if cue.kind.target_type().is_cue() {
            continue;
        }
        if let Some(patch) = cue
            .kind
            .target_patch()
            .and_then(|id| patches.iter().find(|p| p.id == id))
        {
            let shown = strings::settings::shown_patch(&patch.name).to_owned();
            let w = ui
                .painter()
                .layout_no_wrap(shown, font.clone(), Color32::WHITE)
                .size()
                .x;
            widest = widest.max(w);
        }
    }
    TARGET.max(TARGET_MOST.min((widest + 12.0).ceil()))
}

/// The Target column's width and whether a time reaches an hour, worked out again only when the
/// show or a file's length has changed: it lays out every patch name the list's cues use.
fn fitted(ui: &Ui, view: &mut View<'_>, size: RowSize) -> Fitted {
    let store = &view.doc.store;
    let list = view.win.list;
    let (edits, lengths) = (store.edits(), store.durations_changed);
    let kept = view.win.fitted.get(&list).copied();
    let mut fitted = match kept {
        Some(f) if (f.edits, f.lengths, f.size) == (edits, lengths, size) => f,
        _ => {
            let new = Fitted {
                edits,
                lengths,
                size,
                target: target_width(ui, store, list, size),
                hours: has_hours(store, list),
            };
            view.win.fitted.insert(list, new);
            new
        }
    };
    // A running time with no end stored (a looping group, a still) can pass an hour as it counts.
    let rows = &view.win.rows;
    let mut playing = store.progress.iter();
    fitted.hours |= playing.any(|(cue, p)| {
        p.elapsed >= HOUR && reads_time_gone(store, *cue, p) && rows.index(*cue).is_some()
    });
    fitted
}

/// The least time columns at the medium size in the macOS system font, with no hours.
const MAC_LEAST: [f32; 3] = [64.0, 63.0, 69.0];

/// Where a column's cell is in a row, at the medium size with no patch names: how a test finds a
/// cell to press. `others`: with the column of who else has a cue selected.
pub fn column(row: Rect, field: Field, others: bool) -> Rect {
    let columns = Columns::new(row, RowSize::Medium, TARGET, MAC_LEAST, others);
    Columns::cell(columns.of(field), row)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    // A cart is drawn as its grid of tiles in the list's place.
    if let Some(grid) = view.doc.store.list(view.win.list).and_then(|l| l.cart) {
        return super::cart::show(ui, view, grid);
    }
    super::related::follow(&view.doc.store, view.win);
    let look = view.look;
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let width = ui.available_width();
    let size = view.doc.store.workspace().settings.cue_list_row_size;
    let widths = fitted(ui, view, size);
    let least = time_least(ui, size, widths.hours);
    let (header, _) = ui.allocate_exact_size(vec2(width, HEADER), Sense::hover());
    let others = view.doc.others_here();
    let columns = Columns::new(header, size, widths.target, least, others);
    draw_header(ui, view, header, &columns);

    let height = row_height(size);
    let count = view.win.rows.all().len();
    let area = ui.available_rect_before_wrap();
    // A press in the list shows its cues in the inspector again, also on the row already
    // selected, after a cue list was chosen in the sidebar.
    let pressed = ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(area);
    if pressed && !view.win.in_list_window {
        view.win.leave_list();
    }
    let mut scroll = ScrollArea::vertical()
        .id_salt(("cue-list", view.win.list.0))
        // As short as the room: egui's least (64) runs on under the inspector in a least window,
        // and the end of the list with it.
        .min_scrolled_height(0.0)
        .auto_shrink(false);
    let mut to = None;
    if let Some(row) = view
        .win
        .scroll_to
        .take()
        .and_then(|cue| view.win.rows.shown(&view.doc.store, cue))
        .and_then(|cue| view.win.rows.index(cue))
    {
        let offset = view.win.scrolled;
        #[allow(clippy::cast_precision_loss)]
        let top = row as f32 * height;
        let room = area.height();
        // The list moves the least that shows the whole row, as AppKit's does.
        if top < offset {
            to = Some(top);
        } else if top + height > offset + room {
            to = Some((top + height - room).min(top));
        }
    }
    if let Some(offset) = keep_selection_in_view(view, area.height(), height) {
        to = Some(offset);
    }
    // Come to hold every row (taller, or with fewer), the list shows them all: only the spare rows
    // are past its foot.
    #[allow(clippy::cast_precision_loss)]
    let fits = count as f32 * height <= area.height();
    let fitted = std::mem::replace(&mut view.win.rows_fit, fits);
    if fits && !fitted {
        to = Some(0.0);
    }
    // A bar would say that there are cues out of view: the spare rows alone do not ask for one.
    if fits && to.unwrap_or(view.win.scrolled) <= 0.0 {
        scroll = scroll.scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden);
    }
    if let Some(offset) = to {
        // A place past the end of the list as it was in the last frame (taller, or with fewer
        // rows) is not a pull past its end: egui would spring it back and coast on.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        scroll = scroll.vertical_scroll_offset(offset);
    }
    let mut drop_at: Option<Drop> = None;
    // The keys are the list's unless a field has them or another window is in front: only then
    // is the selection the accent.
    let front = ui.input(|i| i.viewport().focused).unwrap_or(true);
    let emphasised = front && !ui.ctx().text_edit_focused();
    let rows_shown = if count == 0 { 0 } else { count + SPARE_ROWS };
    let shown = scroll.show_rows(ui, height, rows_shown, |ui, range| {
        // The bands run on to the bottom of the view, under the spare rows and any room left.
        let view_rect = ui.clip_rect();
        let first = ui.cursor().top();
        bands(
            ui.painter(),
            Rect::from_x_y_ranges(view_rect.x_range(), first..=view_rect.bottom().max(first)),
            height,
            range.start,
            &look,
        );
        let drawn = range.clone();
        let store = &view.doc.store;
        spoken::items(ui, count, || {
            words::cues_of(store.list(view.win.list).map_or("", |l| l.name.as_str()))
        });
        let lead = view.win.selection.lead();
        let lead = lead.map(|cue| ui.scope_id().with(("cue-row", cue.0)));
        let moved = spoken::moved(ui, lead);
        if view.win.lists_speak(ui.ctx()) {
            spoken::here(ui, lead);
        }
        for at in range {
            let Some(row) = view.win.rows.all().get(at).copied() else {
                break;
            };
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
            // By its cue, not its place: a cue removed above it moves the rows under a press.
            let id = ui.scope_id().with(("cue-row", row.cue.0));
            let response = ui.interact(rect, id, Sense::click_and_drag());
            let parts = Parts {
                columns: Columns::new(rect, size, widths.target, least, others),
                at,
                emphasised,
                moved,
            };
            if let Some(found) = draw_row(ui, view, &row, &parts, rect, &response) {
                drop_at = Some(found);
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let row_at = |at: usize| {
            let top = first + (at as f32 - drawn.start as f32) * height;
            Rect::from_min_size(pos2(view_rect.left(), top), vec2(width, height))
        };
        edit_out_of_view(ui, view, &drawn, |at| {
            let rect = row_at(at);
            (Columns::new(rect, size, widths.target, least, others), rect)
        });
        // Below the last row a click selects nothing and a drop goes to the end.
        let top = ui.cursor().top();
        let bottom = view_rect.bottom().max(area.bottom());
        if bottom - top > 1.0 {
            let rest = Rect::from_x_y_ranges(view_rect.x_range(), top..=bottom);
            let response = ui.interact(rest, ui.scope_id().with("below-rows"), Sense::click());
            spoken::unspoken(&response);
            if response.clicked() {
                view.win.selection.clear();
            }
            let list = matches!(view.win.new_drag, Some(Cargo::List(_)));
            if (view.win.drag.is_some() || view.win.new_drag.is_some())
                && !list
                && !has_none_to_copy(ui, view)
                && carry::drag_at(ui, view.win).is_some_and(|p| rest.contains(p))
            {
                drop_at = Some(Drop::Place {
                    to: cues::end_of(&view.doc.store, view.win.list),
                    line: Some((rest.left(), rest.top())),
                });
            }
        }
        if count == 0 {
            // A list window has no toolbar to add from, so it says where to add instead.
            let empty = if view.win.in_list_window {
                strings::LIST_WINDOW_EMPTY
            } else {
                strings::LIST_EMPTY
            };
            // The Mac's message sits in the second band, across the list.
            let band = Rect::from_x_y_ranges(
                view_rect.x_range(),
                (first + height)..=(first + 2.0 * height),
            );
            ui.put(
                band,
                egui::Label::new(
                    egui::RichText::new(empty)
                        .size(font_size(size))
                        .color(look.text),
                )
                .truncate(),
            );
        }
        scroll_while_dragging(ui, view, area);
    });
    view.win.scrolled = shown.state.unclamped_offset().y;
    drag(ui, view, area, drop_at);
    view.win.rows.update(&view.doc.store, view.win.list);
}

/// A list made shorter (the window or the inspector resized, a divider moved) keeps its selected
/// row in view, as a selection change does: the scroll place stays, so the row would slide out
/// below. Only a shrink that cut off a selected row that was in view moves the list: a list
/// scrolled away from the selection, or one that grows, is left where it is.
fn keep_selection_in_view(view: &mut View<'_>, room: f32, height: f32) -> Option<f32> {
    let was = view.win.list_room.replace(room)?;
    if room >= was || view.win.scroll_to.is_some() {
        return None;
    }
    let cue = view
        .win
        .selection
        .lead()
        .or_else(|| view.win.selection.one())?;
    let row = view.win.rows.index(cue)?;
    let offset = view.win.scrolled;
    #[allow(clippy::cast_precision_loss)]
    let top = row as f32 * height;
    let was_in_view = top >= offset - 0.5 && top + height <= offset + was + 0.5;
    (was_in_view && top + height > offset + room).then_some(top + height - room)
}

/// The rows' alternating bands over `rect`, the first of them the band of row `first`. Drawn among
/// the rows, so that they move with them.
pub(super) fn bands(painter: &Painter, rect: Rect, height: f32, first: usize, look: &Look) {
    let mut y = rect.top();
    let mut at = first;
    while y < rect.bottom() {
        let band = Rect::from_min_max(
            pos2(rect.left(), y),
            pos2(rect.right(), (y + height).min(rect.bottom())),
        );
        painter.rect_filled(band, 0.0, band_colour(at, look));
        y += height;
        at += 1;
    }
}

fn band_colour(at: usize, look: &Look) -> Color32 {
    if at.is_multiple_of(2) {
        look.row
    } else {
        look.row_alt
    }
}

pub(super) fn scroll_while_dragging(ui: &mut Ui, view: &View<'_>, area: Rect) {
    if view.win.drag.is_none() && view.win.new_drag.is_none() {
        return;
    }
    // Only near an edge inside the list, as AppKit's: a drag from the toolbar above it, or one
    // passing outside, moves nothing.
    if let Some(p) = carry::drag_at(ui, view.win).filter(|p| area.contains(*p)) {
        let delta = if p.y < area.top() + 24.0 {
            6.0
        } else if p.y > area.bottom() - 24.0 {
            -6.0
        } else {
            return;
        };
        ui.scroll_with_delta(vec2(0.0, delta));
        ui.ctx().request_repaint();
    }
}

/// Where dragged cues would land.
enum Drop {
    Place {
        to: Position,
        /// The insertion line's left end; none when they go into a group.
        line: Option<(f32, f32)>,
    },
    /// The cue under the pointer becomes their target, or they its.
    Target(Box<Command>),
}

fn drag(ui: &mut Ui, view: &mut View<'_>, area: Rect, drop: Option<Drop>) {
    if let Some((what, released)) = super::toolbar::carried(ui, view, drop.is_some()) {
        if !released {
            drop_line(ui, view, area, drop.as_ref());
            return;
        }
        match (what, drop) {
            (Cargo::Kind(kind), Some(Drop::Place { to, .. })) => view.out.push(Do::AddAt {
                kind,
                at: Some(to),
                tile: None,
            }),
            (Cargo::List(_), Some(Drop::Target(command))) => view.edit(*command),
            _ => {}
        }
        return;
    }
    let Some(dragged) = view.win.drag.clone() else {
        return;
    };
    let (released, cancelled) = ui.input(|i| {
        let released = i.pointer.button_released(PointerButton::Primary);
        let lost = !i.pointer.button_down(PointerButton::Primary) && !released;
        (released, lost || i.key_pressed(egui::Key::Escape))
    });
    if cancelled || view.doc.edit_locked() {
        view.win.drag = None;
        return;
    }
    let copies = carry::copies(ui.ctx());
    if copies && drop.is_some() {
        copy_badge(ui, view);
    } else {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    drop_line(ui, view, area, drop.as_ref());
    if released {
        view.win.drag = None;
        match drop {
            Some(Drop::Place { to, .. }) if copies => view.out.push(Do::CopyAt(dragged, to)),
            Some(Drop::Place { to, .. }) => {
                if let Some(command) = cues::moves(&view.doc.store, &dragged, to) {
                    view.edit(command);
                }
            }
            Some(Drop::Target(command)) => view.edit(*command),
            None => {}
        }
    }
}

/// The pointer's plus while a drop would copy. Windows has no such pointer of its own, so it is
/// drawn beside an arrow.
fn copy_badge(ui: &Ui, view: &View<'_>) {
    let ctx = ui.ctx();
    ctx.set_cursor_icon(CursorIcon::Copy);
    let Some(at) = carry::drag_at(ui, view.win) else {
        return;
    };
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("copy-badge"));
    let painter = ctx.layer_painter(layer);
    let centre = at + vec2(16.0, 18.0);
    painter.circle_filled(centre, 8.0, Color32::WHITE);
    painter.circle_filled(centre, 7.0, view.look.green);
    let stroke = Stroke::new(2.0, Color32::WHITE);
    for arm in [vec2(4.0, 0.0), vec2(0.0, 4.0)] {
        painter.line_segment([centre - arm, centre + arm], stroke);
    }
}

/// AppKit's drop line between two rows: the accent colour, a ring at its start.
fn drop_line(ui: &Ui, view: &View<'_>, area: Rect, drop: Option<&Drop>) {
    if let Some(Drop::Place {
        line: Some((x, y)), ..
    }) = drop
    {
        insertion_line(&ui.painter_at(area), pos2(*x, *y), &view.look);
    }
}

/// The line itself, from `from` to the right edge of what `painter` draws in.
pub(super) fn insertion_line(painter: &Painter, from: Pos2, look: &Look) {
    let stroke = Stroke::new(2.0, look.accent);
    painter.circle_stroke(from + vec2(3.0, 0.0), 3.0, stroke);
    painter.line_segment(
        [
            from + vec2(6.0, 0.0),
            pos2(painter.clip_rect().right(), from.y),
        ],
        stroke,
    );
}

/// The header: each column's title in its own cell, a short line between columns, a mark after
/// each time column's title saying which way it counts, and the continue column's mark.
fn draw_header(ui: &mut Ui, view: &mut View<'_>, rect: Rect, columns: &Columns) {
    let look = view.look;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, look.window);
    // AppKit's header cell, 11 points in the label colour as a cell draws it, as the rows'
    // (TimeHeaderCell.swift:70). Its titles carry the ink of the regular weight on a light list
    // and of the semibold on a dark one, measured against the Mac's.
    let font = if look.dark {
        crate::ui::theme::semibold(11.0)
    } else {
        egui::FontId::proportional(11.0)
    };
    // The text sits a point above the middle: the line under the header is part of it.
    let y = rect.center().y - 1.0;
    let title = |span: (f32, f32), s: &str, inset: f32| -> f32 {
        let galley = painter.layout_no_wrap(s.to_owned(), font.clone(), look.text);
        let width = galley.size().x;
        let room = Rect::from_x_y_ranges(span.0..=(span.1 - BETWEEN / 2.0), (y - 8.0)..=(y + 8.0));
        clipped(&painter, room, inset, s, &font, look.text);
        span.0 + inset + width
    };
    title(columns.number, strings::NUMBER, HEADER_IN);
    // The Name title lines up with the names.
    title(columns.name, strings::NAME, BETWEEN / 2.0 + NAME_IN);
    title(columns.target, strings::TARGET, HEADER_IN);
    for (i, (span, name)) in [
        (columns.pre, strings::PRE_WAIT),
        (columns.duration, strings::DURATION),
        (columns.post, strings::POST_WAIT),
    ]
    .into_iter()
    .enumerate()
    {
        let end = title(span, name, HEADER_IN);
        let cell = Rect::from_x_y_ranges(span.0..=span.1, rect.y_range());
        let response = ui.interact(cell, ui.scope_id().with(("time-header", i)), Sense::click());
        let gone = view.win.elapsed.get(i).copied().unwrap_or(false);
        // Right after the title, never past the cell's end.
        let x = (end + 1.0).min(span.1 - CHEVRON + 1.0);
        let mark = Rect::from_min_size(pos2(x, y - 5.5), vec2(11.0, 11.0));
        let drawing = if gone {
            "time-toggle"
        } else {
            "time-toggle-up"
        };
        icons::draw(&painter, mark, Icon::Drawing(drawing), look.label);
        if response.clicked()
            && let Some(shown) = view.win.elapsed.get_mut(i)
        {
            *shown = !*shown;
        }
        let does = if gone {
            strings::SHOW_LEFT
        } else {
            strings::SHOW_GONE
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, words::header(name, does)));
        response.on_hover_text(does);
    }
    let mode = Rect::from_center_size(
        pos2((columns.mode.0 + columns.mode.1) / 2.0, y),
        vec2(11.0, 11.0),
    );
    icons::draw(&painter, mode, Icon::Continue, look.label);
    let (edge, under) = if look.dark {
        (Color32::from_gray(66), Color32::from_gray(56))
    } else {
        (Color32::from_gray(235), Color32::from_gray(229))
    };
    for span in columns.all() {
        // The column that is not there.
        if span.1 <= span.0 {
            continue;
        }
        painter.vline(span.1 + 0.5, (y - 7.0)..=(y + 9.0), Stroke::new(1.0, edge));
    }
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, under));
}

/// A title's inset from its column's start.
const HEADER_IN: f32 = 4.0;
/// The room a time column's title keeps for its mark.
const CHEVRON: f32 = 14.0;

/// Whether an output override holds back what the cue sends.
pub fn held_back(store: &Store, cue: &Cue) -> bool {
    let Some(status) = store.status.as_ref() else {
        return false;
    };
    match &cue.kind {
        // With one kind of network output off, the engine says which destinations are of it.
        CueKind::Network { destination, .. } => {
            status.network_output().is_all()
                || store.document.network_held_back.contains(destination)
        }
        CueKind::Timecode { .. } => status.timecode_output_disabled,
        CueKind::Midi { message, .. } => {
            status.midi_overrides.output_disabled(message.message_type)
        }
        _ => false,
    }
}

/// How a cue's state is drawn and said.
pub fn state_mark(state: WireCueState, look: &Look) -> Option<(Icon, Color32)> {
    Some(match state {
        WireCueState::Idle => return None,
        WireCueState::Loaded => (Icon::Loaded, look.caution),
        WireCueState::PreWaiting
        | WireCueState::Running
        | WireCueState::PostWaiting
        | WireCueState::Fading => (Icon::Running, look.green),
        WireCueState::Paused => (Icon::Paused, look.caution),
        WireCueState::Stopping => (Icon::Stopping, look.text),
        WireCueState::Broken => (Icon::Broken, look.red),
    })
}

/// [`state_mark`] of a cue of the store: one whose own run is an audition has a mark of its own in the
/// running mark's place, and a paused one's bars are blue, so neither reads as playing in the house.
/// One that has ended while its effects still sound has its own, and so has one on its way out of its
/// playlist's crossfade.
pub fn cue_mark(store: &Store, cue: CueId, look: &Look) -> Option<(Icon, Color32)> {
    if store.is_ringing(cue) {
        return Some((Icon::Drawing("state-tailing"), look.caution));
    }
    let state = store.state(cue).state;
    match (state_mark(state, look)?, store.runs_as_audition(cue)) {
        ((Icon::Running, _), true) => Some((AUDITION, look.blue)),
        ((Icon::Paused, _), true) => Some((Icon::Paused, look.blue)),
        _ if store.is_crossfading_out(cue) => {
            Some((Icon::Drawing("state-crossfading"), look.caution))
        }
        (mark, _) => Some(mark),
    }
}

/// The audition mark: headphones round a play mark.
const AUDITION: Icon = Icon::Drawing("audition");

/// A mark of a row's status column.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Still(Icon, Color32),
    /// The turning dots of a cue on its way out.
    Turning(Color32),
}

/// A row's marks: its state's, and the one beside it that says it is previewed or auditions. An
/// audition's own run keeps the audition mark in the state's place for as long as it lasts, with
/// paused or stopping beside it; a preview's stands beside the state, as its cue may be playing in
/// the show meanwhile. `still`: nothing turns, as what is shown is only the last heard of.
fn row_marks(store: &Store, cue: CueId, look: &Look, still: bool) -> (Option<Mark>, Option<Mark>) {
    let audition = Mark::Still(AUDITION, look.blue);
    let state = match store.state(cue).state {
        WireCueState::Stopping if !still => Some(Mark::Turning(look.text)),
        _ => cue_mark(store, cue, look).map(|(icon, colour)| Mark::Still(icon, colour)),
    };
    if store.previewing.contains(&cue) {
        let preview = Mark::Still(Icon::Preview, look.blue);
        let auditions = store.auditioning.contains(&cue);
        return (state, Some(if auditions { audition } else { preview }));
    }
    let held = matches!(
        store.state(cue).state,
        WireCueState::Paused | WireCueState::Stopping
    );
    if held && store.runs_as_audition(cue) {
        (Some(audition), state)
    } else {
        (state, None)
    }
}

/// The colour of a cue's progress: green running, yellow held or loaded, and while its effects
/// ring on.
pub(super) fn progress_colour(store: &Store, cue: CueId, look: &Look) -> Color32 {
    match store.state(cue).state {
        WireCueState::Paused | WireCueState::Loaded => look.caution,
        _ if store.is_ringing(cue) => look.caution,
        _ => look.green,
    }
}

/// Why a cue is marked, in words.
pub fn state_detail(store: &Store, cue: CueId) -> Option<String> {
    let run = store.state(cue);
    if let Some(reason) = run.reason {
        return Some(strings::reason(reason, run.state).to_owned());
    }
    let problems = store.problems(cue);
    if !problems.is_empty() {
        let label = super::warnings::labeler(store);
        let words: Vec<String> = problems
            .iter()
            .map(|p| match store.cue(cue) {
                Some(cue) => super::warnings::problem(store, cue, p, &label),
                None => strings::problem(p, "", &label),
            })
            .collect();
        return Some(words.join("\n"));
    }
    store
        .has_broken_child(cue)
        .then(|| strings::BROKEN_INSIDE.to_owned())
}

/// The state a cue's mark shows: broken while anything keeps it from playing.
fn shown_state(store: &Store, cue: CueId) -> WireCueState {
    let run = store.state(cue);
    if run.reason.is_none() {
        WireCueState::Broken
    } else {
        run.state
    }
}

/// The Duration a cue at rest reads: its own, or zero for one that stays up until stopped (a
/// Text cue, a Timecode cue, a Mic cue with no duration, a Video cue showing a still), as the Mac's
/// (CueListViewController.swift:2524); none for a file not yet read.
pub(super) fn resting_shown(
    workspace: &Workspace,
    cue: &Cue,
    media: Option<&CueMediaDuration>,
) -> Option<f64> {
    let still = match cue.kind {
        CueKind::Text { .. } | CueKind::Timecode { .. } | CueKind::Mic { .. } => true,
        CueKind::Video { .. } => media
            .and_then(|m| m.picture.as_ref())
            .is_some_and(|p| matches!(p, ProbeReport::Still { .. })),
        _ => false,
    };
    cues::duration(workspace, cue, media).or(still.then_some(0.0))
}

/// The time a Duration cell shows, and how much of the cue is gone.
pub(super) fn duration_shown(view: &View<'_>, cue: &Cue) -> (Option<f64>, Option<f32>) {
    let store = &view.doc.store;
    let gone = view.win.elapsed[1];
    let part = |a: f64, b: f64| {
        #[allow(clippy::cast_possible_truncation)]
        (b > 0.0).then(|| (a / b).clamp(0.0, 1.0) as f32)
    };
    if matches!(cue.kind, CueKind::Group { .. }) {
        return group_shown(store, cue, gone);
    }
    let resting = resting_shown(store.workspace(), cue, store.durations.get(&cue.id));
    // Effects that ring on: the cell stands where the cue ended.
    if store.is_ringing(cue.id) {
        return match store.tail_stand(cue.id) {
            Some(p) => match p.remaining {
                Some(left) => (
                    Some(if gone { p.elapsed } else { left }),
                    part(p.elapsed, p.elapsed + left).or(Some(1.0)),
                ),
                None => (Some(p.elapsed), Some(1.0)),
            },
            None => (resting, Some(1.0)),
        };
    }
    let Some(p) = store.progress.get(&cue.id) else {
        return (resting, None);
    };
    if store.state(cue.id).state == WireCueState::Loaded && !store.previewing.contains(&cue.id) {
        return match loaded_stand(store, cue, p) {
            Some((at, Some(length))) => {
                (Some(if gone { at } else { length - at }), part(at, length))
            }
            Some((at, None)) => (Some(at), None),
            None => (resting, None),
        };
    }
    match p.remaining {
        Some(left) => (
            Some(if gone { p.elapsed } else { left }),
            part(p.elapsed, p.elapsed + left),
        ),
        None => match loop_pass(store, cue, p) {
            Some((into, length)) => (
                Some(if gone { p.elapsed } else { length - into }),
                part(into, length),
            ),
            None => (Some(p.elapsed), None),
        },
    }
}

/// A group's Duration cell: its length, or how far it is into it (the time left, counting
/// down) with the part gone. Past the length, or with none, nothing counts.
fn group_shown(store: &Store, cue: &Cue, gone: bool) -> (Option<f64>, Option<f32>) {
    let Some(length) = store.shown_length(cue.id) else {
        return (None, None);
    };
    #[allow(clippy::cast_possible_truncation)]
    let part = |a: f64, b: f64| (b > 0.0).then(|| (a / b).clamp(0.0, 1.0) as f32);
    let Some(p) = store.progress.get(&cue.id) else {
        return (Some(length), None);
    };
    if store.state(cue.id).state == WireCueState::Loaded && !store.previewing.contains(&cue.id) {
        // An unknown or empty one stays at zero; loaded past the length, it reads the point.
        return match loaded_stand(store, cue, p) {
            Some((at, Some(of))) if length > 0.0 => {
                (Some(if gone { at } else { of - at }), part(at, of))
            }
            Some((at, None)) if length > 0.0 => (Some(at), None),
            _ => (Some(length), None),
        };
    }
    match p.remaining {
        Some(left) => (
            Some(if gone { p.elapsed } else { left }),
            part(p.elapsed, p.elapsed + left),
        ),
        None => (Some(length), None),
    }
}

/// How far a playlist's child is on its way to the join while it counts there: from its start
/// to `join` seconds, unless the next one is already fading it out.
fn to_join(store: &Store, cue: &Cue, join: f64) -> Option<f64> {
    let p = store.progress.get(&cue.id)?;
    let at = if store.state(cue.id).state == WireCueState::Loaded
        && !store.previewing.contains(&cue.id)
    {
        // Loaded to a time, it stands there.
        loaded_stand(store, cue, p)?.0
    } else if store.is_marked_leaving(cue.id) {
        return None;
    } else {
        p.elapsed
    };
    (at < join).then_some(at)
}

/// Where a loaded cue stands in its action (Load to Time, a Load cue, a click in its timeline), and
/// its length where that is known; `None` for one loaded at its start.
fn loaded_stand(store: &Store, cue: &Cue, p: &ProgressItem) -> Option<(f64, Option<f64>)> {
    // A click in the timeline stands at a point of the file; the cue's own time starts at its
    // start trim.
    let start = match &cue.kind {
        CueKind::Audio { start_time, .. } => *start_time,
        CueKind::Video { timing, .. } => timing.start_time,
        _ => 0.0,
    };
    let at = if p.elapsed > 0.0 {
        p.elapsed
    } else {
        p.position.map_or(0.0, |position| position - start)
    };
    let mut length = cues::resting_length(store, cue).filter(|l| *l > 0.0);
    // A looping group can be loaded past its one pass: that is a point with no bar.
    if matches!(cue.kind, CueKind::Group { .. }) {
        length = length.filter(|l| at <= *l);
    }
    (at > 0.0).then(|| (length.map_or(at, |l| at.min(l)), length))
}

/// How near its pass's end a Video cue held on its last frame is reported (the engine stops a
/// microsecond short of it).
const HELD_WITHIN: f64 = 1e-4;

/// How far into its slice an endless Audio or Video cue is, and the slice's length.
pub fn loop_pass(store: &Store, cue: &Cue, p: &ProgressItem) -> Option<(f64, f64)> {
    if p.remaining.is_some() {
        return None;
    }
    let position = p.position?;
    let (start_time, end_time, slices, held) = match &cue.kind {
        CueKind::Audio {
            start_time,
            end_time,
            slices,
            ..
        } => (start_time, end_time, slices, false),
        // One held on its last frame has no end either, but is in no pass: it counts up.
        CueKind::Video { timing, .. }
            if timing.last_slice_play_count == openlab_core::PlayCount::Endless
                || (timing.slices.iter())
                    .any(|s| s.play_count == openlab_core::PlayCount::Endless) =>
        {
            (
                &timing.start_time,
                &timing.end_time,
                &timing.slices,
                timing.hold_at_end,
            )
        }
        _ => return None,
    };
    let file = store.durations.get(&cue.id).and_then(|d| d.file);
    let end = end_time.or(file).unwrap_or(position);
    let from = slices
        .iter()
        .map(|s| s.time)
        .filter(|t| *t <= position)
        .fold(*start_time, f64::max);
    let to = slices
        .iter()
        .map(|s| s.time)
        .filter(|t| *t > position)
        .fold(end, f64::min);
    if to <= from || held && to - position < HELD_WITHIN {
        return None;
    }
    // Seconds as they pass: the file's over the rate it plays at.
    let rate = store.play_rate(cue.id);
    Some((
        (position - from).clamp(0.0, to - from) / rate,
        (to - from) / rate,
    ))
}

/// What a row is drawn with besides its cue: the columns, its place in the list and whether the
/// selection is the accent colour (the list has the keys).
struct Parts {
    columns: Columns,
    at: usize,
    emphasised: bool,
    /// Another cue was chosen last than in the last frame, for a screen reader.
    moved: bool,
}

/// The colours a row's text and marks are drawn in.
#[derive(Clone, Copy)]
struct Ink {
    text: Color32,
    dim: Color32,
    /// A mark's own colour, or white on the accent selection.
    on_accent: bool,
}

impl Ink {
    fn mark(&self, colour: Color32) -> Color32 {
        if self.on_accent {
            Color32::WHITE
        } else {
            colour
        }
    }
}

#[allow(clippy::too_many_lines)]
fn draw_row(
    ui: &mut Ui,
    view: &mut View<'_>,
    row: &Row,
    parts: &Parts,
    rect: Rect,
    response: &Response,
) -> Option<Drop> {
    let doc = view.doc;
    let store = &doc.store;
    let look = view.look;
    let cue = store.cue(row.cue)?;
    let columns = &parts.columns;
    let size = columns.size;
    let selected = view.win.selection.contains(cue.id);
    let playhead = store.playhead(view.win.list) == Some(cue.id);
    let name = cues::name(store, cue);

    let held_back = held_back(store, cue);
    let open = row.is_group.then_some(row.open);
    let place = spoken::Place {
        playhead,
        depth: row.depth,
        open,
        tile: false,
    };
    spoken::item(response, selected, parts.at, open, || {
        spoken::row(store, cue, &place)
    });
    spoken::hold(response, parts.moved);

    // The band, the cue's colour over it, Find's yellow or a related cue's grey over that; the
    // selection over them all.
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, band_colour(parts.at, &look));
    let colour = if store.played.contains(&cue.id) && cue.second_color != CueColor::None {
        cue.second_color
    } else {
        cue.color
    };
    if let Some(tint) = theme::cue_colour(colour, &look) {
        painter.rect_filled(rect, 0.0, tint.gamma_multiply(0.22));
    }
    let on_accent = selected && parts.emphasised;
    if selected {
        let fill = if parts.emphasised {
            look.selection
        } else {
            look.selection_behind
        };
        painter.rect_filled(rect, 0.0, fill);
    } else if view.win.find.found(cue.id) {
        painter.rect_filled(rect, 0.0, look.yellow.gamma_multiply(0.45));
    } else if view.win.related.holds(view.win.list, cue.id) {
        painter.rect_filled(rect, 0.0, look.grey.gamma_multiply(0.4));
    }
    let ink = if on_accent {
        Ink {
            text: look.on_selection,
            dim: look.on_selection.gamma_multiply(0.7),
            on_accent,
        }
    } else {
        Ink {
            text: look.text,
            dim: look.dim,
            on_accent,
        }
    };
    // A disarmed cue's words are half as strong; its marks are not.
    let words = if cue.armed {
        ink.text
    } else {
        ink.text.gamma_multiply(DISARMED)
    };
    let words_dim = if cue.armed {
        ink.dim
    } else {
        ink.dim.gamma_multiply(DISARMED)
    };
    if !cue.armed {
        let line = if on_accent {
            Color32::WHITE.gamma_multiply(0.3)
        } else {
            disarmed_line(&look)
        };
        pattern(&painter, rect, line, cue.skipped(cue.armed));
    }
    if playhead {
        let colour = pointer_colour(on_accent || look.dark);
        // GO fires another list's cue: the pointer steps back.
        let colour = if store.go_elsewhere(view.win.list).is_some() {
            colour.gamma_multiply(POINTER_ASIDE)
        } else {
            colour
        };
        pointer(&painter, rect, colour, doc.link_down());
    }
    let boxes = boxes(store, view.win.rows.all(), parts.at, row);
    let name_cell = Columns::cell(columns.name, rect);
    draw_boxes(&painter, &boxes, rect, name_cell, &look);

    // The status column's marks, each in its own place so they line up down the list.
    let s = scale(size);
    let side = (16.0 * s).round();
    let status = Columns::cell(columns.status, rect);
    let slot = |x: f32, w: f32| {
        let left = status.left() + (x * s).round();
        let w = (w * s).round();
        Rect::from_center_size(
            pos2(left + w / 2.0, rect.center().y),
            vec2(side.min(w), side),
        )
    };
    let (state, beside) = row_marks(store, cue.id, &look, doc.link_down());
    let draw = |at: Rect, mark: Mark| match mark {
        Mark::Still(icon, colour) => icons::draw(&painter, at, icon, ink.mark(colour)),
        Mark::Turning(colour) => {
            let time = ui.input(|i| i.time);
            icons::turning_dots(&painter, at, ink.mark(colour), time);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    };
    if let Some(mark) = state {
        draw(slot(10.0, 16.0), mark);
    } else if store.has_broken_child(cue.id) {
        icons::draw(
            &painter,
            slot(10.0, 16.0),
            Icon::Warning,
            ink.mark(look.caution),
        );
    }
    icons::draw(&painter, slot(28.0, 16.0), kind_icon(cue), ink.dim);
    let flag = flag_mark(cue, row);
    if let Some(mark) = beside {
        draw(slot(46.0, 16.0), mark);
    } else if held_back {
        icons::draw(
            &painter,
            slot(46.0, 16.0),
            Icon::Drawing("output-overridden"),
            ink.mark(look.red),
        );
    } else if let Some(drawing) = flag {
        icons::draw(
            &painter,
            slot(46.0, 16.0),
            Icon::Drawing(drawing),
            ink.mark(look.orange),
        );
    }

    let font = FontId::proportional(font_size(size));
    let number = Columns::cell(columns.number, rect);
    clipped(
        &painter,
        number,
        TEXT_IN,
        cue.number.as_deref().unwrap_or(""),
        &font,
        words,
    );

    let indent = f32::from(row.depth) * INDENT;
    let disclosure = Rect::from_center_size(
        pos2(name_cell.left() + indent + 10.0, rect.center().y),
        vec2(12.0, 12.0),
    );
    if row.is_group {
        chevron(&painter, disclosure, row.open, ink.dim);
    }
    let inset = text_inset(&boxes);
    let text_cell = Rect::from_x_y_ranges(
        name_cell.left()..=(name_cell.right() - inset),
        rect.y_range(),
    );
    clipped(&painter, text_cell, indent + NAME_IN, &name, &font, words);

    draw_target(
        &painter,
        view,
        cue,
        Columns::cell(columns.target, rect),
        &font,
        words,
        ink,
    );

    // The times: what counts is in the text's colour, a nothing is dim.
    let time = |span: (f32, f32), seconds: f64, bright: bool| {
        clipped(
            &painter,
            Columns::cell(span, rect),
            TIME_IN,
            &times::running(seconds),
            &font,
            if bright { words } else { words_dim },
        );
    };
    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    let count = |w: openlab_core::protocol::WaitProgress, gone: bool| {
        if gone { w.elapsed } else { w.remaining }
    };
    match waits.pre {
        Some(w) => time(columns.pre, count(w, view.win.elapsed[0]), true),
        None => time(columns.pre, cue.pre_wait, cue.pre_wait > 0.0),
    }
    // A playlist child's Post-Wait is its time to the next one, whatever its own is.
    match (store.join(cue.id), waits.post) {
        (Some(join), _) => {
            let at = to_join(store, cue, join);
            #[allow(clippy::cast_possible_truncation)]
            if let Some(at) = at {
                let colour = progress_colour(store, cue.id, &look);
                progress(
                    &painter,
                    Columns::cell(columns.post, rect),
                    (at / join) as f32,
                    ink.mark(colour),
                );
            }
            let gone = view.win.elapsed[2];
            let shown = at.map_or(join, |at| if gone { at } else { join - at });
            time(columns.post, shown, join > 0.0);
        }
        (None, Some(w)) => time(columns.post, count(w, view.win.elapsed[2]), true),
        (None, None) => {
            // A Wait cue's post-wait is its length: running, it counts with the action in every
            // continue mode, not only when the engine times a post-wait.
            let running = store
                .progress
                .get(&cue.id)
                .filter(|_| matches!(cue.kind, CueKind::Wait { .. }))
                .and_then(|p| p.remaining.map(|left| (p.elapsed, left)));
            let own = cue.continue_mode != ContinueMode::AutoFollow;
            match running {
                Some((gone, left)) => {
                    let shown = if view.win.elapsed[2] { gone } else { left };
                    time(columns.post, shown, own);
                }
                None => {
                    let wait = cues::post_wait(store, cue);
                    time(columns.post, wait, own && wait > 0.0);
                }
            }
        }
    }
    let (shown, part) = duration_shown(view, cue);
    if let Some(part) = part {
        let colour = progress_colour(store, cue.id, &look);
        progress(
            &painter,
            Columns::cell(columns.duration, rect),
            part,
            ink.mark(colour),
        );
    }
    // The Duration is never dimmed, zero too, as the Mac's (CueListViewController.swift:2468);
    // only the waits' zeros are.
    if let Some(seconds) = shown {
        time(columns.duration, seconds, true);
    }
    let mode = match cue.continue_mode {
        ContinueMode::DoNotContinue => None,
        ContinueMode::AutoContinue => Some(Icon::Continue),
        ContinueMode::AutoFollow => Some(Icon::Follow),
    };
    if let Some(icon) = mode {
        let cell = Columns::cell(columns.mode, rect);
        icons::draw(
            &painter,
            Rect::from_center_size(cell.center(), vec2(side, side)),
            icon,
            ink.dim,
        );
    }

    if columns.others.1 > columns.others.0
        && let Some(others) = store.others_at.get(&cue.id)
    {
        let cell = Columns::cell(columns.others, rect);
        draw_others(&painter, cell, others, on_accent, ink.text);
        let names: Vec<&str> = others.iter().map(|o| o.name.as_str()).collect();
        let said = strings::collab::selected_by(&names);
        // Beside the row's own response, which keeps its clicks.
        let id = ui.scope_id().with(("others-at", cue.id.0));
        let dots = ui.interact(cell, id, Sense::hover());
        dots.widget_info(|| WidgetInfo::labeled(Role::Label, true, said.as_str()));
        dots.on_hover_text(&said);
    }

    if let Some(p) = response.hover_pos()
        && p.x < columns.status.1
        && view.win.drag.is_none()
        && let Some(detail) = state_detail(store, cue.id)
            .map(|why| strings::state_reason(shown_state(store, cue.id), &why))
            .or(held_back.then(|| strings::HELD_BACK.to_owned()))
            .or(store
                .is_ringing(cue.id)
                .then(|| strings::effects::RINGING.to_owned()))
            .or((store.auditioning.contains(&cue.id)).then(|| strings::AUDITIONING.to_owned()))
    {
        // As the Mac's: which cue, then its state and why.
        let named = super::warnings::labeler(store)(strings::problems::Item::Cue(cue.id));
        response
            .clone()
            .on_hover_text_at_pointer(format!("{named}\n{detail}"));
    }

    edit_cell(ui, view, cue, columns, rect, f32::from(row.depth) * INDENT);
    press(ui, view, cue, row, columns, disclosure, response);
    drop_on(ui, view, cue, row, rect, columns)
}

/// The type's picture: a group's says its mode.
pub(crate) fn kind_icon(cue: &Cue) -> Icon {
    match &cue.kind {
        CueKind::Group { mode, .. } => match mode {
            GroupMode::Timeline => Icon::Kind("group"),
            GroupMode::Playlist { .. } => Icon::Drawing("kind-group-playlist"),
            GroupMode::StartFirstAndEnter => Icon::Drawing("kind-group-enter"),
            GroupMode::StartFirstAndGoToNext => Icon::Drawing("kind-group-next"),
            GroupMode::StartRandom => Icon::Drawing("kind-group-random"),
        },
        kind => Icon::Kind(kind.type_name()),
    }
}

/// The flag a row shows: its own, or a hollow one on a closed group with a flagged cue inside.
fn flag_mark(cue: &Cue, row: &Row) -> Option<&'static str> {
    if cue.flagged {
        return Some("flagged");
    }
    (row.is_group && !row.open && flagged_inside(cue)).then_some("flagged-inside")
}

/// Whether a cue inside a group is flagged.
pub(super) fn flagged_inside(group: &Cue) -> bool {
    let mut stack: Vec<&Cue> = group.children().iter().collect();
    while let Some(c) = stack.pop() {
        if c.flagged {
            return true;
        }
        stack.extend(c.children());
    }
    false
}

/// A group's disclosure mark: a chevron pointing down while it is open, right while closed.
fn chevron(painter: &Painter, rect: Rect, open: bool, colour: Color32) {
    let c = rect.center();
    let (a, b, d) = if open {
        (
            pos2(c.x - 4.0, c.y - 2.0),
            pos2(c.x, c.y + 2.0),
            pos2(c.x + 4.0, c.y - 2.0),
        )
    } else {
        (
            pos2(c.x - 2.0, c.y - 4.0),
            pos2(c.x + 2.0, c.y),
            pos2(c.x - 2.0, c.y + 4.0),
        )
    };
    painter.add(Shape::line(vec![a, b, d], Stroke::new(1.5, colour)));
}

/// The part of one group's box that crosses a row.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BoxPart {
    level: u16,
    colour: Mode,
    top: bool,
    bottom: bool,
    /// Of the boxes ending on this row, how many are round this one.
    bottom_rank: u16,
    /// A playlist's next cue: a pointer on the box's left edge.
    marked: bool,
}

/// A group's mode, as its box is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Timeline,
    Playlist,
    Random,
    Enter,
    Next,
}

fn mode_of(cue: &Cue) -> Mode {
    match &cue.kind {
        CueKind::Group { mode, .. } => match mode {
            GroupMode::Timeline => Mode::Timeline,
            GroupMode::Playlist { .. } => Mode::Playlist,
            GroupMode::StartRandom => Mode::Random,
            GroupMode::StartFirstAndEnter => Mode::Enter,
            GroupMode::StartFirstAndGoToNext => Mode::Next,
        },
        _ => Mode::Timeline,
    }
}

/// The boxes row `at` draws: one for each group it is inside, and its own when it is an open or
/// empty group. A box ends on the last row shown inside it.
fn boxes(store: &Store, rows: &[Row], at: usize, row: &Row) -> Vec<BoxPart> {
    let next_depth = rows.get(at + 1).map(|r| r.depth);
    let ends = |level: u16| next_depth.is_none_or(|d| d <= level);
    let mut groups = Vec::new();
    let mut up = store.index().parent(row.cue);
    while let Some(g) = up {
        groups.push(g);
        up = store.index().parent(g);
    }
    groups.reverse();
    let mut parts: Vec<BoxPart> = Vec::with_capacity(groups.len() + 1);
    for (level, group) in groups.iter().enumerate() {
        let Some(g) = store.cue(*group) else {
            continue;
        };
        let level = u16::try_from(level).unwrap_or(u16::MAX);
        parts.push(BoxPart {
            level,
            colour: mode_of(g),
            top: false,
            bottom: ends(level),
            bottom_rank: 0,
            marked: store.playlist_next.get(group) == Some(&row.cue),
        });
    }
    if let Some(cue) = store.cue(row.cue)
        && row.is_group
    {
        let empty = store.index().kids(CueContainer::Group(row.cue)).is_empty();
        if row.open || empty {
            parts.push(BoxPart {
                level: row.depth,
                colour: mode_of(cue),
                top: true,
                bottom: empty || ends(row.depth),
                bottom_rank: 0,
                marked: false,
            });
        }
    }
    // Outermost first, so the outermost bottom edge is the lowest.
    for (rank, part) in parts.iter_mut().filter(|p| p.bottom).enumerate() {
        part.bottom_rank = u16::try_from(rank).unwrap_or(u16::MAX);
    }
    parts
}

/// The boxes' inset from the Name cell's sides and a row's edges, and each level's step in from
/// the right.
const BOX_EDGE: f32 = 1.5;
const BOX_STEP: f32 = 3.0;

/// How far in from the Name cell's right its text ends, so no box crosses it.
fn text_inset(parts: &[BoxPart]) -> f32 {
    parts.iter().map(|p| p.level).max().map_or(0.0, |deepest| {
        BOX_EDGE + f32::from(deepest) * BOX_STEP + 2.0
    }) + 2.0
}

fn draw_boxes(painter: &Painter, parts: &[BoxPart], row: Rect, name: Rect, look: &Look) {
    let column = Rect::from_x_y_ranges(
        (name.left() - BETWEEN / 2.0)..=(name.right() + BETWEEN / 2.0),
        row.y_range(),
    );
    for part in parts {
        let colour = match part.colour {
            Mode::Timeline => look.green,
            Mode::Playlist => look.orange,
            Mode::Random => purple(look),
            Mode::Enter | Mode::Next => look.blue,
        };
        let left = (column.left() + f32::from(part.level) * INDENT + BOX_EDGE).floor() + 0.5;
        let right = (column.right() - BOX_EDGE - f32::from(part.level) * BOX_STEP).floor() - 0.5;
        if right - left <= 2.0 {
            continue;
        }
        let stroke = Stroke::new(1.0, colour);
        let top = part.top.then(|| row.top() + BOX_EDGE.floor() + 0.5);
        let bottom = part
            .bottom
            .then(|| row.bottom() - (BOX_EDGE.floor() + 0.5 + f32::from(part.bottom_rank.min(2))));
        let upper = top.unwrap_or(row.top());
        let lower = bottom.unwrap_or(row.bottom());
        let rounded = part.colour == Mode::Enter && (top.is_some() || bottom.is_some());
        if rounded && let (Some(t), Some(b)) = (top, bottom) {
            painter.rect_stroke(
                Rect::from_min_max(pos2(left, t), pos2(right, b)),
                4.0,
                stroke,
                StrokeKind::Middle,
            );
        } else {
            painter.vline(left, upper..=lower, stroke);
            painter.vline(right, upper..=lower, stroke);
            if let Some(t) = top {
                painter.hline(left..=right, t, stroke);
            }
            if let Some(b) = bottom {
                painter.hline(left..=right, b, stroke);
            }
        }
        if part.marked {
            let y = row.center().y.round();
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(left, y - 4.5),
                    pos2(left + 6.0, y),
                    pos2(left, y + 4.5),
                ],
                colour,
                Stroke::NONE,
            ));
        }
    }
}

/// AppKit's purple, for a random group's box.
fn purple(look: &Look) -> Color32 {
    if look.dark {
        Color32::from_rgb(191, 90, 242)
    } else {
        Color32::from_rgb(175, 82, 222)
    }
}

/// Whether a cue's Target cell shows its file as gone: only when the file named is missing, as
/// the Mac's (CueListViewController.swift:2490); a cue with no file shows the file glyph.
fn file_missing(problems: &[WireProblem]) -> bool {
    problems
        .iter()
        .any(|p| matches!(p, WireProblem::MediaMissing { .. }))
}

/// The colours that stand for people, by their number: the show computer's first. The same in both
/// looks and on both systems; a tenth person has the second's.
const PEOPLE: [Color32; 8] = [
    Color32::from_rgb(10, 132, 255),
    Color32::from_rgb(255, 149, 0),
    Color32::from_rgb(175, 82, 222),
    Color32::from_rgb(52, 199, 89),
    Color32::from_rgb(255, 45, 85),
    Color32::from_rgb(90, 200, 250),
    Color32::from_rgb(255, 214, 10),
    Color32::from_rgb(162, 132, 94),
];

pub fn person_colour(number: u8) -> Color32 {
    (PEOPLE.get(usize::from(number) % PEOPLE.len()))
        .copied()
        .unwrap_or(Color32::GRAY)
}

/// The dots of who else has a cue selected: up to three, else two and how many more there are.
fn draw_others(painter: &Painter, cell: Rect, others: &[Other], on_accent: bool, ink: Color32) {
    const SIDE: f32 = 8.0;
    const STEP: f32 = 10.0;
    let dots = if others.len() > 3 { 2 } else { others.len() };
    let mut x = cell.left() + 2.0 + SIDE / 2.0;
    for other in others.iter().take(dots) {
        let at = pos2(x, cell.center().y);
        painter.circle_filled(at, SIDE / 2.0, person_colour(other.colour));
        if on_accent {
            // On the selection's own blue the show computer's dot would not be seen.
            painter.circle_stroke(at, SIDE / 2.0, Stroke::new(1.0, Color32::WHITE));
        }
        x += STEP;
    }
    if others.len() > dots {
        let rest = Rect::from_min_max(pos2(x - SIDE / 2.0, cell.top()), cell.max);
        let text = format!("+{}", others.len() - dots);
        clipped(painter, rest, 0.0, &text, &FontId::proportional(10.0), ink);
    }
}

fn draw_target(
    painter: &Painter,
    view: &View<'_>,
    cue: &Cue,
    cell: Rect,
    font: &FontId,
    words: Color32,
    ink: Ink,
) {
    let store = &view.doc.store;
    let look = &view.look;
    if cue.kind.has_media() {
        let missing = file_missing(store.problems(cue.id));
        let side = (16.0 * scale(view.doc.store.workspace().settings.cue_list_row_size)).round();
        let at = Rect::from_center_size(cell.center(), vec2(side, side));
        if store.copying.cues.contains(&cue.id) {
            icons::draw(
                painter,
                at,
                Icon::Drawing("target-file-copying"),
                ink.mark(look.caution),
            );
        } else if missing {
            icons::draw(painter, at, Icon::FileMissing, ink.dim);
        } else {
            icons::draw(painter, at, Icon::File, ink.dim);
        }
        return;
    }
    if !cue.kind.has_target() {
        return;
    }
    let shown = if cue.kind.target_type().is_cue() {
        cue.kind.cue_target().and_then(|id| store.target(id)).map(
            |target| match cues::target_number(store, target) {
                Some(number) => number.to_owned(),
                None => cues::target_label(store, target).into_owned(),
            },
        )
    } else {
        cue.kind.target_patch().and_then(|id| {
            let patches = &store.workspace().patches;
            let patch = patches.iter().find(|p| p.id == id);
            patch.map(|p| strings::settings::shown_patch(&p.name).to_owned())
        })
    };
    let (text, colour) = match &shown {
        Some(shown) => (shown.as_str(), words),
        None => (strings::NO_TARGET, ink.mark(look.yellow)),
    };
    centred(painter, cell, text, font, colour);
}

/// Text in the middle of a cell, cut short with an ellipsis where it does not fit.
fn centred(painter: &Painter, cell: Rect, s: &str, font: &FontId, colour: Color32) {
    let room = cell.width() - 2.0 * TEXT_IN;
    if s.is_empty() || room < 8.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font.clone(), colour);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = painter.layout_job(job);
    let at = cell.center() - galley.size() / 2.0;
    painter.galley(at, galley, colour);
}

/// Text in a cell, cut short with an ellipsis where it does not fit.
pub fn clipped(painter: &Painter, cell: Rect, left: f32, s: &str, font: &FontId, colour: Color32) {
    if s.is_empty() {
        return;
    }
    let room = cell.width() - left;
    if room < 8.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font.clone(), colour);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = painter.layout_job(job);
    let y = cell.center().y - galley.size().y / 2.0;
    painter.galley(pos2(cell.left() + left, y), galley, colour);
}

/// How far a running cue is, behind its Duration or a playlist child's Post-Wait: the cell outlined in the colour and filled to
/// the part gone.
fn progress(painter: &Painter, cell: Rect, part: f32, colour: Color32) {
    let frame = cell.shrink2(vec2(1.0, 3.0));
    painter.rect_stroke(frame, 3.0, Stroke::new(1.0, colour), StrokeKind::Inside);
    let done = Rect::from_min_size(
        frame.min,
        vec2(frame.width() * part.clamp(0.0, 1.0), frame.height()),
    );
    if done.width() >= 1.0 {
        painter.rect_filled(done, 3.0, colour.gamma_multiply(0.25));
    }
}

/// The playhead's pointer's colour: white on dark and on the accent, near black on light.
pub(super) fn pointer_colour(on_dark: bool) -> Color32 {
    if on_dark {
        Color32::WHITE
    } else {
        Color32::from_gray(38)
    }
}

/// The playhead's pointer at the left edge of a row. With the link to the show computer down it is where
/// it last was known to be: its outline.
pub(super) fn pointer(painter: &Painter, rect: Rect, colour: Color32, link_down: bool) {
    let (fill, edge) = if link_down {
        (Color32::TRANSPARENT, Stroke::new(1.0, colour))
    } else {
        (colour, Stroke::NONE)
    };
    painter.add(Shape::convex_polygon(
        vec![
            pos2(rect.left(), rect.top()),
            pos2(rect.left() + POINTER, rect.center().y),
            pos2(rect.left(), rect.bottom()),
        ],
        fill,
        edge,
    ));
}

/// The lines over a disarmed row that is not on the accent.
pub(super) fn disarmed_line(look: &Look) -> Color32 {
    look.text.gamma_multiply(0.16 / 0.847)
}

/// A disarmed cue's row: lines rising to the right; one that is skipped as well: upright lines
/// that swing a little to each side.
pub(super) fn pattern(painter: &Painter, rect: Rect, colour: Color32, skipped: bool) {
    if skipped {
        let mut x = rect.left() + PITCH / 2.0;
        while x < rect.right() {
            let mut points = Vec::with_capacity(32);
            let mut y = rect.top();
            let mut side = 1.0;
            while y < rect.bottom() {
                // A half swing: out and back over half a pitch of height.
                for step in 0..=4 {
                    let t = step as f32 / 4.0;
                    let bulge = 2.0 * 2.5 * 0.75 * t * (1.0 - t) * 2.0;
                    points.push(pos2(x + side * bulge, y + t * PITCH / 2.0));
                }
                y += PITCH / 2.0;
                side = -side;
            }
            painter.add(Shape::line(points, Stroke::new(1.0, colour)));
            x += PITCH;
        }
    } else {
        let mut x = rect.left() - rect.height();
        while x < rect.right() {
            painter.line_segment(
                [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
                Stroke::new(1.5, colour),
            );
            x += PITCH;
        }
    }
}

/// The cell typed in keeps its field, and so the keys, where its row is scrolled out of view: with
/// no field drawn the next Space would be GO. One whose row is in no open group any more (its
/// group was closed) ends its typing, as a click elsewhere does.
fn edit_out_of_view(
    ui: &mut Ui,
    view: &mut View<'_>,
    drawn: &std::ops::Range<usize>,
    place: impl FnOnce(usize) -> (Columns, Rect),
) {
    let Some(cue) = view.win.editing.as_ref().map(|e| e.cue) else {
        return;
    };
    match view.win.rows.index(cue) {
        Some(at) if drawn.contains(&at) => {}
        Some(at) => {
            let depth = view.win.rows.all().get(at).map_or(0, |r| r.depth);
            let (columns, rect) = place(at);
            if let Some(cue) = view.doc.store.cue(cue) {
                edit_cell(ui, view, cue, &columns, rect, f32::from(depth) * INDENT);
            }
        }
        None => {
            if let Some(editing) = view.win.editing.take() {
                view.commit(&editing);
            }
        }
    }
}

/// `nested`: how far in the row's name is, for the groups it is in.
fn edit_cell(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    columns: &Columns,
    row: Rect,
    nested: f32,
) {
    let Some(mut editing) = view.win.editing.take_if(|e| e.cue == cue.id) else {
        return;
    };
    // A cell being typed in may have become one that is only shown.
    if editing.field == Field::PostWait && view.doc.store.join(cue.id).is_some() {
        return;
    }
    let mut cell = Columns::cell(columns.of(editing.field), row);
    if editing.field == Field::Name {
        // The name's field is where the name is, the frames of its groups in view beside it, and
        // at least wide enough to type in, whatever the column's width.
        cell.set_left(cell.left() + nested + NAME_IN - TEXT_IN);
        cell.set_right(cell.right().max(cell.left() + NAME_EDITOR_LEAST));
    }
    let rect = cell.shrink2(vec2(0.0, 1.0));
    let size = columns.size;
    let id = Id::unique(("cell-edit", cue.id.0, editing.field));
    let edit = TextEdit::singleline(&mut editing.text)
        .id(id)
        .font(FontId::proportional(font_size(size)))
        .margin(vec2(
            TEXT_IN - 1.0,
            (rect.height() - font_size(size) * 1.3).max(0.0) / 2.0,
        ))
        .desired_width(rect.width());
    // In a place of its own: a field taller than its row moves nothing under it.
    let mut place = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let response = place.put(rect, edit);
    response
        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, strings::field(editing.field)));
    if editing.new {
        editing.new = false;
        response.request_focus();
        select_all(ui.ctx(), id);
        view.win.editing = Some(editing);
    } else if response.lost_focus() {
        if !ui.input(|i| i.key_pressed(Key::Escape)) {
            view.commit(&editing);
        }
    } else {
        view.win.editing = Some(editing);
    }
}

/// All of a field's text selected, so that typing replaces it.
pub fn select_all(ctx: &egui::Context, field: egui::Id) {
    let mut state = TextEdit::load_state(ctx, field).unwrap_or_default();
    // Held within the text where it is read.
    let all = egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(usize::MAX),
    );
    state.cursor.set_char_range(Some(all));
    TextEdit::store_state(ctx, field, state);
}

/// A field that Tab or Shift-Tab gave the keys opens with its text selected, as AppKit's; a click
/// places the caret. Not for notes and other running text, which keep their caret.
pub fn select_on_tab(field: &egui::Response) {
    let by_key = field
        .focused_via()
        .is_some_and(|via| via != egui::FocusDirection::None);
    if by_key && field.gained_focus() {
        select_all(&field.ctx, field.id);
    }
}

fn press(
    ui: &Ui,
    view: &mut View<'_>,
    cue: &Cue,
    row: &Row,
    columns: &Columns,
    disclosure: Rect,
    response: &Response,
) {
    if let Some(open) = spoken::folded(ui, response) {
        view.win.rows.set_open(cue.id, open && row.is_group);
        return;
    }
    // A plain click on the row, wherever the pointer rests: never on its file or its mark.
    if spoken::pressed(ui, response) {
        if !view.win.in_list_window {
            view.win.leave_list();
        }
        view.win.selection.set(cue.id);
        view.out.push(Do::Choose);
        return;
    }
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let modifiers = ui.input(|i| i.modifiers);
    let editable = !view.doc.edit_locked();
    let field = pointer.and_then(|p| columns.field(p.x));
    let on_disclosure = row.is_group && pointer.is_some_and(|p| disclosure.expand(4.0).contains(p));

    if on_disclosure && response.clicked() {
        view.win.rows.set_open(cue.id, !row.open);
        return;
    }
    // The file button does its own thing: the selection stays.
    let on_file = cue.kind.has_media() && field == Some(Field::Target);
    if on_file && response.clicked() && editable {
        view.out.push(Do::ChooseFile(cue.id));
        return;
    }
    let pressed = response.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed() || i.pointer.secondary_pressed());
    if pressed && !on_disclosure && !on_file {
        let secondary = ui.input(|i| i.pointer.secondary_pressed());
        // A plain press in the status column moves the playhead to the cue. Locked to the
        // selection it goes with the choice below; unlocked, nothing else would move it.
        let on_status = pointer.is_some_and(|p| p.x < columns.status.1);
        let locked = view.doc.locks_playhead();
        if on_status && !locked && !secondary && !modifiers.any() {
            view.out
                .push(Do::Transport(vec![TransportAction::SetPlayhead {
                    list: view.win.list,
                    cue: Some(cue.id),
                }]));
            view.win.go_to = Some(view.win.list);
        }
        let selected = view.win.selection.contains(cue.id);
        let Window {
            selection, rows, ..
        } = &mut *view.win;
        if modifiers.shift {
            selection.extend_to(rows, cue.id);
        } else if modifiers.command {
            selection.toggle(rows, cue.id);
        } else if !selected || (!secondary && selection.len() == 1) {
            selection.set(cue.id);
        }
        view.out.push(Do::Choose);
    } else if response.clicked()
        && !on_disclosure
        && !modifiers.any()
        && view.win.selection.len() > 1
    {
        // Let go without a drag: one of several chosen cues becomes the only one.
        view.win.selection.set(cue.id);
        view.out.push(Do::Choose);
    }
    if response.double_clicked()
        && editable
        && !on_disclosure
        && let Some(field) = field
    {
        view.win.edit_cell(view.doc, cue.id, field);
    }
    if response.drag_started_by(PointerButton::Primary) && editable && view.win.editing.is_none() {
        let ids = if view.win.selection.contains(cue.id) {
            view.win.selected(view.doc)
        } else {
            vec![cue.id]
        };
        view.win.drag = Some(cues::top_level(&view.doc.store, &ids));
    }
    if editable {
        let on_mode = pointer.is_some_and(|p| p.x >= columns.mode.0 && p.x < columns.mode.1);
        let asked = on_mode && response.clicked() && !modifiers.any();
        let cell = Columns::cell(columns.mode, response.rect);
        continue_menu(view, cue, cell, asked, response);
    }
    // No menu comes up while something is carried: its right click does nothing.
    if view.win.drag.is_none() && view.win.new_drag.is_none() {
        response.context_menu(|ui| super::row_menu::show(ui, view, cue.id));
    }
}

use super::window::Window;

/// A click on a row's continue cell opens the three modes there, the cue's ticked (QLab 5: the
/// cell is a menu); a choice changes that cue.
fn continue_menu(view: &mut View<'_>, cue: &Cue, cell: Rect, asked: bool, response: &Response) {
    let id = egui::Id::unique(("continue-menu", view.win.list.0, cue.id.0));
    egui::Popup::menu(response)
        .id(id)
        .anchor(cell)
        .open_memory(asked.then_some(egui::SetOpenCommand::Toggle))
        .show(|ui| {
            super::controls::menu_rows(ui);
            for value in [
                ContinueMode::DoNotContinue,
                ContinueMode::AutoContinue,
                ContinueMode::AutoFollow,
            ] {
                let on = cue.continue_mode == value;
                let title = strings::continue_mode(value);
                if super::controls::menu_choice(ui, on, title).clicked() && !on {
                    view.edit(cues::set(cue.id, CueProperty::ContinueMode { value }));
                }
            }
        });
}

/// Whether dragged cues would be copied and none of them is left in the list shown: another list
/// came up, or they were deleted.
fn has_none_to_copy(ui: &Ui, view: &View<'_>) -> bool {
    let dragged = view.win.drag.as_deref();
    carry::copies(ui.ctx())
        && dragged.is_some_and(|ids| !cues::any_of(&view.doc.store, view.win.list, ids))
}

/// Where a drag over this row would put its cues.
fn drop_on(
    ui: &Ui,
    view: &View<'_>,
    cue: &Cue,
    row: &Row,
    rect: Rect,
    columns: &Columns,
) -> Option<Drop> {
    // A new cue's type lands between rows or in a group, and takes no notice of the Target cell.
    let new = view.win.new_drag.is_some();
    let dragged: &[CueId] = match &view.win.drag {
        Some(ids) => ids,
        None if new => &[],
        None => return None,
    };
    let p: Pos2 = carry::drag_at(ui, view.win)?;
    // Only what shows of the row: its part under the header or the inspector takes nothing.
    if !rect.contains(p) || !ui.clip_rect().contains(p) {
        return None;
    }
    if has_none_to_copy(ui, view) {
        return None;
    }
    // A copy is never a target, and may go into the very group it is of.
    let copies = !new && carry::copies(ui.ctx());
    let store = &view.doc.store;
    let accent = view.look.accent;
    let outline = |area: Rect| {
        let painter = ui.painter_at(rect);
        let frame = area.shrink(1.5);
        painter.rect_filled(frame, 5.0, accent.gamma_multiply(0.25));
        painter.rect_stroke(frame, 5.0, Stroke::new(2.0, accent), StrokeKind::Middle);
    };
    if let Some(Cargo::List(list)) = view.win.new_drag {
        // Here a list is only ever a target (Q1901): anywhere but on such a cell nothing would happen.
        let list = Target::List(store.list(list)?);
        let on_cell = p.x >= columns.target.0 && p.x < columns.target.1;
        if !on_cell || cues::target_problem(cue, list).is_some() {
            return None;
        }
        outline(Columns::cell(columns.target, rect));
        let command = cues::set(
            cue.id,
            CueProperty::Target {
                value: Some(list.id()),
            },
        );
        return Some(Drop::Target(Box::new(command)));
    }
    let on_target = p.x >= columns.target.0 && p.x < columns.target.1;
    if !new && !copies && on_target && !dragged.contains(&cue.id) {
        let command = target_drop(store, dragged, cue)?;
        outline(Columns::cell(columns.target, rect));
        return Some(Drop::Target(Box::new(command)));
    }
    let part = (p.y - rect.top()) / rect.height();
    let at = cues::place(store, cue.id)?;
    let x = columns.name.0 + f32::from(row.depth) * INDENT + NAME_IN;
    let drop = if row.is_group && (0.28..0.72).contains(&part) {
        Drop::Place {
            to: Position {
                parent: Some(cue.id),
                index: cue.children().len(),
                list: at.list,
            },
            line: None,
        }
    } else if part < 0.5 {
        Drop::Place {
            to: at,
            line: Some((x, rect.top() + 1.0)),
        }
    } else if row.is_group && row.open {
        // Under an open group's own row: its first place.
        Drop::Place {
            to: Position {
                parent: Some(cue.id),
                index: 0,
                list: at.list,
            },
            line: Some((x + INDENT, rect.bottom() - 1.0)),
        }
    } else {
        Drop::Place {
            to: Position {
                index: at.index + 1,
                ..at
            },
            line: Some((x, rect.bottom() - 1.0)),
        }
    };
    let Drop::Place { to, line } = &drop else {
        return None;
    };
    if !new && !copies && !cues::can_move(store, dragged, to.parent) {
        return None;
    }
    if line.is_none() {
        outline(rect);
    }
    Some(drop)
}

/// Cues dropped on a cue's Target cell: one that can be its target becomes it, else they take it
/// as theirs.
fn target_drop(store: &Store, dragged: &[CueId], onto: &Cue) -> Option<Command> {
    if let [only] = dragged
        && let Some(target) = store.cue(*only)
        && cues::target_problem(onto, Target::Cue(target)).is_none()
    {
        return Some(cues::set(
            onto.id,
            CueProperty::Target {
                value: Some(target.id),
            },
        ));
    }
    let fits = dragged.iter().all(|id| {
        store
            .cue(*id)
            .is_some_and(|c| cues::target_problem(c, Target::Cue(onto)).is_none())
    });
    fits.then(|| {
        cues::set_all(
            dragged,
            CueProperty::Target {
                value: Some(onto.id),
            },
        )
    })
    .flatten()
}

/// What pausing or resuming each of `ids` would do now.
pub fn pause_resume(store: &Store, ids: &[CueId]) -> Vec<TransportAction> {
    ids.iter()
        .filter_map(|id| {
            let cue = *id;
            match store.state(cue).state {
                // A cue that broke while paused reads broken: resuming lets go of it.
                WireCueState::Paused | WireCueState::Broken => {
                    Some(TransportAction::Resume { cue })
                }
                WireCueState::Stopping => None,
                state if is_active(state) => Some(TransportAction::Pause { cue }),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The audition mark stays in the state's place from start to end of an audition, with paused
    /// and stopping beside it; a preview's is beside whatever the cue does in the show.
    #[test]
    fn an_auditions_mark_stays_in_its_place_while_it_is_paused_or_stops() {
        use crate::ui::window::head_tests::{store, workspace};
        use openlab_core::protocol::{RuntimeChange, ServerMessage};
        let id = uuid::Uuid::from_u128;
        let mut store = store(workspace(openlab_core::CueListId(id(2))));
        let look = Look::of(true);
        let cue = CueId(id(9));
        let mut seq = 0;
        let mut told = |store: &mut Store, change| {
            seq += 1;
            let changes = vec![change];
            store.apply(ServerMessage::Runtime { seq, changes });
        };
        let state = |state| RuntimeChange::CueState {
            cue,
            state,
            reason: None,
            tailing: false,
            crossfade: None,
        };
        let audition = Mark::Still(AUDITION, look.blue);
        told(&mut store, RuntimeChange::Auditioning { cue, active: true });
        for (now, beside) in [
            (WireCueState::PreWaiting, None),
            (WireCueState::Running, None),
            (
                WireCueState::Paused,
                Some(Mark::Still(Icon::Paused, look.blue)),
            ),
            (WireCueState::Stopping, Some(Mark::Turning(look.text))),
        ] {
            told(&mut store, state(now));
            assert_eq!(
                row_marks(&store, cue, &look, false),
                (Some(audition), beside),
                "{now:?}"
            );
        }
        // The same cue in the show, previewed as an audition.
        told(
            &mut store,
            RuntimeChange::Preview {
                cue,
                active: true,
                fading: false,
            },
        );
        let running = Mark::Still(Icon::Running, look.green);
        for (now, mark) in [
            (WireCueState::Running, running),
            (WireCueState::Stopping, Mark::Turning(look.text)),
        ] {
            told(&mut store, state(now));
            // What the show's run looks like is asked without the audition.
            assert_eq!(
                row_marks(&store, cue, &look, false),
                (Some(mark), Some(audition)),
                "{now:?}"
            );
        }
    }

    /// The Target column's width is worked out once per change of the show, not each frame: a
    /// width kept for the store's edit count is used as it is; one kept for an older count is
    /// worked out again.
    #[test]
    fn the_target_width_is_worked_out_once_per_change() {
        use crate::ui::tool_window::tests::drawn;
        let size = RowSize::Medium;
        let (_, win) = drawn(
            Vec::new(),
            |_| {},
            |ui, view| {
                let list = view.win.list;
                let kept = Fitted {
                    target: 999.0,
                    ..fitted(ui, view, size)
                };
                let mut with = |kept: Fitted| {
                    view.win.fitted.insert(list, kept);
                    fitted(ui, view, size).target
                };
                assert_eq!(with(kept), 999.0, "kept");
                let older = kept.edits.wrapping_sub(1);
                assert_eq!(
                    with(Fitted {
                        edits: older,
                        ..kept
                    }),
                    TARGET,
                    "worked out"
                );
                let large = RowSize::Large;
                assert_eq!(
                    with(Fitted {
                        size: large,
                        ..kept
                    }),
                    TARGET,
                    "another size"
                );
            },
        );
        assert_eq!(win.fitted.len(), 1);
    }

    fn ends(c: &Columns) -> Vec<f32> {
        let there = c.all().into_iter().filter(|s| s.1 > s.0);
        there.map(|s| s.1).collect()
    }

    #[test]
    fn a_1200_point_list_has_the_macs_columns() {
        let row = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 24.0));
        let c = Columns::new(row, RowSize::Medium, TARGET, MAC_LEAST, false);
        assert_eq!(
            ends(&c),
            [71.0, 120.0, 867.0, 912.0, 987.0, 1074.0, 1149.0, 1182.0]
        );
        // The name's cell, where a name is typed and drawn.
        let name = Columns::cell(c.name, row);
        assert_eq!((name.left(), name.right()), (121.5, 865.5));
        // Somebody else on the show: a column more at the end, its room taken from the name's.
        let c = Columns::new(row, RowSize::Medium, TARGET, MAC_LEAST, true);
        assert_eq!(
            ends(&c),
            [
                71.0, 120.0, 824.0, 869.0, 944.0, 1031.0, 1106.0, 1139.0, 1182.0
            ]
        );
    }

    #[test]
    fn a_narrow_list_shrinks_its_time_columns_before_its_name() {
        let least = MAC_LEAST;
        let row = Rect::from_min_size(Pos2::ZERO, vec2(620.0, 24.0));
        let c = Columns::new(row, RowSize::Medium, TARGET, least, false);
        let width = |s: (f32, f32)| s.1 - s.0 - BETWEEN;
        assert!(width(c.name) >= NAME_LEAST);
        for (span, least) in [c.pre, c.duration, c.post].into_iter().zip(least) {
            assert!(width(span) >= least, "{span:?}");
            assert!(width(span) <= DURATION, "{span:?}");
        }
        // Nothing runs past the list's right side.
        assert!(c.mode.1 <= row.right());
    }

    #[test]
    fn large_rows_widen_the_status_and_time_columns() {
        let row = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 34.0));
        let c = Columns::new(row, RowSize::Large, TARGET, MAC_LEAST, false);
        assert_eq!(c.status.1 - c.status.0, STATUS * 1.5 + BETWEEN);
        assert_eq!(c.duration.1 - c.duration.0, DURATION * 1.5 + BETWEEN);
    }

    #[test]
    fn a_box_inset_keeps_text_clear_of_the_deepest_box() {
        let part = |level| BoxPart {
            level,
            colour: Mode::Timeline,
            top: false,
            bottom: false,
            bottom_rank: 0,
            marked: false,
        };
        assert!(text_inset(&[]) < text_inset(&[part(0)]));
        assert_eq!(
            text_inset(&[part(0), part(2)]) - text_inset(&[part(0)]),
            2.0 * BOX_STEP
        );
    }

    #[test]
    fn only_a_missing_file_shows_the_target_as_gone() {
        let gone = WireProblem::MediaMissing {
            media: openlab_core::MediaRef::new("media/a.wav"),
        };
        assert!(file_missing(&[gone]));
        assert!(!file_missing(&[WireProblem::NoMedia]));
        assert!(!file_missing(&[]));
    }

    /// A cue that stays up until stopped reads zero at rest, as the Mac's list; a movie or
    /// sound not yet read reads nothing.
    #[test]
    fn a_still_text_or_timecode_cue_reads_zero_at_rest() {
        use openlab_core::{CueListId, NetworkPatchId, PatchId, Workspace, WorkspaceId};
        let id = uuid::Uuid::from_u128;
        let workspace = Workspace::new_empty(
            WorkspaceId(id(1)),
            CueListId(id(2)),
            PatchId(id(3)),
            NetworkPatchId(id(4)),
        );
        let made = |kind: &str| crate::cues::new_cue(kind, &workspace, None).unwrap();
        assert_eq!(resting_shown(&workspace, &made("text"), None), Some(0.0));
        let mut timecode = made("timecode");
        if let CueKind::Timecode { end_frame, .. } = &mut timecode.kind {
            *end_frame = None;
        }
        assert_eq!(resting_shown(&workspace, &timecode, None), Some(0.0));
        let video = made("video");
        assert_eq!(resting_shown(&workspace, &video, None), None);
        let read = |picture| CueMediaDuration {
            cue: video.id,
            file: None,
            trimmed: None,
            duration: None,
            channels: None,
            picture: Some(picture),
            audio_file: None,
            audio_tracks: Vec::new(),
            audio_track: None,
        };
        let still = read(ProbeReport::Still {
            format: openlab_core::video_probe::StillFormat::Png,
            width: 4,
            height: 4,
        });
        assert_eq!(resting_shown(&workspace, &video, Some(&still)), Some(0.0));
        assert_eq!(
            resting_shown(&workspace, &video, Some(&read(ProbeReport::Missing))),
            None
        );
        assert_eq!(resting_shown(&workspace, &made("audio"), None), None);
    }
}
