// SPDX-License-Identifier: GPL-3.0-or-later

//! What the app shows with no workspace open, laid out as the macOS app's launcher: the app's
//! name and its actions in a column at the left, the recent workspaces at the right, and what the
//! engine is doing under the actions.

use crate::ui::theme::semibold;
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Galley, Painter, Pos2, Rect, Response, Sense,
    Stroke, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

use super::actions::Action;
use super::controls::{Button, Size};
use super::theme::Look;
use crate::strings;

/// The left column's width, and its insets: 24 before, 20 after.
const LEFT: f32 = 260.0;
const LEFT_IN: f32 = 24.0;
const LEFT_OUT: f32 = 20.0;
/// The app's picture and name: 28 from the top, the picture 56 square, 12 before the name.
const HEADER_TOP: f32 = 28.0;
const ICON: f32 = 56.0;
const ICON_GAP: f32 = 12.0;
/// The actions: 28 under the header, each 44 high with 10 between; the picture in a 36 x 30 slot.
const ACTIONS_GAP: f32 = 28.0;
const ACTION: f32 = 44.0;
const ACTION_STEP: f32 = 10.0;
const SLOT: f32 = 36.0;
const SLOT_GAP: f32 = 6.0;
/// The engine's state: at the column's foot, 20 up, a 16-point mark then the text 8 after.
const STATUS_FOOT: f32 = 20.0;
const MARK: f32 = 16.0;
const MARK_GAP: f32 = 8.0;
const STATUS_WRAP: f32 = 190.0;
/// The recent workspaces: their list starts 76 down, level with the picture's foot; each row 44.
const LIST_TOP: f32 = 76.0;
const ROW: f32 = 44.0;
const ROW_IN: f32 = 12.0;
/// The table's own inset of each row's contents, beyond the cell's 12.
const CELL_IN: f32 = 6.0;
const ROW_ICON: f32 = 20.0;
const ROW_PICTURE: f32 = 16.0;
const ROW_GAP: f32 = 10.0;
const EMPTY_WRAP: f32 = 240.0;
/// The notice under the list: 12 in on every side, its mark 16 wide and 8 before its words,
/// which are 12 points, and its button 8 under them (LauncherWindowController.swift:404-431).
const NOTICE_IN: f32 = 12.0;
const NOTICE_MARK: f32 = 16.0;
const NOTICE_GAP: f32 = 8.0;
const NOTICE_TEXT: f32 = 12.0;
/// AppKit's line for 12-point text.
const NOTICE_LINE: f32 = 15.0;
/// The Mac's words run past the box's inset: its first line ends 8.5 points from the column's
/// edge (measured), so they wrap 4 points from it.
const NOTICE_WRAP_OUT: f32 = 4.0;

/// A recent workspace the launcher lists: where it is among the recents, its file, and whether
/// its disk did not answer.
pub struct Recent<'a> {
    pub at: usize,
    pub path: &'a str,
    pub unreachable: bool,
}

/// What the line under the list says, and the recent its button forgets.
pub struct Notice<'a> {
    pub text: &'a str,
    pub forget: usize,
}

/// The most recents listed, as the macOS app lists.
pub(super) const MOST: usize = 10;

