// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue list: one drawn row per cue, only those in view, so its cost does not grow with the
//! show.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Key, Painter, PointerButton, Pos2, Rect,
    Response, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{ProgressItem, TransportAction, WireCueState, WireProblem};
use openlab_core::{
    Command, ContinueMode, Cue, CueColor, CueId, CueKind, CueProperty, Position, RowSize,
};

use super::actions::Action;
use super::icons::{self, Icon};
use super::theme::{self, Look, mix};
use super::window::{Do, View};
use crate::cues::{self, Field};
use crate::rows::Row;
use crate::store::{Store, is_active};
use crate::{strings, times};

const HEADER: f32 = 22.0;
const INDENT: f32 = 16.0;

/// The columns' left and right edges.
struct Columns {
    status: (f32, f32),
    number: (f32, f32),
    name: (f32, f32),
    target: (f32, f32),
    pre: (f32, f32),
    duration: (f32, f32),
    post: (f32, f32),
    mode: (f32, f32),
}

impl Columns {
    fn new(rect: Rect) -> Self {
        let time = 78.0;
        let mode = (rect.right() - 34.0, rect.right());
        let post = (mode.0 - time, mode.0);
        let duration = (post.0 - time, post.0);
        let pre = (duration.0 - time, duration.0);
        let target = (pre.0 - 92.0, pre.0);
        let status = (rect.left(), rect.left() + 66.0);
        let number = (status.1, status.1 + 62.0);
        Self {
            status,
            number,
            name: (number.1, target.0.max(number.1 + 60.0)),
            target,
            pre,
            duration,
            post,
            mode,
        }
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

/// Where a column's cell is in a row.
pub fn column(row: Rect, field: Field) -> Rect {
    let (left, right) = Columns::new(row).of(field);
    Rect::from_x_y_ranges(left..=right, row.y_range())
}

fn row_height(size: RowSize) -> f32 {
    match size {
        RowSize::Small => 20.0,
        RowSize::Medium => 25.0,
        RowSize::Large => 34.0,
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let width = ui.available_width();
    let (header, _) = ui.allocate_exact_size(vec2(width, HEADER), Sense::hover());
    draw_header(ui, view, header);

    let size = view.doc.store.workspace().settings.cue_list_row_size;
    let height = row_height(size);
    let count = view.win.rows.all().len();
    let area = ui.available_rect_before_wrap();
    let mut scroll = ScrollArea::vertical()
        .id_salt(("cue-list", view.win.list.0))
        .auto_shrink(false);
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
        // In view with a row to spare each way, or the list moves the least that shows it.
        if top < offset + height {
            scroll = scroll.vertical_scroll_offset((top - height).max(0.0));
        } else if top + 2.0 * height > offset + room {
            scroll = scroll.vertical_scroll_offset(top + 2.0 * height - room);
        }
    }
    let mut drop_at: Option<Drop> = None;
    let shown = scroll.show_rows(ui, height, count, |ui, range| {
        for at in range {
            let Some(row) = view.win.rows.all().get(at).copied() else {
                break;
            };
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
            if let Some(found) = draw_row(ui, view, &row, at, rect, &response) {
                drop_at = Some(found);
            }
        }
        if count == 0 {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(strings::LIST_EMPTY).color(look.dim));
            });
        }
        // Below the last row: a click there selects nothing, a drop there goes to the end.
        let rest = ui.available_rect_before_wrap();
        if rest.height() > 1.0 {
            let response = ui.allocate_rect(rest, Sense::click());
            if response.clicked() {
                view.win.selection.clear();
            }
            if view.win.drag.is_some()
                && ui
                    .input(|i| i.pointer.latest_pos())
                    .is_some_and(|p| rest.contains(p))
            {
                drop_at = Some(Drop::Place {
                    to: cues::end_of(&view.doc.store, view.win.list),
                    line: Some((rest.left(), rest.top())),
                });
            }
        }
        scroll_while_dragging(ui, view, area);
    });
    view.win.scrolled = shown.state.unclamped_offset().y;
    drag(ui, view, area, drop_at);
    view.win.rows.update(&view.doc.store, view.win.list);
}

