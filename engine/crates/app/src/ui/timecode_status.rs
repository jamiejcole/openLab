// SPDX-License-Identifier: GPL-3.0-or-later

//! The Timecode Status window (TRG-04; QLab 5 manual p. 167), one for the app, as the macOS
//! app's: Incoming lists every cue list of every open workspace that follows timecode, with its
//! state mark (running; freewheeling as a disc coloured by what happens at its end, emptying as
//! the time runs out; waiting; a problem), its source and the code it reads; Outgoing lists the
//! running Timecode cues and the code each sends. Each section's Show opens a large monitor of
//! its stream that started last. Float keeps the window over the others. Neither window keeps
//! the keys from the workspace: on the Mac they never become key, so a key pressed with one in
//! front does what it would do in the workspace's window last in front, as that workspace is now
//! (under its sheet, setting a hotkey, typing); Esc is the panic, as in every window.

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, Context, FontId, Mesh, Pos2, Rect, Sense, Stroke, Ui, ViewportCommand,
    WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::TimecodeInputState;
use openlab_core::{CueId, TimecodeStop};

use super::controls::{self as ctl, Size};
use super::keys::Press;
use super::theme::Look;
use super::tool_window::{self, Doing, Frames, Front, Tool, Which};
use super::window::{Do, View};
use crate::client::{Doc, DocKey};
use crate::strings::timecode as words;
use crate::timecode::{Incoming, Outgoing};

/// The owner the windows are drawn for: the app, not one of its workspaces.
pub const OWNER: u64 = u64::MAX - 1;

/// The rows of every open workspace, in window order, each with its workspace's key.
#[derive(Clone, Debug, Default)]
pub struct Rows {
    pub incoming: Vec<(DocKey, Incoming)>,
    pub outgoing: Vec<(DocKey, Outgoing)>,
}

/// Which section the monitor shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Incoming,
    Outgoing,
}

/// The window and its monitor: one for the app, drawn with the first workspace window.
#[derive(Default)]
pub struct Shared {
    pub open: bool,
    /// Kept over the other windows.
    pub float: bool,
    /// What the window's level was last set to.
    floated: bool,
    /// Where the window floats on the screen, in pixels: what is under it takes no drop.
    pub float_rect: Option<Rect>,
    /// The monitor, while it is open, and the section it shows.
    pub monitor: Option<Section>,
    frames: Frames,
    front: bool,
    /// The workspace keys pressed in either window this frame, for the workspace last in front.
    pub keys: Vec<Press>,
    /// Either window is in front: a hotkey held there is let go when its key comes up there.
    pub has_keys: bool,
    /// When each Timecode cue now sending was first seen sending, in the order the lists'
    /// streams share, so the monitor shows the one that started last.
    outgoing_since: HashMap<(DocKey, CueId), u64>,
}

impl Shared {
    /// Window > Timecode Status: it opens, or comes to the front if it is open.
    pub(super) fn open(&mut self, ctx: &Context) {
        self.open = true;
        self.front = true;
        ctx.request_repaint();
    }

    /// Whether anything shows the rows now.
    pub fn live(&self) -> bool {
        self.open || self.monitor.is_some()
    }

    /// The outgoing rows' orders, updated for the cues sending now.
    fn outgoing_order(&mut self, rows: &Rows) -> HashMap<(DocKey, CueId), u64> {
        self.outgoing_since
            .retain(|k, _| rows.outgoing.iter().any(|(d, o)| (*d, o.cue) == *k));
        for (doc, row) in &rows.outgoing {
            self.outgoing_since
                .entry((*doc, row.cue))
                .or_insert_with(crate::store::next_timecode_order);
        }
        self.outgoing_since.clone()
    }

    /// What the monitor shows: its section's stream that started last (the first listed while
    /// none runs).
    pub fn monitor_text(&mut self, rows: &Rows) -> (String, String) {
        let none = || (String::new(), words::NO_FRAME.to_owned());
        match self.monitor {
            Some(Section::Outgoing) => {
                let order = self.outgoing_order(rows);
                rows.outgoing
                    .iter()
                    .enumerate()
                    .max_by_key(|(i, (d, o))| {
                        (
                            order.get(&(*d, o.cue)).copied().unwrap_or(0),
                            usize::MAX - i,
                        )
                    })
                    .map_or_else(none, |(_, (_, o))| (o.title.clone(), o.code.clone()))
            }
            _ => rows
                .incoming
                .iter()
                .enumerate()
                .max_by_key(|(i, (_, r))| (r.order, usize::MAX - i))
                .map_or_else(none, |(_, (_, r))| (r.title.clone(), r.code.clone())),
        }
    }
}