/// `ready`: an engine answers, and a show on another computer may be joined. `busy`: a workspace is
/// being opened. `keys`: the arrows and Return are the list's. `row`: the listed recent
/// that is selected, the first one until another is chosen; a click selects it, a double click or
/// Return opens it. `notice`: a line under the list, with a button that forgets a recent.
pub fn show(
    ui: &mut Ui,
    recent: &[Recent<'_>],
    notice: Option<Notice<'_>>,
    (ready, connect): (bool, bool),
    (busy, keys): (bool, bool),
    row: &mut Option<usize>,
) -> Option<Action> {
    let look = Look::from(ui);
    let whole = ui.max_rect();
    let left = Rect::from_min_max(whole.min, pos2(whole.left() + LEFT, whole.bottom()));
    let right = Rect::from_min_max(pos2(left.right() + 1.0, whole.top()), whole.max);
    let painter = ui.painter().clone();
    painter.rect_filled(left, 0.0, look.window);
    painter.rect_filled(right, 0.0, look.row);
    painter.vline(
        left.right() + 0.5,
        whole.y_range(),
        Stroke::new(1.0, look.line),
    );
    let enabled = ready && !busy;
    let mut chosen = None;

    // The app's picture, its name and the version, centred on the picture.
    let icon = Rect::from_min_size(
        pos2(left.left() + LEFT_IN, left.top() + HEADER_TOP),
        vec2(ICON, ICON),
    );
    if let Some(texture) = app_icon(ui.ctx()) {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), icon, uv, Color32::WHITE);
    }
    let name = painter.layout_no_wrap(strings::APP_NAME.to_owned(), semibold(24.0), look.label);
    let version = painter.layout_no_wrap(
        strings::launcher_version(env!("CARGO_PKG_VERSION")),
        FontId::proportional(11.0),
        look.label_dim,
    );
    let names = name.size().y + 2.0 + version.size().y;
    let name_at = pos2(icon.right() + ICON_GAP, icon.center().y - names / 2.0);
    words(ui, name_at, &name, look.label);
    words(
        ui,
        pos2(name_at.x, name_at.y + name.size().y + 2.0),
        &version,
        look.label_dim,
    );

    let mut top = icon.bottom() + ACTIONS_GAP;
    for (title, detail, picture, action) in [
        (
            strings::LAUNCH_NEW,
            strings::LAUNCHER_NEW_DETAIL,
            Picture::New,
            Action::New,
        ),
        (
            strings::LAUNCHER_OPEN,
            strings::LAUNCHER_OPEN_DETAIL,
            Picture::Folder,
            Action::Open,
        ),
        (
            strings::settings::LAUNCH_QLAB,
            strings::LAUNCHER_QLAB_DETAIL,
            Picture::Bring,
            Action::NewFromQlab,
        ),
        (
            strings::collab::CONNECT_TITLE,
            strings::collab::LAUNCHER_DETAIL,
            Picture::Computer,
            Action::Connect,
        ),
    ] {
        let rect = Rect::from_min_max(
            pos2(left.left() + LEFT_IN, top),
            pos2(left.right() - LEFT_OUT, top + ACTION),
        );
        let enabled = enabled && (connect || action != Action::Connect);
        if action_button(ui, &look, rect, title, detail, picture, enabled).clicked() {
            chosen = Some(action);
        }
        top = rect.bottom() + ACTION_STEP;
    }

    status(ui, &look, left, ready, busy);

    // The list's heading sits on the app name's line.
    let heading = painter.layout_no_wrap(
        strings::LAUNCHER_RECENT.to_owned(),
        semibold(12.0),
        look.label_dim,
    );
    let baseline = name_at.y + first_baseline(&name);
    words(
        ui,
        pos2(right.left() + ROW_IN, baseline - first_baseline(&heading)),
        &heading,
        look.label_dim,
    );
    ui.allocate_rect(whole, Sense::hover());
    // The notice sits right under the list, which keeps what is left above it.
    let mut foot = right.bottom();
    if let Some(notice) = notice {
        let (top, forget) = notice_box(ui, &look, right, notice.text);
        foot = top;
        if forget {
            chosen = Some(Action::ForgetRecent(notice.forget));
        }
    }
    if recent.is_empty() {
        *row = None;
        empty(ui, &look, right);
    } else {
        let list = Rect::from_min_max(
            pos2(right.left(), right.top() + LIST_TOP),
            pos2(right.right(), foot.max(right.top() + LIST_TOP)),
        );
        let shown = recent.len().min(MOST);
        let mut at = row.filter(|at| *at < shown).unwrap_or(0);
        if enabled && keys && !ui.ctx().text_edit_focused() {
            let step = ui.input_mut(|i| {
                let down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                let enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (down, up, enter)
            });
            match step {
                (true, _, _) => at = (at + 1).min(shown - 1),
                (_, true, _) => at = at.saturating_sub(1),
                (_, _, true) => chosen = recent.get(at).map(|r| Action::OpenRecent(r.at)),
                _ => {}
            }
        }
        let mut rows = ui.new_child(egui::UiBuilder::new().max_rect(list));
        if !enabled {
            rows.disable();
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(&mut rows, |ui| {
                // Rows follow one another with no gap, as the table's.
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, shown) in recent.iter().take(MOST).enumerate() {
                    let response = recent_row(ui, &look, shown.path, i == at, shown.unreachable);
                    if response.clicked() || response.secondary_clicked() {
                        at = i;
                    }
                    if response.double_clicked() {
                        chosen = Some(Action::OpenRecent(shown.at));
                    }
                    response.context_menu(|ui| {
                        if ui.button(strings::LAUNCHER_FORGET).clicked() {
                            chosen = Some(Action::ForgetRecent(shown.at));
                            ui.close();
                        }
                    });
                }
            });
        *row = Some(at);
    }
    chosen
}

