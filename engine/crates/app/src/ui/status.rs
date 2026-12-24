// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace status window, as the macOS app's: one window, titled with the workspace, whose
//! pages are Warnings (what is wrong now), Logs (the show log) and Info (the workspace's name, id
//! and file), chosen with tabs centred on the top edge of a box that holds the page.

use std::collections::HashSet;

use eframe::egui::{
    self, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use super::controls::{self, Segment, Size, tone};
use super::theme::Look;
use super::tool_window::{self, Tool, Which};
use super::window::View;
use crate::strings;

/// The window's pages, in their tabs' order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Warnings,
    Logs,
    Info,
}

impl Page {
    const ALL: [Self; 3] = [Self::Warnings, Self::Logs, Self::Info];

    pub fn title(self) -> &'static str {
        match self {
            Self::Warnings => strings::STATUS_WARNINGS,
            Self::Logs => strings::STATUS_LOGS,
            Self::Info => strings::STATUS_INFO,
        }
    }
}

/// What the window keeps while the workspace window is open: its page, the rows hidden on the
/// Warnings page and the Logs page's own choices. Nothing of it is saved.
#[derive(Debug)]
pub struct State {
    pub page: Page,
    /// Warnings rows the operator hid, by what each says: a changed problem is a new row.
    pub hidden: HashSet<String>,
    pub show_hidden: bool,
    /// The Warnings row chosen, by its key.
    pub chosen: Option<String>,
    /// The Logs page lists cue starts, stops and the inputs that trigger cues.
    pub cue_starts: bool,
    pub search: String,
    /// The least level listed: an index into the Show pop-up's choices.
    pub least_level: usize,
    /// Records up to this number were emptied from the page.
    pub cleared_up_to: u64,
    /// The connection the records are of (`Store::log_run`): another's count from 1 again.
    pub log_run: u64,
    /// The Logs page's list is at its end, and follows new records there.
    pub log_at_end: bool,
    /// The engine's newest records could not be read.
    pub tail_failed: bool,
    /// Records the engine could not write to its log file, as of the last read.
    pub log_dropped: u64,
    /// The engine's newest records are on their way.
    pub log_asked: bool,
    /// The Logs page has read the engine's newest records since the window opened.
    pub tail_read: bool,
    /// Where the window floats on the screen, in pixels: what is under it takes no drop.
    pub float_rect: Option<Rect>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            page: Page::default(),
            hidden: HashSet::new(),
            show_hidden: false,
            chosen: None,
            cue_starts: true,
            search: String::new(),
            least_level: 0,
            cleared_up_to: 0,
            log_run: 0,
            log_at_end: true,
            tail_failed: false,
            log_dropped: 0,
            log_asked: false,
            tail_read: false,
            float_rect: None,
        }
    }
}

/// Opens the window on `page`, or keeps it open and shows that page.
pub fn open(win: &mut super::window::Window, page: Page) {
    if !win.warnings_open {
        win.status.tail_read = false;
    }
    win.warnings_open = true;
    win.status.page = page;
    win.status.log_at_end = true;
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    view.win.status.float_rect = None;
    if !view.win.warnings_open {
        return;
    }
    if view.win.status.page == Page::Logs {
        super::log::read_tail(view);
    }
    let mut open = true;
    let title = strings::status_title(&view.doc.titled());
    tool_window::show(
        ctx,
        view,
        Which::of(Tool::Status),
        &title,
        &mut open,
        |ui, view| {
            if !ui.ctx().embed_viewports() {
                view.win.status.float_rect = super::carry::screen_rect(ui.ctx());
            }
            contents(ui, view);
        },
    );
    view.win.warnings_open = open;
}

/// How far in from the window's inside the tabs' box is drawn: left and right, top (half the
/// tabs' height above it) and bottom.
const BOX_SIDE: f32 = 7.0;
const BOX_TOP: f32 = 17.0;
const BOX_BOTTOM: f32 = 10.0;
/// The tabs' top, and how far inside the box the page is.
const TABS_TOP: f32 = 5.0;
const PAGE_TOP: f32 = 33.0;
const PAGE_INSET: f32 = 3.0;