/// The window's measures, as the Mac's: the sections' heads, the tables' rows and columns.
const HEAD: f32 = 44.0;
const ROW: f32 = 34.0;
const MARK: f32 = 34.0;
/// The mark's column, the mark inset in it, and the name column of each table, as the Mac's.
const MARK_COLUMN: f32 = 42.0;
const MARK_INSET: f32 = 8.0;
const LIST_COLUMN: f32 = 260.0;
const CUE_COLUMN: f32 = 280.0;
/// A cell's words start this far into its column.
const CELL_INSET: f32 = 4.0;
const MARK_SIDE: f32 = 14.0;
const FLOAT_STRIP: f32 = 24.0;
/// AppKit's `systemGray`.
const SYSTEM_GREY: Color32 = Color32::from_rgb(142, 142, 147);

/// The workspace's keys pressed in this window, when it is a window of its own and in front:
/// taken as the workspace's window that has the keys takes them while the workspace is doing
/// what it is (a question, a sheet, a hotkey being set, a field being typed in), so they act
/// there as if pressed in it, and not at all where that window takes none.
fn take_keys(ui: &Ui, keys_for: Option<KeysFor<'_>>, taken: &mut Vec<Press>, has_keys: &mut bool) {
    let Some((doc, front, doing)) = keys_for else {
        return;
    };
    if ui.ctx().embed_viewports() || !ui.input(|i| i.viewport().focused).unwrap_or(false) {
        return;
    }
    *has_keys |= front.place(doing).is_some();
    taken.extend(tool_window::keys_as(ui.ctx(), doc, front, doing));
}

/// The workspace whose window has the keys, that window and what the workspace is doing.
pub(super) type KeysFor<'a> = (&'a Doc, Front, Doing);

/// Draws the window and its monitor; `keys_for` is the window last in front, whose keys a
/// press in either window gives (`Shared::keys`).
pub(super) fn window(
    ctx: &Context,
    view: &mut View<'_>,
    shared: &mut Shared,
    rows: &Rows,
    keys_for: Option<KeysFor<'_>>,
) {
    shared.keys.clear();
    shared.has_keys = false;
    let mut taken = Vec::new();
    let mut has_keys = false;
    if shared.live() {
        // Freewheel discs count down and codes run: drawn again while it shows.
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if shared.open {
        let which = Which::of(Tool::TimecodeStatus);
        let mut open = true;
        let mut float = shared.float;
        let mut show = None;
        let mut floats = None;
        let shown = tool_window::show_in(
            ctx,
            &mut shared.frames,
            OWNER,
            which,
            which.tool.spec(),
            words::WINDOW,
            view.win.below_go,
            &mut open,
            |ui| {
                take_keys(ui, keys_for, &mut taken, &mut has_keys);
                floats = super::carry::screen_rect(ui.ctx())
                    .filter(|_| float && !ui.ctx().embed_viewports());
                let whole = super::settings::inside(ui);
                show = contents(ui, view, whole, rows, &mut float);
                // The level is the system's: asked for again when the box changes.
                if !ui.ctx().embed_viewports() && float != shared.floated {
                    let level = if float {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    };
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::WindowLevel(level));
                }
            },
        );
        if shown.inner.is_some() {
            shared.floated = float;
        }
        shared.float = float;
        if let Some(section) = show {
            shared.monitor = Some(section);
            super::settings::to_front(ctx, OWNER, Which::of(Tool::TimecodeMonitor));
        }
        for _ in 0..shown.escapes {
            view.out.push(Do::Act(super::actions::Action::Panic));
        }
        shared.open = open;
        shared.float_rect = floats.filter(|_| open);
        if std::mem::take(&mut shared.front) {
            super::settings::to_front(ctx, OWNER, which);
        }
    }
    if shared.monitor.is_some() {
        let (title, code) = shared.monitor_text(rows);
        let which = Which::of(Tool::TimecodeMonitor);
        let mut open = true;
        let shown = tool_window::show_in(
            ctx,
            &mut shared.frames,
            OWNER,
            which,
            which.tool.spec(),
            words::MONITOR,
            view.win.below_go,
            &mut open,
            |ui| {
                take_keys(ui, keys_for, &mut taken, &mut has_keys);
                let whole = super::settings::inside(ui);
                monitor(ui, whole, &title, &code);
            },
        );
        for _ in 0..shown.escapes {
            view.out.push(Do::Act(super::actions::Action::Panic));
        }
        if !open {
            shared.monitor = None;
        }
    }
    shared.keys = taken;
    shared.has_keys = has_keys;
}