/// The notice at the foot of the recents column: a filled orange warning beside the words, the
/// button under them (LauncherWindowController.swift:404-431, 503-514). Returns its top, and
/// whether its button was pressed.
fn notice_box(ui: &mut Ui, look: &Look, column: Rect, text: &str) -> (f32, bool) {
    let left = column.left() + NOTICE_IN;
    let words_x = left + NOTICE_MARK + NOTICE_GAP;
    let wrap = (column.right() - NOTICE_WRAP_OUT - words_x).max(1.0);
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: FontId::proportional(NOTICE_TEXT),
            color: look.label,
            line_height: Some(NOTICE_LINE),
            ..Default::default()
        },
    );
    job.wrap.max_width = wrap;
    let galley = ui.painter().layout_job(job);
    let button = Button::new(strings::LAUNCHER_FORGET).size(Size::Small);
    let fit = button.fitting(ui);
    let button_rect = Rect::from_min_size(pos2(left, column.bottom() - NOTICE_IN - fit.y), fit);
    let words_top = button_rect.top() - NOTICE_GAP - galley.size().y;
    let words = Rect::from_min_size(pos2(words_x, words_top), galley.size());
    ui.painter().galley(words.min, galley, look.label);
    let said = ui.interact(words, egui::Id::unique("launcher notice"), Sense::hover());
    said.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    // The mark's top is level with the first line's top, as the stack aligns them.
    let mark = Rect::from_min_size(pos2(left, words_top), vec2(NOTICE_MARK, NOTICE_MARK));
    filled_warning(ui.painter(), mark, look.orange, look.row);
    let pressed = ui
        .scope_builder(egui::UiBuilder::new().max_rect(button_rect), |ui| {
            button.show(ui)
        })
        .inner
        .clicked();
    (words_top - NOTICE_IN, pressed)
}

/// A filled warning triangle with its mark cut out in the ground's colour, 13 by 12 points in a
/// 16-point slot, its top 2 points over the slot's, as the Mac's filled warning symbol draws.
fn filled_warning(painter: &Painter, slot: Rect, colour: Color32, ground: Color32) {
    // The outline's half width rounds the corners and makes up the size.
    let (w, h) = (12.0, 11.0);
    let top = slot.top() - 1.5;
    let c = slot.left() + 1.5 + w / 2.0;
    let points = vec![
        pos2(c, top),
        pos2(c + w / 2.0, top + h),
        pos2(c - w / 2.0, top + h),
    ];
    painter.add(egui::Shape::convex_polygon(
        points.clone(),
        colour,
        Stroke::NONE,
    ));
    // Round the corners a little, as the symbol's are.
    painter.add(egui::Shape::closed_line(points, Stroke::new(1.0, colour)));
    let stem = Stroke::new(1.6, ground);
    painter.line_segment([pos2(c, top + 3.6), pos2(c, top + 7.8)], stem);
    painter.circle_filled(pos2(c, top + 9.8), 0.9, ground);
}

/// The pictures beside the actions: openLab's own line drawings.
#[derive(Clone, Copy)]
enum Picture {
    Document,
    /// A triangle with an exclamation mark: a recent on a disk that did not answer.
    Warning,
    New,
    Folder,
    Bring,
    /// A screen on its stand: another computer.
    Computer,
}