fn scroll_while_dragging(ui: &mut Ui, view: &View<'_>, area: Rect) {
    if view.win.drag.is_none() {
        return;
    }
    if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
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
    let Some(dragged) = view.win.drag.clone() else {
        return;
    };
    let (released, cancelled) = ui.input(|i| {
        (
            i.pointer.any_released(),
            !i.pointer.button_down(PointerButton::Primary) && !i.pointer.any_released(),
        )
    });
    if cancelled || view.doc.show_mode() {
        view.win.drag = None;
        return;
    }
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    if let Some(Drop::Place {
        line: Some((x, y)), ..
    }) = &drop
    {
        ui.painter_at(area).line_segment(
            [pos2(*x, *y), pos2(area.right(), *y)],
            Stroke::new(2.0, view.look.blue),
        );
    }
    if released {
        view.win.drag = None;
        match drop {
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

fn draw_header(ui: &mut Ui, view: &mut View<'_>, rect: Rect) {
    let look = view.look;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, look.bar);
    let columns = Columns::new(rect);
    let font = FontId::proportional(11.5);
    let y = rect.center().y;
    let text = |x: f32, align: Align2, s: &str| {
        painter.text(pos2(x, y), align, s, font.clone(), look.text);
    };
    text(columns.number.0 + 6.0, Align2::LEFT_CENTER, strings::NUMBER);
    text(columns.name.0 + 8.0, Align2::LEFT_CENTER, strings::NAME);
    text(columns.target.0 + 6.0, Align2::LEFT_CENTER, strings::TARGET);
    for (i, (column, name)) in [
        (columns.pre, strings::PRE_WAIT),
        (columns.duration, strings::DURATION),
        (columns.post, strings::POST_WAIT),
    ]
    .into_iter()
    .enumerate()
    {
        text(column.1 - 14.0, Align2::RIGHT_CENTER, name);
        let cell = Rect::from_x_y_ranges(column.0..=column.1, rect.y_range());
        let response = ui.interact(cell, ui.scope_id().with(("time-header", i)), Sense::click());
        let gone = view.win.elapsed.get(i).copied().unwrap_or(false);
        // A mark pointing the way the shown time goes.
        let mark = Rect::from_center_size(pos2(column.1 - 7.0, y), vec2(7.0, 7.0));
        let icon = if gone { Icon::Closed } else { Icon::Open };
        icons::draw(&painter, mark, icon, look.dim);
        if response.clicked()
            && let Some(shown) = view.win.elapsed.get_mut(i)
        {
            *shown = !*shown;
        }
        response.on_hover_text(if gone {
            strings::SHOW_LEFT
        } else {
            strings::SHOW_GONE
        });
    }
    let mode = Rect::from_center_size(
        pos2((columns.mode.0 + columns.mode.1) / 2.0, y),
        vec2(12.0, 12.0),
    );
    icons::draw(&painter, mode, Icon::Continue, look.dim);
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, look.line),
    );
}

/// Whether an output override holds back what the cue sends.
pub fn held_back(store: &Store, cue: &Cue) -> bool {
    let Some(status) = store.status.as_ref() else {
        return false;
    };
    match &cue.kind {
        CueKind::Network { .. } => status.network_output_disabled,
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
        WireCueState::Loaded => (Icon::Loaded, look.yellow),
        WireCueState::PreWaiting
        | WireCueState::Running
        | WireCueState::PostWaiting
        | WireCueState::Fading => (Icon::Running, look.green),
        WireCueState::Paused => (Icon::Paused, look.yellow),
        WireCueState::Stopping => (Icon::Stopping, look.text),
        WireCueState::Broken => (Icon::Broken, look.red),
    })
}

/// Why a cue is marked, in words.
pub fn state_detail(store: &Store, cue: CueId) -> Option<String> {
    let run = store.state(cue);
    if let Some(reason) = run.reason {
        return Some(strings::reason(reason, run.state).to_owned());
    }
    let problems = store.problems(cue);
    if !problems.is_empty() {
        let words: Vec<String> = problems
            .iter()
            .map(|p| strings::problem(p, &|id| label_of(store, id)))
            .collect();
        return Some(words.join("\n"));
    }
    store
        .has_broken_child(cue)
        .then(|| strings::BROKEN_INSIDE.to_owned())
}

fn label_of(store: &Store, id: CueId) -> String {
    store
        .cue(id)
        .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
}