/// The two sections, one over the other with a line between; the section whose Show was clicked.
fn contents(
    ui: &mut Ui,
    view: &View<'_>,
    whole: Rect,
    rows: &Rows,
    float: &mut bool,
) -> Option<Section> {
    let look = view.look;
    ui.painter().rect_filled(whole, 0.0, look.window);
    // Float: the Mac has it in the title bar, which here is the system's.
    let strip = Rect::from_min_size(whole.min, vec2(whole.width(), FLOAT_STRIP));
    let mut part = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(strip.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let tick = if *float {
        ctl::Tick::On
    } else {
        ctl::Tick::Off
    };
    if ctl::check(&mut part, tick, words::FLOAT, Size::Small).clicked() {
        *float = !*float;
    }
    let body = Rect::from_min_max(pos2(whole.left(), strip.bottom()), whole.max);
    let half = (body.height() / 2.0).round();
    let top = Rect::from_min_size(body.min, vec2(body.width(), half));
    let bottom = Rect::from_min_max(pos2(body.left(), top.bottom() + 1.0), body.max);
    ctl::divider(
        ui.painter(),
        pos2(body.left(), top.bottom() + 0.5),
        pos2(body.right(), top.bottom() + 0.5),
        &look,
    );
    let mut picked = None;
    let incoming: Vec<Line<'_>> = rows.incoming.iter().map(|(_, r)| Line::In(r)).collect();
    let outgoing: Vec<Line<'_>> = rows.outgoing.iter().map(|(_, r)| Line::Out(r)).collect();
    if section(
        ui,
        &look,
        top,
        words::INCOMING,
        (words::COLUMN_LIST, LIST_COLUMN),
        &incoming,
        words::SHOW_INCOMING,
    ) {
        picked = Some(Section::Incoming);
    }
    if section(
        ui,
        &look,
        bottom,
        words::OUTGOING,
        (words::COLUMN_CUE, CUE_COLUMN),
        &outgoing,
        words::SHOW_OUTGOING,
    ) {
        picked = Some(Section::Outgoing);
    }
    picked
}

/// One row of a section.
#[derive(Clone, Copy)]
enum Line<'a> {
    In(&'a Incoming),
    Out(&'a Outgoing),
}

/// A section: its title and Show, the table's head, then its rows over bands that run to its
/// foot. Whether Show was clicked.
fn section(
    ui: &mut Ui,
    look: &Look,
    rect: Rect,
    title: &str,
    (column, name_width): (&str, f32),
    lines: &[Line<'_>],
    show_name: &str,
) -> bool {
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), HEAD));
    let painter = ui.painter_at(rect);
    let title_font = FontId::proportional(17.0);
    painter.text(
        pos2(head.left() + 10.0, head.center().y + 2.0),
        Align2::LEFT_CENTER,
        title,
        title_font,
        look.label,
    );
    let mut button = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(head.shrink2(vec2(10.0, 8.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let any = !lines.is_empty();
    let response = button
        .add_enabled_ui(any, |ui| {
            ctl::Button::new(words::SHOW)
                .bezel(ctl::Bezel::RoundRect)
                .show(ui)
                .on_hover_text(show_name)
        })
        .inner;
    // Each section's button has a name of its own: both read the same.
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, any, show_name));
    let clicked = response.clicked();
    // The table: its header, then the rows, banded to the section's foot.
    let table = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.max);
    let header = Rect::from_min_size(table.min, vec2(table.width(), ctl::HEADER_HEIGHT));
    let lead = ctl::TABLE_LEAD + MARK_COLUMN + name_width + 2.0 * ctl::CELL_SPACING;
    let code = (table.width() - lead).max(60.0);
    let columns = ctl::table_columns(table.left(), &[MARK_COLUMN, name_width, code]);
    let painter = ui.painter_at(table);
    for (i, (name, col)) in ["", column, words::COLUMN_CODE]
        .iter()
        .zip(&columns)
        .enumerate()
    {
        ctl::header_cell(&painter, header.top(), *col, name, look, i == 2);
    }
    painter.line_segment(
        [
            pos2(table.left(), header.bottom() - 0.5),
            pos2(table.right(), header.bottom() - 0.5),
        ],
        Stroke::new(1.0, look.line),
    );
    let mut y = header.bottom();
    let mut at = 0usize;
    while y < table.bottom() {
        let band = Rect::from_min_size(pos2(table.left(), y), vec2(table.width(), ROW));
        painter.rect_filled(band, 0.0, ctl::row_fill(look, at, false, true));
        if let Some(line) = lines.get(at) {
            row(ui, look, band, &columns, *line);
        }
        y += ROW;
        at += 1;
    }
    clicked
}