/// A large borderless button: a picture, a title and a line under it saying what it does; half
/// strength while it is off.
fn action_button(
    ui: &mut Ui,
    look: &Look,
    rect: Rect,
    title: &str,
    detail: &str,
    picture: Picture,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(("launcher action", title)), sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, title));
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.5) };
    let pressed = response.is_pointer_button_down_on();
    let (main, sub) = if pressed {
        (look.dim, look.faint)
    } else {
        (look.label, look.label_dim)
    };
    let painter = ui.painter();
    let slot = Rect::from_center_size(
        pos2(rect.left() + SLOT / 2.0, rect.center().y),
        vec2(SLOT, 30.0),
    );
    draw_picture(painter, slot, picture, fade(look.dim));
    let x = slot.right() + SLOT_GAP;
    let width = (rect.right() - x).max(0.0);
    let title = clipped(
        painter,
        title,
        FontId::proportional(15.0),
        fade(main),
        width,
    );
    let detail = clipped(
        painter,
        detail,
        FontId::proportional(11.0),
        fade(sub),
        width,
    );
    let height = title.size().y + detail.size().y;
    let y = rect.center().y - height / 2.0;
    painter.galley(pos2(x, y), title.clone(), fade(main));
    painter.galley(pos2(x, y + title.size().y), detail, fade(sub));
    response
}

/// What the engine is doing, at the left column's foot: nothing once it is ready.
fn status(ui: &Ui, look: &Look, left: Rect, ready: bool, busy: bool) {
    let painter = ui.painter();
    let (title, detail) = if !ready {
        (strings::STARTING, Some(strings::LAUNCHER_STARTING_DETAIL))
    } else if busy {
        (strings::OPENING, None)
    } else {
        return;
    };
    let x = left.left() + LEFT_IN + MARK + MARK_GAP;
    let wrap = STATUS_WRAP.min(left.right() - LEFT_OUT - x);
    let title = painter.layout(title.to_owned(), semibold(12.0), look.label, wrap);
    let detail = detail.map(|d| {
        painter.layout(
            d.to_owned(),
            FontId::proportional(11.0),
            look.label_dim,
            wrap,
        )
    });
    let height = title.size().y + detail.as_ref().map_or(0.0, |d| 2.0 + d.size().y);
    let top = left.bottom() - STATUS_FOOT - height;
    let mark = Rect::from_min_size(pos2(left.left() + LEFT_IN, top), vec2(MARK, MARK));
    spinner(painter, mark, look.dim);
    words(ui, pos2(x, top), &title, look.label);
    if let Some(detail) = detail {
        words(
            ui,
            pos2(x, top + title.size().y + 2.0),
            &detail,
            look.label_dim,
        );
    }
}

/// Text drawn where it is laid out, named for the system's screen reader as a label.
fn words(ui: &Ui, at: Pos2, galley: &Arc<Galley>, colour: Color32) {
    ui.painter().galley(at, galley.clone(), colour);
    let rect = galley.rect.translate(at.to_vec2());
    let text = galley.text().to_owned();
    let response = ui.interact(
        rect,
        ui.scope_id().with(("launcher words", &text)),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &text));
}

/// A turning arc, as a small spinning indicator.
fn spinner(painter: &Painter, rect: Rect, colour: Color32) {
    let time = painter.ctx().input(|i| i.time);
    painter.ctx().request_repaint();
    let radius = rect.width() / 2.0 - 1.5;
    let start = (time * 6.0) as f32;
    let points: Vec<_> = (0..=24)
        .map(|i| {
            let angle = start + i as f32 / 24.0 * std::f32::consts::TAU * 0.75;
            rect.center() + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.0, colour)));
}

/// With no recent workspaces: two lines in the list's place, centred a little below the middle.
fn empty(ui: &Ui, look: &Look, right: Rect) {
    let painter = ui.painter();
    let wrap = EMPTY_WRAP.min(right.width() - 32.0).max(40.0);
    let title = painter.layout_no_wrap(
        strings::LAUNCHER_NO_RECENT.to_owned(),
        // Medium on the Mac (LauncherWindowController.swift:391), semibold here.
        semibold(13.0),
        look.label_dim,
    );
    let mut job = egui::text::LayoutJob::simple(
        strings::LAUNCHER_NO_RECENT_DETAIL.to_owned(),
        FontId::proportional(11.0),
        look.dim,
        wrap,
    );
    job.halign = egui::Align::Center;
    let hint = painter.layout_job(job);
    let height = title.size().y + 4.0 + hint.size().y;
    let centre = right.center() + vec2(0.0, LIST_TOP / 2.0);
    let top = centre.y - height / 2.0;
    let title_at = Align2::CENTER_TOP
        .anchor_size(pos2(centre.x, top), title.size())
        .min;
    words(ui, title_at, &title, look.label_dim);
    words(
        ui,
        pos2(centre.x, top + title.size().y + 4.0),
        &hint,
        look.dim,
    );
}