/// The time a Duration cell shows, and how much of the cue is gone.
fn duration_shown(view: &View<'_>, cue: &Cue) -> (Option<f64>, Option<f32>) {
    let store = &view.doc.store;
    let resting = cues::duration(cue, store.durations.get(&cue.id));
    let gone = view.win.elapsed[1];
    let state = store.state(cue.id).state;
    let part = |a: f64, b: f64| {
        #[allow(clippy::cast_possible_truncation)]
        (b > 0.0).then(|| (a / b).clamp(0.0, 1.0) as f32)
    };
    let Some(p) = store.progress.get(&cue.id) else {
        let still = matches!(cue.kind, CueKind::Text { .. } | CueKind::Video { .. })
            && !store.durations.is_empty();
        return (resting.or(still.then_some(0.0)), None);
    };
    if state == WireCueState::Loaded {
        // Loaded to a time, it stands there.
        return match resting {
            Some(length) if p.elapsed > 0.0 => (
                Some(if gone {
                    p.elapsed
                } else {
                    (length - p.elapsed).max(0.0)
                }),
                part(p.elapsed, length),
            ),
            _ => (resting, None),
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

/// How far into its slice an endless Audio cue is, and the slice's length.
pub fn loop_pass(store: &Store, cue: &Cue, p: &ProgressItem) -> Option<(f64, f64)> {
    let position = p.position?;
    let CueKind::Audio {
        start_time,
        end_time,
        slices,
        ..
    } = &cue.kind
    else {
        return None;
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
    // Seconds as they pass: the file's over the rate it plays at.
    let rate = store.play_rate(cue.id);
    (to > from).then(|| {
        (
            (position - from).clamp(0.0, to - from) / rate,
            (to - from) / rate,
        )
    })
}

#[allow(clippy::too_many_lines)]
fn draw_row(
    ui: &mut Ui,
    view: &mut View<'_>,
    row: &Row,
    at: usize,
    rect: Rect,
    response: &Response,
) -> Option<Drop> {
    let doc = view.doc;
    let store = &doc.store;
    let look = view.look;
    let cue = store.cue(row.cue)?;
    let columns = Columns::new(rect);
    let selected = view.win.selection.contains(cue.id);
    let run = store.state(cue.id);
    let playhead = store.playhead(view.win.list) == Some(cue.id);
    let name = cues::name(store, cue);

    let title = cues::title(store, cue);
    let held_back = held_back(store, cue);
    let said = strings::row(&title, run.state, playhead, held_back);
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, said.as_str()));

    // Background: the cue's colour over the stripe, the selection over both.
    let stripe = if at.is_multiple_of(2) {
        look.row
    } else {
        look.row_alt
    };
    let colour = if store.played.contains(&cue.id) && cue.second_color != CueColor::None {
        cue.second_color
    } else {
        cue.color
    };
    let tint = theme::cue_colour(colour);
    let painter = ui.painter_at(rect);
    let back = match tint {
        Some(tint) => mix(stripe, tint, if look.dark { 0.42 } else { 0.5 }),
        None => stripe,
    };
    let back = if view.win.find.found(cue.id) {
        mix(back, look.yellow, 0.35)
    } else {
        back
    };
    painter.rect_filled(rect, 0.0, if selected { look.selection } else { back });
    if selected && let Some(tint) = tint {
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(5.0, rect.height())),
            0.0,
            tint,
        );
    }
    let text = if selected {
        look.on_selection
    } else {
        look.text
    };
    let text = if cue.armed {
        text
    } else {
        text.gamma_multiply(0.5)
    };
    let dim = if selected {
        look.on_selection.gamma_multiply(0.7)
    } else {
        look.dim
    };
    if !cue.armed {
        stripes(
            &painter,
            rect,
            dim.gamma_multiply(0.35),
            cue.skipped(cue.armed),
        );
    }

    let y = rect.center().y;
    let side = (rect.height() * 0.6).min(17.0);
    let icon_at = |x: f32| Rect::from_center_size(pos2(x, y), vec2(side, side));

    if playhead {
        let h = (rect.height() * 0.38).min(9.0);
        let points = vec![
            pos2(rect.left(), y - h),
            pos2(rect.left() + h * 1.1, y),
            pos2(rect.left(), y + h),
        ];
        let white = if selected {
            look.on_selection
        } else {
            look.text
        };
        painter.add(egui::Shape::convex_polygon(points, white, Stroke::NONE));
    }
    let mark_at = icon_at(columns.status.0 + 22.0);
    if let Some((icon, colour)) = state_mark(run.state, &look) {
        let colour = if selected && run.state == WireCueState::Broken {
            look.on_selection
        } else {
            colour
        };
        icons::draw(&painter, mark_at, icon, colour);
    } else if store.previewing.contains(&cue.id) {
        icons::draw(&painter, mark_at, Icon::Preview, look.blue);
    } else if store.has_broken_child(cue.id) {
        icons::draw(&painter, mark_at, Icon::Warning, look.yellow);
    } else if cue.flagged {
        icons::draw(&painter, mark_at, Icon::Flag, look.orange);
    }
    icons::draw(
        &painter,
        icon_at(columns.status.0 + 48.0),
        Icon::Kind(cue.kind.type_name()),
        text,
    );
    if cue.flagged && run.state != WireCueState::Idle {
        // The state has the flag's place: the flag goes small on the type's corner.
        let small = Rect::from_center_size(
            pos2(columns.status.0 + 59.0, rect.top() + 6.0),
            vec2(8.0, 8.0),
        );
        icons::draw(&painter, small, Icon::Flag, look.orange);
    }

    if held_back {
        // A red dot on the corner of the type's icon: the cue runs and sends nothing.
        painter.circle_filled(
            pos2(columns.status.0 + 59.0, rect.bottom() - 6.0),
            3.5,
            look.red,
        );
    }

    let big = FontId::proportional(13.5);
    let cell = |column: (f32, f32)| {
        Rect::from_x_y_ranges((column.0 + 4.0)..=(column.1 - 4.0), rect.y_range())
    };
    let put = |column: (f32, f32), left: f32, s: &str, colour: Color32| {
        let cell = cell(column);
        clipped(&painter, cell, left, s, &big, colour);
    };
    put(
        columns.number,
        2.0,
        cue.number.as_deref().unwrap_or(""),
        text,
    );

    let indent = f32::from(row.depth) * INDENT;
    let mut x = columns.name.0 + 4.0;
    for level in 0..row.depth {
        let gx = x + f32::from(level) * INDENT + 5.0;
        painter.vline(gx, rect.y_range(), Stroke::new(1.0, look.line));
    }
    x += indent;
    let disclosure = Rect::from_center_size(pos2(x + 7.0, y), vec2(11.0, 11.0));
    if row.is_group {
        let icon = if row.open { Icon::Open } else { Icon::Closed };
        icons::draw(&painter, disclosure, icon, text);
    }
    let inset = indent + if row.is_group { 16.0 } else { 2.0 };
    put(columns.name, inset, &name, text);

    draw_target(&painter, view, cue, cell(columns.target), text, dim);

    // The times: one that counts is in the text's colour, one that is nothing is dim.
    let time_font = FontId::proportional(13.0);
    let time = |column: (f32, f32), seconds: f64, bright: bool| {
        painter.text(
            pos2(column.1 - 14.0, y),
            Align2::RIGHT_CENTER,
            times::running(seconds),
            time_font.clone(),
            if bright { text } else { dim },
        );
    };
    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    let count = |w: openlab_core::protocol::WaitProgress, gone: bool| {
        if gone { w.elapsed } else { w.remaining }
    };
    let wait_bar = |column: (f32, f32), elapsed: f64, remaining: f64| {
        #[allow(clippy::cast_possible_truncation)]
        let part = (elapsed / (elapsed + remaining).max(1e-9)).clamp(0.0, 1.0) as f32;
        progress(&painter, column, rect, part, look.green);
    };
    match waits.pre {
        Some(w) => {
            wait_bar(columns.pre, w.elapsed, w.remaining);
            time(columns.pre, count(w, view.win.elapsed[0]), true);
        }
        None => time(columns.pre, cue.pre_wait, cue.pre_wait > 0.0),
    }
    match waits.post {
        Some(w) => {
            wait_bar(columns.post, w.elapsed, w.remaining);
            time(columns.post, count(w, view.win.elapsed[2]), true);
        }
        None => {
            let wait = cues::post_wait(store, cue);
            let own = cue.continue_mode != ContinueMode::AutoFollow;
            time(columns.post, wait, own && wait > 0.0);
        }
    }
    let (shown, part) = duration_shown(view, cue);
    if let Some(part) = part {
        let colour = match run.state {
            WireCueState::Paused | WireCueState::Loaded => look.yellow,
            _ => look.green,
        };
        progress(&painter, columns.duration, rect, part, colour);
    }
    if let Some(seconds) = shown {
        time(columns.duration, seconds, seconds > 0.0);
    }
    let mode = match cue.continue_mode {
        ContinueMode::DoNotContinue => None,
        ContinueMode::AutoContinue => Some(Icon::Continue),
        ContinueMode::AutoFollow => Some(Icon::Follow),
    };
    if let Some(icon) = mode {
        icons::draw(
            &painter,
            icon_at((columns.mode.0 + columns.mode.1) / 2.0),
            icon,
            text,
        );
    }

    if let Some(p) = response.hover_pos()
        && p.x < columns.status.1
        && view.win.drag.is_none()
        && let Some(detail) =
            state_detail(store, cue.id).or(held_back.then(|| strings::HELD_BACK.to_owned()))
    {
        response.clone().on_hover_text_at_pointer(detail);
    }

    edit_cell(ui, view, cue, &columns, rect);
    press(ui, view, cue, row, &columns, disclosure, response);
    drop_on(ui, view, cue, row, rect, &columns)
}