/// A row: its mark, its two-line name and source, its code over its state.
fn row(ui: &mut Ui, look: &Look, band: Rect, columns: &[(f32, f32)], line: Line<'_>) {
    let [mark_col, name_col, code_col] = columns else {
        return;
    };
    let mark = Rect::from_center_size(
        pos2(mark_col.0 + MARK_INSET + MARK / 2.0, band.center().y),
        vec2(MARK_SIDE, MARK_SIDE),
    );
    let name_room = name_col.1 - name_col.0 - CELL_INSET;
    let fitted;
    let (kind, top, under, code, detail, warn) = match line {
        Line::In(r) => (
            mark_kind(r),
            {
                fitted = name_first(ui, &r.title, &r.name, name_room);
                fitted.as_str()
            },
            r.source.as_str(),
            r.code.as_str(),
            r.detail.as_str(),
            r.mismatch || r.problem,
        ),
        Line::Out(r) => (
            Mark::Running,
            r.title.as_str(),
            r.workspace.as_str(),
            r.code.as_str(),
            "",
            false,
        ),
    };
    draw_mark(ui, look, mark, kind);
    let response = ui.interact(
        mark,
        ui.scope_id()
            .with(("timecode mark", top, band.top() as i32)),
        Sense::hover(),
    );
    let said = mark_words(kind);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, said));
    two_lines(ui, look, band, *name_col, top, under, look.label_dim);
    let second = if warn { look.caution } else { look.label_dim };
    two_lines(
        ui,
        look,
        band,
        (code_col.0, band.right() - 4.0),
        code,
        detail,
        second,
    );
}

/// A list's title (`name` and its workspace) fitted to `room`: a long name is cut first, so the
/// workspace stays readable; a workspace too long for that is cut at the tail as any title is.
fn name_first(ui: &Ui, title: &str, name: &str, room: f32) -> String {
    let fits = |text: &str| ctl::text_width(ui, text, Size::Regular) <= room;
    let Some(tail) = title.strip_prefix(name).filter(|t| !t.is_empty()) else {
        return title.to_owned();
    };
    if fits(title) {
        return title.to_owned();
    }
    let chars: Vec<char> = name.chars().collect();
    let cut = |n: usize| {
        let head: String = chars.iter().take(n).collect();
        format!("{head}\u{2026}{tail}")
    };
    if !fits(&cut(0)) {
        return title.to_owned();
    }
    // The most of the name that fits before the ellipsis and the workspace.
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&cut(mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// A table cell of one line over a second, smaller and fainter one, each cut to the column.
fn two_lines(
    ui: &mut Ui,
    look: &Look,
    band: Rect,
    (left, right): (f32, f32),
    first: &str,
    second: &str,
    second_colour: Color32,
) {
    let left = left + CELL_INSET;
    let room = (right - left).max(0.0);
    let top = ctl::truncated(ui, first, Size::Regular, room, look.text);
    let under = ctl::truncated(ui, second, Size::Small, room, second_colour);
    let height = top.size().y + under.size().y;
    let y = band.center().y - height / 2.0;
    let rect = Rect::from_min_size(pos2(left, y), vec2(room, height));
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with(("timecode cell", first, left as i32, band.top() as i32)),
        Sense::hover(),
    );
    let said = if second.is_empty() {
        first.to_owned()
    } else {
        format!("{first}, {second}")
    };
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &said));
    let painter = ui.painter();
    painter.galley(pos2(left, y).round(), top.clone(), look.text);
    painter.galley(pos2(left, y + top.size().y).round(), under, second_colour);
}

/// What a row's mark shows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Running,
    Waiting,
    Problem,
    /// The share of the freewheel time left, and what happens at its end.
    Freewheel(f64, TimecodeStop),
}

fn mark_kind(r: &Incoming) -> Mark {
    if r.problem {
        return Mark::Problem;
    }
    match r.state {
        Some(TimecodeInputState::Running) => Mark::Running,
        Some(TimecodeInputState::Freewheel) => {
            Mark::Freewheel(r.freewheel_left.unwrap_or(1.0), r.on_stop)
        }
        _ => Mark::Waiting,
    }
}