/// One recent workspace: its name over the folder it is in, a document beside them. The selected
/// row is filled, in the accent while the window has the keys and grey otherwise, its words in
/// the selection's own colour. One on a disk that did not answer (`gone`) says so before its
/// folder, its name dimmed and a warning in orange for its picture
/// (LauncherWindowController.swift:80-104).
fn recent_row(ui: &mut Ui, look: &Look, path: &str, selected: bool, gone: bool) -> Response {
    let (folder, _) = path.rsplit_once(['/', '\\']).unwrap_or(("", path));
    let name = shown_name(path);
    let said;
    let folder_text = if gone {
        said = strings::launcher_unreachable(folder);
        said.as_str()
    } else {
        folder
    };
    let folder = folder_text;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    // By its file: a row above it goes when a late look finds its file gone.
    let response = ui.interact(rect, ui.scope_id().with(("recent", path)), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(egui::Role::ListItem, enabled, selected, name));
    let front = ui.ctx().input(|i| i.viewport().focused.unwrap_or(true));
    let painter = ui.painter();
    if selected {
        let fill = if front {
            look.selection
        } else {
            look.selection_behind
        };
        painter.rect_filled(rect, 0.0, fill);
    }
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.5) };
    let (main, sub, glyph) = if selected && front {
        (look.on_selection, look.on_selection, look.on_selection)
    } else if gone {
        (look.label_dim, look.label_dim, look.orange)
    } else {
        (look.label, look.label_dim, look.dim)
    };
    let icon = Rect::from_center_size(
        pos2(
            rect.left() + CELL_IN + ROW_IN + ROW_ICON / 2.0,
            rect.center().y,
        ),
        vec2(ROW_ICON, ROW_ICON),
    );
    let picture = if gone {
        Picture::Warning
    } else {
        Picture::Document
    };
    // The Mac's symbols sit in its 20-point slot at their own size, about 11 by 14 points.
    let drawn = Rect::from_center_size(icon.center(), vec2(ROW_PICTURE, ROW_PICTURE));
    draw_picture(painter, drawn, picture, fade(glyph));
    let x = icon.right() + ROW_GAP;
    let width = (rect.right() - ROW_IN - x).max(0.0);
    // The Mac's name is the system font's medium weight (LauncherWindowController.swift:52);
    // the nearest drawn here is semibold.
    let name = clipped(painter, name, semibold(13.0), fade(main), width);
    // Cut in the middle, as the Mac's: the last folder tells two shows apart.
    let small = FontId::proportional(11.0);
    let folder = super::controls::middle_cut(painter, folder, width, &small);
    let folder = painter.layout_no_wrap(folder, small, fade(sub));
    let height = name.size().y + 1.0 + folder.size().y;
    let top = rect.center().y - height / 2.0;
    painter.galley(pos2(x, top), name.clone(), fade(main));
    let folder_at = pos2(x, top + name.size().y + 1.0);
    let place = Rect::from_min_size(folder_at, folder.size());
    painter.galley(folder_at, folder, fade(sub));
    // The whole folder for the screen reader, however much of it fits.
    let said = ui.interact(place, response.id.with("folder"), Sense::hover());
    said.widget_info(|| WidgetInfo::labeled(egui::Role::Label, enabled, folder_text));
    response.on_hover_text(path)
}

/// A recent workspace's name: its file's, less the extension.
pub(super) fn shown_name(path: &str) -> &str {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// Text cut to a width, ending with an ellipsis where it is cut.
fn clipped(
    painter: &Painter,
    text: &str,
    font: FontId,
    colour: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    painter.layout_job(job)
}

/// How far a galley's first line's baseline is below its top.
fn first_baseline(galley: &Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first())
        .map_or(galley.size().y * 0.8, |glyph| glyph.pos.y)
}