fn contents(ui: &mut Ui, view: &mut View<'_>) {
    let inside = whole(ui);
    // Every page fills the window: one with little on it does not make it smaller.
    ui.expand_to_include_rect(ui.max_rect());
    let look = view.look;
    let painter = ui.painter().clone();
    let frame = Rect::from_min_max(
        pos2(inside.left() + BOX_SIDE, inside.top() + BOX_TOP),
        pos2(inside.right() - BOX_SIDE, inside.bottom() - BOX_BOTTOM),
    );
    paint_box(&painter, frame, &look);

    // The tabs, centred over the box's top edge.
    let parts: Vec<Segment<'_>> = Page::ALL.iter().map(|p| Segment::text(p.title())).collect();
    let width: f32 = Page::ALL
        .iter()
        .map(|p| controls::text_width(ui, p.title(), Size::Regular).ceil() + 20.0)
        .sum::<f32>()
        + 2.0;
    let tabs = Rect::from_min_size(
        pos2(
            (inside.center().x - width / 2.0).round(),
            inside.top() + TABS_TOP,
        ),
        vec2(width, Size::Regular.height()),
    );
    let chosen = Page::ALL.iter().position(|p| *p == view.win.status.page);
    // The bar interrupts the box's line.
    painter.rect_filled(tabs, 4, look.window);
    let clicked = ui
        .scope_builder(UiBuilder::new().max_rect(tabs), |ui| {
            controls::segments(ui, "status pages", &parts, chosen, Size::Regular, None)
        })
        .inner;
    if let Some(page) = clicked.and_then(|i| Page::ALL.get(i)) {
        view.win.status.page = *page;
        // The Logs page opens on its newest record.
        view.win.status.log_at_end = true;
    }

    let page = Rect::from_min_max(
        pos2(
            inside.left() + BOX_SIDE + PAGE_INSET,
            inside.top() + PAGE_TOP,
        ),
        pos2(
            inside.right() - BOX_SIDE - PAGE_INSET,
            inside.bottom() - BOX_BOTTOM - PAGE_INSET,
        ),
    );
    ui.scope_builder(UiBuilder::new().max_rect(page), |ui| {
        ui.set_clip_rect(page.intersect(ui.clip_rect()));
        match view.win.status.page {
            Page::Warnings => super::warnings::page(ui, view, page),
            Page::Logs => super::log::page(ui, view, page),
            Page::Info => info(ui, view, page),
        }
    });
}

/// The whole inside of a tool window: what the window's own frame keeps for its margin given
/// back, so a page is laid out from the window's edges as the Mac's is.
pub fn whole(ui: &Ui) -> Rect {
    let margin = if ui.ctx().embed_viewports() {
        f32::from(ui.style().spacing.window_margin.left)
    } else {
        // A window of its own draws its inside in a central panel, eight points in.
        8.0
    };
    ui.max_rect().expand(margin)
}

/// A tab view's box: a faint face inside a thin edge with rounded corners.
fn paint_box(painter: &egui::Painter, rect: Rect, look: &Look) {
    let face = tone(look, if look.dark { 0.065 } else { 0.027 });
    painter.rect_filled(rect, CornerRadius::same(5), face);
    painter.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0, look.line),
        StrokeKind::Inside,
    );
}