fn mark_words(mark: Mark) -> &'static str {
    match mark {
        Mark::Running => words::MARK_RUNNING,
        Mark::Waiting => words::MARK_WAITING,
        Mark::Problem => words::MARK_PROBLEM,
        Mark::Freewheel(_, stop) => words::mark_freewheel(stop),
    }
}

/// The colour a freewheel disc is drawn in: what happens to the cues when the time runs out.
fn disc_colour(look: &Look, stop: TimecodeStop) -> Color32 {
    match stop {
        TimecodeStop::Stop => look.red,
        TimecodeStop::Pause => look.yellow,
        TimecodeStop::Nothing => SYSTEM_GREY,
    }
}

fn draw_mark(ui: &Ui, look: &Look, rect: Rect, mark: Mark) {
    let painter = ui.painter();
    let c = rect.center();
    let r = rect.width() / 2.0;
    match mark {
        Mark::Running => {
            painter.circle_filled(c, r, look.green);
        }
        Mark::Waiting => {
            painter.circle_stroke(c, r - 1.0, Stroke::new(1.5, SYSTEM_GREY));
        }
        Mark::Problem => {
            painter.circle_stroke(c, r - 1.0, Stroke::new(2.0, look.yellow));
        }
        Mark::Freewheel(share, stop) => {
            let colour = disc_colour(look, stop);
            painter.circle_filled(c, r, colour.gamma_multiply(0.3));
            pie(ui, c, r, share.clamp(0.0, 1.0), colour);
        }
    }
}

/// A pie of `share` of a full turn from the top, clockwise, as a fan of triangles.
fn pie(ui: &Ui, centre: Pos2, radius: f32, share: f64, colour: Color32) {
    #[allow(clippy::cast_possible_truncation)]
    let sweep = (share * std::f64::consts::TAU) as f32;
    if sweep <= 0.0 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.colored_vertex(centre, colour);
    let steps = 48u32;
    for i in 0..=steps {
        #[allow(clippy::cast_precision_loss)]
        let a = -std::f32::consts::FRAC_PI_2 + sweep * i as f32 / steps as f32;
        mesh.colored_vertex(centre + radius * vec2(a.cos(), a.sin()), colour);
    }
    for i in 1..=steps {
        mesh.add_triangle(0, i, i + 1);
    }
    ui.painter().add(mesh);
}