/// The pictures, drawn as lines in a box: a page with a turned corner, a folder, a page with a
/// plus, a page with an arrow coming in.
fn draw_picture(painter: &Painter, slot: Rect, picture: Picture, colour: Color32) {
    let stroke = Stroke::new(1.2, colour);
    let side = slot.height().min(slot.width()).min(24.0);
    let box_ = Rect::from_center_size(slot.center(), vec2(side, side));
    let page = |painter: &Painter| {
        let w = side * 0.62;
        let r = Rect::from_center_size(box_.center(), vec2(w, side * 0.84));
        let fold = w * 0.32;
        let points = vec![
            r.left_top(),
            pos2(r.right() - fold, r.top()),
            pos2(r.right(), r.top() + fold),
            r.right_bottom(),
            r.left_bottom(),
        ];
        painter.add(egui::Shape::closed_line(points, stroke));
        painter.line_segment(
            [
                pos2(r.right() - fold, r.top()),
                pos2(r.right() - fold, r.top() + fold),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(r.right() - fold, r.top() + fold),
                pos2(r.right(), r.top() + fold),
            ],
            stroke,
        );
        r
    };
    match picture {
        Picture::Document => {
            page(painter);
        }
        Picture::Warning => {
            let w = side * 0.75;
            let top = box_.center().y - w * 0.46;
            let foot = box_.center().y + w * 0.46;
            let c = box_.center().x;
            painter.add(egui::Shape::closed_line(
                vec![
                    pos2(c, top),
                    pos2(c + w / 2.0, foot),
                    pos2(c - w / 2.0, foot),
                ],
                stroke,
            ));
            painter.line_segment([pos2(c, top + w * 0.3), pos2(c, foot - w * 0.27)], stroke);
            painter.circle_filled(pos2(c, foot - w * 0.13), stroke.width * 0.7, colour);
        }
        Picture::Computer => {
            let r = Rect::from_center_size(
                box_.center() - vec2(0.0, side * 0.08),
                vec2(side, side * 0.62),
            );
            painter.rect_stroke(r, 1.5, stroke, egui::StrokeKind::Middle);
            let foot = r.bottom() + side * 0.18;
            painter.vline(r.center().x, r.bottom()..=foot, stroke);
            painter.hline(
                (r.center().x - side * 0.2)..=(r.center().x + side * 0.2),
                foot,
                stroke,
            );
        }
        Picture::Folder => {
            let r = Rect::from_center_size(box_.center(), vec2(side, side * 0.72));
            let tab = r.width() * 0.38;
            let points = vec![
                r.left_bottom(),
                r.left_top(),
                pos2(r.left() + tab, r.top()),
                pos2(r.left() + tab + 3.0, r.top() + 3.0),
                pos2(r.right(), r.top() + 3.0),
                r.right_bottom(),
            ];
            painter.add(egui::Shape::closed_line(points, stroke));
            painter.hline(r.x_range(), r.top() + 6.0, stroke);
        }
        Picture::New => {
            let r = page(painter);
            let c = pos2(r.left(), r.bottom() - 1.0);
            painter.circle(c, 5.0, egui::Color32::TRANSPARENT, stroke);
            painter.line_segment([c - vec2(2.5, 0.0), c + vec2(2.5, 0.0)], stroke);
            painter.line_segment([c - vec2(0.0, 2.5), c + vec2(0.0, 2.5)], stroke);
        }
        Picture::Bring => {
            let r = page(painter);
            let y = r.center().y + 2.0;
            let tip = pos2(r.center().x + 2.0, y);
            painter.line_segment([pos2(r.left() - 5.0, y), tip], stroke);
            painter.line_segment([tip, tip + vec2(-3.0, -3.0)], stroke);
            painter.line_segment([tip, tip + vec2(-3.0, 3.0)], stroke);
        }
    }
}

/// openLab's own picture, the one the macOS app shows, read once.
fn app_icon(ctx: &egui::Context) -> Option<TextureHandle> {
    let id = egui::Id::unique("launcher app icon");
    if let Some(kept) = ctx.data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return kept;
    }
    let texture = decode_icon()
        .map(|image| ctx.load_texture("launcher app icon", image, TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

const ICON_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../mac/openLab/Assets.xcassets/AppIcon.appiconset/icon-128.png"
));

/// The picture's pixels; none for a file not in 8-bit RGBA, so nothing in it can panic this.
fn decode_icon() -> Option<ColorImage> {
    let decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let (w, h) = (info.width as usize, info.height as usize);
    let pixels = buffer.get(..w.checked_mul(h)?.checked_mul(4)?)?;
    Some(ColorImage::from_rgba_unmultiplied([w, h], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app's picture is read whole.
    #[test]
    fn the_apps_picture_is_read() {
        let image = decode_icon().unwrap();
        assert_eq!(image.resolution(), [128, 128]);
    }
}