fn draw_target(
    painter: &Painter,
    view: &View<'_>,
    cue: &Cue,
    cell: Rect,
    text: Color32,
    dim: Color32,
) {
    let store = &view.doc.store;
    let look = &view.look;
    if cue.kind.has_media() {
        let missing = store
            .problems(cue.id)
            .iter()
            .any(|p| matches!(p, WireProblem::MediaMissing { .. } | WireProblem::NoMedia));
        let at = Rect::from_center_size(cell.center(), vec2(14.0, 14.0));
        if store.copying.cues.contains(&cue.id) {
            icons::draw(painter, at, Icon::Stopping, text);
        } else if missing {
            icons::draw(painter, at, Icon::FileMissing, look.yellow);
        } else {
            icons::draw(painter, at, Icon::File, dim);
        }
        return;
    }
    if !cue.kind.has_target() {
        return;
    }
    let font = FontId::proportional(13.0);
    let shown = if cue.kind.target_type().is_cue() {
        cue.kind
            .cue_target()
            .and_then(|id| store.cue(id))
            .map(|target| match target.number.as_deref() {
                Some(number) if !number.is_empty() => number.to_owned(),
                _ => cues::label(store, target).into_owned(),
            })
    } else {
        cue.kind.target_patch().and_then(|id| {
            let patches = &store.workspace().patches;
            patches.iter().find(|p| p.id == id).map(|p| p.name.clone())
        })
    };
    match shown {
        Some(shown) => clipped(painter, cell, 2.0, &shown, &font, text),
        None => clipped(painter, cell, 2.0, strings::NO_TARGET, &font, look.yellow),
    }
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

fn progress(painter: &Painter, column: (f32, f32), row: Rect, part: f32, colour: Color32) {
    let cell = Rect::from_x_y_ranges(
        (column.0 + 3.0)..=(column.1 - 6.0),
        (row.top() + 2.0)..=(row.bottom() - 2.0),
    );
    painter.rect_stroke(
        cell,
        2.0,
        Stroke::new(1.0, colour.gamma_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
    let done = Rect::from_min_size(cell.min, vec2(cell.width() * part, cell.height()));
    painter.rect_filled(done, 2.0, colour.gamma_multiply(0.45));
}

/// A disarmed cue's row: slanted lines, closer together for one that is skipped as well.
fn stripes(painter: &Painter, rect: Rect, colour: Color32, skipped: bool) {
    let step = if skipped { 7.0 } else { 14.0 };
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        painter.line_segment(
            [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
            Stroke::new(1.0, colour),
        );
        x += step;
    }
}

fn edit_cell(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, columns: &Columns, row: Rect) {
    let Some(mut editing) = view.win.editing.take_if(|e| e.cue == cue.id) else {
        return;
    };
    let column = columns.of(editing.field);
    let rect = Rect::from_x_y_ranges(
        (column.0 + 1.0)..=(column.1 - 2.0),
        (row.top() + 1.0)..=(row.bottom() - 1.0),
    );
    let id = Id::unique(("cell-edit", cue.id.0, editing.field));
    let edit = TextEdit::singleline(&mut editing.text)
        .id(id)
        .font(FontId::proportional(13.0))
        .margin(vec2(4.0, (rect.height() - 17.0).max(0.0) / 2.0))
        .desired_width(rect.width());
    let response = ui.put(rect, edit);
    response
        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, strings::field(editing.field)));
    if editing.new {
        editing.new = false;
        response.request_focus();
        // All of it, so that typing replaces it.
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let end = egui::text::CCursor::new(editing.text.chars().count());
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                end,
            )));
        TextEdit::store_state(ui.ctx(), id, state);
        view.win.editing = Some(editing);
    } else if response.lost_focus() {
        if !ui.input(|i| i.key_pressed(Key::Escape)) {
            view.commit(editing.cue, editing.field, &editing.text);
        }
    } else {
        view.win.editing = Some(editing);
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
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let modifiers = ui.input(|i| i.modifiers);
    let editable = !view.doc.show_mode();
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
    if editable
        && pointer.is_some_and(|p| p.x >= columns.mode.0)
        && response.clicked()
        && !modifiers.any()
    {
        view.act(Action::CycleContinue);
    }
    response.context_menu(|ui| row_menu(ui, view, editable));
}