/// The large monitor: the stream's name above, its code in white on black as large as the
/// window lets it be.
fn monitor(ui: &mut Ui, whole: Rect, title: &str, code: &str) {
    let painter = ui.painter();
    painter.rect_filled(whole, 0.0, Color32::BLACK);
    let title_size = (whole.height() * 0.08).clamp(10.0, 24.0);
    painter.text(
        pos2(whole.left() + 12.0, whole.top() + title_size * 0.4),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(title_size),
        Color32::LIGHT_GRAY,
    );
    let room = vec2(whole.width() - 24.0, whole.height() - title_size * 2.0);
    let probe = painter.layout_no_wrap(code.to_owned(), FontId::monospace(100.0), Color32::WHITE);
    let width100 = probe.size().x.max(1.0);
    let size = (room.y * 0.7).min(100.0 * room.x / width100).max(8.0);
    let galley = painter.layout_no_wrap(code.to_owned(), FontId::monospace(size), Color32::WHITE);
    let centre = pos2(
        whole.center().x,
        whole.top() + title_size * 2.0 + room.y / 2.0,
    );
    let at = centre - galley.size() / 2.0;
    let rect = Rect::from_min_size(at, galley.size());
    painter.galley(at, galley, Color32::WHITE);
    let response = ui.interact(rect, ui.scope_id().with("timecode monitor"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, code));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tool_window::tests::{drawn, key};
    use egui::{Key, Modifiers};

    /// The keys pressed in the status window, or in its monitor, with either in front of its
    /// own: GO and a cue's hotkey, for the window `keys_for` of the workspace, doing that.
    fn pressed_in(shared: &mut Shared, keys_for: Option<(Front, Doing)>) -> Vec<Press> {
        let events = vec![
            key(Key::Space, Modifiers::NONE),
            key(Key::F5, Modifiers::NONE),
        ];
        let rows = Rows::default();
        drawn(
            events,
            |_| {},
            |ui, view| {
                let doc = view.doc;
                let keys_for = keys_for.map(|(front, doing)| (doc, front, doing));
                window(ui.ctx(), view, shared, &rows, keys_for);
            },
        );
        std::mem::take(&mut shared.keys)
    }

    fn status_open() -> Shared {
        Shared {
            open: true,
            ..Shared::default()
        }
    }

    const MAIN: Front = Front::Main {
        typing: false,
        list: true,
    };

    /// The operator opens the status window (or Show's monitor) mid-show and presses Space: the
    /// GO reaches the workspace, as on the Mac, where neither window becomes key.
    #[test]
    fn go_and_the_hotkeys_pressed_in_the_status_window_or_its_monitor_reach_the_workspace() {
        let f5 = super::super::keys::hotkey(Key::F5, Modifiers::NONE).unwrap();
        let want = vec![
            Press::GoKey(Key::Space),
            Press::HotkeyDown(Key::F5, f5.clone()),
        ];
        let mut shared = status_open();
        let main = Some((MAIN, Doing::default()));
        assert_eq!(pressed_in(&mut shared, main), want, "the status window");
        assert!(shared.has_keys);
        let mut shared = Shared {
            monitor: Some(Section::Incoming),
            ..Shared::default()
        };
        assert_eq!(pressed_in(&mut shared, main), want, "the monitor");
        // No workspace to give them to: nothing is taken.
        let mut shared = status_open();
        assert!(pressed_in(&mut shared, None).is_empty());
        // The settings window and the editors had them: the cue hotkeys only, as there.
        let mut shared = status_open();
        let settings = Some((Front::Settings { typing: false }, Doing::default()));
        assert_eq!(
            pressed_in(&mut shared, settings),
            vec![Press::HotkeyDown(Key::F5, f5)]
        );
    }

    /// Workspace B was in front; the operator clicks workspace A's Workspace Status window (or
    /// its missing files, overrides, preferences or about window), then the status window, and
    /// presses Space and a hotkey: nothing fires in either workspace, as on the Mac, where A's
    /// window keeps the keyboard and takes neither.
    #[test]
    fn keys_in_the_status_window_after_a_window_that_takes_none_was_in_front_do_nothing() {
        let mut shared = status_open();
        let keyless = Some((Front::Keyless, Doing::default()));
        assert!(pressed_in(&mut shared, keyless).is_empty());
        assert!(!shared.has_keys, "no workspace window has the keys");
    }

    /// The workspace last in front shows its Paste Properties sheet (or asks a question, sets a
    /// cue's hotkey, or has a field being typed in) when the operator presses Space in the status
    /// window: it does what it would do pressed in that workspace's window, so the sheet keeps
    /// Space and no GO fires, and a hotkey being set takes the key.
    #[test]
    fn keys_in_the_status_window_are_taken_as_the_workspace_is_doing() {
        let sheet = Doing {
            question: true,
            sheet: true,
            ..Doing::default()
        };
        let mut shared = status_open();
        assert!(
            pressed_in(&mut shared, Some((MAIN, sheet))).is_empty(),
            "a sheet"
        );
        let typing = Front::Main {
            typing: true,
            list: true,
        };
        let mut shared = status_open();
        let got = pressed_in(&mut shared, Some((typing, Doing::default())));
        assert!(
            !got.contains(&Press::GoKey(Key::Space)),
            "a field being typed in: {got:?}"
        );
        let recording = Doing {
            recording: true,
            ..Doing::default()
        };
        let space = super::super::keys::hotkey(Key::Space, Modifiers::NONE);
        let mut shared = status_open();
        let got = pressed_in(&mut shared, Some((MAIN, recording)));
        assert_eq!(
            got.first(),
            Some(&Press::Record(space)),
            "a hotkey being set"
        );
        assert!(!got.contains(&Press::GoKey(Key::Space)));
    }

    /// A long list name is cut before its workspace is, so the row still says which workspace.
    #[test]
    fn a_long_list_name_gives_way_before_its_workspace() {
        let name = "The very long list of the second act's storm and the finale after it";
        let title = format!("{name} \u{2013} Show");
        let mut got = (String::new(), String::new());
        drawn(
            Vec::new(),
            |_| {},
            |ui, _| {
                got = (
                    name_first(ui, &title, name, 200.0),
                    name_first(ui, "Main \u{2013} Show", "Main", 200.0),
                );
            },
        );
        assert!(got.0.ends_with("\u{2026} \u{2013} Show"), "{}", got.0);
        assert!(got.0.starts_with("The very"), "{}", got.0);
        assert_eq!(got.1, "Main \u{2013} Show", "a title that fits is whole");
    }
}