/// A scroll view's bezel: a one-point edge round the list.
pub fn bezel(painter: &egui::Painter, rect: Rect, look: &Look) {
    painter.rect_filled(rect, 0, look.row);
    painter.rect_stroke(rect, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
}

/// Room round a page's parts, and between them.
pub const PAGE_MARGIN: f32 = 10.0;
pub const GAP: f32 = 8.0;

/// The Info page: the workspace's name, its id with a Copy button, and its file, as labelled
/// rows, then what the id is for.
fn info(ui: &mut Ui, view: &mut View<'_>, page: Rect) {
    let look = view.look;
    let name = view.doc.name().to_owned();
    let id = view.doc.store.workspace().id.to_string().to_uppercase();
    let file = view
        .doc
        .store
        .document
        .path
        .clone()
        .unwrap_or_else(|| strings::STATUS_NOT_SAVED.to_owned());
    let title_font = super::theme::semibold(13.0);
    let titles = [
        strings::STATUS_NAME,
        strings::STATUS_ID,
        strings::STATUS_FILE,
    ];
    let painter = ui.painter().clone();
    let title_width = titles
        .iter()
        .map(|t| width_of(&painter, t, &title_font))
        .fold(0.0, f32::max)
        .ceil();
    let left = page.left() + 2.0 * PAGE_MARGIN;
    // Twelve points from the titles' ink to the values', as the Mac's grid.
    let value_x = left + title_width + 12.0;
    let copy = controls::Button::new(strings::STATUS_COPY);
    let copy_size = copy.fitting(ui);
    let id_width = controls::text_width(ui, &id, Size::Regular).ceil();
    let name_width = controls::text_width(ui, &name, Size::Regular).ceil();
    let column = (id_width + GAP + copy_size.x).max(name_width);
    let room = (page.right() - 2.0 * PAGE_MARGIN - value_x).max(0.0);
    let column = column.min(room);

    let mut y = page.top() + 2.0 * PAGE_MARGIN;
    let row_gap = 10.0;
    let line = Size::Regular.line();
    let title = |y: f32, text: &str| {
        let galley = painter.layout_no_wrap(text.to_owned(), title_font.clone(), look.label);
        let at = pos2(left + title_width - galley.size().x, y);
        painter.galley(at, galley, look.label);
    };
    // Workspace.
    title(y, titles[0]);
    put_label(ui, pos2(value_x, y), &name, column, look.label, titles[0]);
    y += line + row_gap;
    // Its id, with Copy at the right of it, the two centred on the button.
    let row_h = copy_size.y;
    title(y, titles[1]);
    put_label(
        ui,
        pos2(value_x, y + (row_h - line) / 2.0),
        &id,
        id_width.min(column),
        look.label,
        titles[1],
    );
    let copy_rect = Rect::from_min_size(pos2(value_x + id_width + GAP, y), copy_size);
    // Children that do not widen the window: what does not fit is cut, as the Mac's grid is.
    if copy
        .show(&mut ui.new_child(UiBuilder::new().max_rect(copy_rect)))
        .clicked()
    {
        ui.ctx().copy_text(id.clone());
    }
    y += row_h + row_gap;
    // The file, cut in its middle to the values' width.
    title(y, titles[2]);
    put_label(ui, pos2(value_x, y), &file, column, look.label, titles[2]);
    y += line + 12.0;
    let note = painter.layout(
        strings::STATUS_ID_NOTE.to_owned(),
        egui::FontId::proportional(11.0),
        look.label_dim,
        460.0_f32.min(page.width() - 4.0 * PAGE_MARGIN),
    );
    painter.galley(
        pos2(page.left() + 2.0 * PAGE_MARGIN, y),
        note,
        look.label_dim,
    );
}

/// A one-line value at `at`, `width` wide, cut in its middle, whose words can be selected and
/// copied, read out after its row's title.
fn put_label(ui: &mut Ui, at: Pos2, text: &str, width: f32, colour: Color32, name: &str) {
    let rect = Rect::from_min_size(at, vec2(width, Size::Regular.line()));
    let font = controls::font(Size::Regular);
    let shown = controls::middle_cut(ui.painter(), text, width, &font);
    let words = egui::RichText::new(shown).font(font).color(colour);
    ui.new_child(UiBuilder::new().max_rect(rect)).scope(|ui| {
        let label = egui::Label::new(words).extend().selectable(true);
        let response = ui.add(label);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{name} {text}"))
        });
    });
}

/// The width of `text` in `font`.
fn width_of(painter: &egui::Painter, text: &str, font: &egui::FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
}