use super::window::Window;

fn row_menu(ui: &mut Ui, view: &mut View<'_>, editable: bool) {
    for action in [
        Action::StartSelected,
        Action::PreviewSelected,
        Action::PauseResumeSelected,
        Action::PanicSelected,
        Action::StopSelected,
        Action::LoadSelected,
        Action::ResetSelected,
    ] {
        if ui.button(strings::action(action)).clicked() {
            view.act(action);
            ui.close();
        }
    }
    ui.separator();
    for action in [Action::Cut, Action::Copy, Action::Paste, Action::Delete] {
        let on = editable || action == Action::Copy;
        let button = egui::Button::new(strings::action(action));
        if ui.add_enabled(on, button).clicked() {
            view.act(action);
            ui.close();
        }
    }
    ui.separator();
    ui.add_enabled_ui(editable, |ui| {
        ui.menu_button(strings::EDIT_CUES, |ui| edit_menu(ui, view));
    });
}

/// What is set on every selected cue at once.
fn edit_menu(ui: &mut Ui, view: &mut View<'_>) {
    let ids = view.win.selected(view.doc);
    let chosen: Vec<&Cue> = ids
        .iter()
        .filter_map(|id| view.doc.store.cue(*id))
        .collect();
    let mut set = None;
    for mode in [
        ContinueMode::DoNotContinue,
        ContinueMode::AutoContinue,
        ContinueMode::AutoFollow,
    ] {
        let on = chosen.iter().all(|c| c.continue_mode == mode);
        if ui.radio(on, strings::continue_mode(mode)).clicked() {
            set = Some(CueProperty::ContinueMode { value: mode });
        }
    }
    ui.separator();
    let mut flagged = chosen.iter().all(|c| c.flagged);
    if ui.checkbox(&mut flagged, strings::FLAGGED).clicked() {
        set = Some(CueProperty::Flagged { value: flagged });
    }
    let mut armed = chosen.iter().all(|c| c.armed);
    if ui.checkbox(&mut armed, strings::ARMED).clicked() {
        set = Some(CueProperty::Armed { value: armed });
    }
    ui.separator();
    ui.menu_button(strings::COLOUR, |ui| {
        for colour in CueColor::ALL {
            let on = chosen.iter().all(|c| c.color == colour);
            if ui.radio(on, strings::colour(colour)).clicked() {
                set = Some(CueProperty::Color { value: colour });
            }
        }
    });
    if let Some(command) = set.and_then(|property| cues::set_all(&ids, property)) {
        view.edit(command);
        ui.close();
    }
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
    let dragged = view.win.drag.as_ref()?;
    let p: Pos2 = ui.input(|i| i.pointer.latest_pos())?;
    if !rect.contains(p) {
        return None;
    }
    let store = &view.doc.store;
    let outline = || {
        ui.painter_at(rect).rect_stroke(
            rect.shrink(1.0),
            2.0,
            Stroke::new(2.0, view.look.blue),
            egui::StrokeKind::Inside,
        );
    };
    if p.x >= columns.target.0 && p.x < columns.target.1 && !dragged.contains(&cue.id) {
        let command = target_drop(store, dragged, cue)?;
        outline();
        return Some(Drop::Target(Box::new(command)));
    }
    let part = (p.y - rect.top()) / rect.height();
    let at = cues::place(store, cue.id)?;
    let x = columns.name.0 + f32::from(row.depth) * INDENT;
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
    if !cues::can_move(store, dragged, to.parent) {
        return None;
    }
    if line.is_none() {
        outline();
    }
    Some(drop)
}

/// Cues dropped on a cue's Target cell: one that can be its target becomes it, else they take it
/// as theirs.
fn target_drop(store: &Store, dragged: &[CueId], onto: &Cue) -> Option<Command> {
    if let [only] = dragged
        && let Some(target) = store.cue(*only)
        && cues::target_problem(onto, target).is_none()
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
            .is_some_and(|c| cues::target_problem(c, onto).is_none())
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
