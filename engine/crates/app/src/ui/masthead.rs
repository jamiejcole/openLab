// SPDX-License-Identifier: GPL-3.0-or-later

//! The top of the window: the GO button, the cue standing by and its notes.

use eframe::egui::{
    self, Align2, Color32, FontId, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2,
};
use openlab_core::Cue;

use super::actions::Action;
use super::inspector::{Chosen, basics};
use super::styled_text::Draw;
use super::window::View;
use crate::styled::Words;
use crate::{cues, strings};

/// The GO area's sizes for a window of `window` points: the macOS app's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub go: egui::Vec2,
    pub go_font: f32,
    pub standby_font: f32,
    pub notes_font: f32,
    /// The standing-by box's height.
    pub standby_box: f32,
    /// The whole area's height.
    pub height: f32,
}

/// The standing-by line's size and the notes box's height, outside Show Mode; Show Mode makes
/// the line twice as large and the notes 1.7 times.
const STANDBY_FONT: f32 = 22.0;
const NOTES_FONT: f32 = 13.0;
const NOTES_HEIGHT: f32 = 44.0;
/// The room round the area's row, between the button and the boxes, and between the boxes.
const SIDE: f32 = 12.0;
const TOP: f32 = 10.0;
const GAP: f32 = 12.0;
const BOX_GAP: f32 = 6.0;
/// The letters kept of the list's name GO is on where its cue leaves it no room.
const LIST_NAME_LEAST: usize = 3;
/// The standing-by box's text inset.
const INSET: egui::Vec2 = vec2(6.0, 3.0);

impl Metrics {
    pub fn of(show_mode: bool, window: egui::Vec2) -> Self {
        let share = if show_mode {
            vec2(0.12, 0.13)
        } else {
            vec2(0.07, 0.09)
        };
        let go = vec2(
            (window.x * share.x).round().max(80.0),
            (window.y * share.y).round().max(56.0),
        );
        let (standby_font, notes_font, notes_height) = if show_mode {
            (STANDBY_FONT * 2.0, NOTES_FONT * 1.7, NOTES_HEIGHT * 1.7)
        } else {
            (STANDBY_FONT, NOTES_FONT, NOTES_HEIGHT)
        };
        // The Mac sizes the area for a line 1.25 times the font, but the box itself is as tall as
        // the system font's line (1.2 times its size) and its insets; the notes take the rest.
        let standby_line = (standby_font * 1.25).ceil() + 2.0 * INSET.y;
        let standby_box = (standby_font * 1.2).round() + 2.0 * INSET.y;
        let column = standby_line + BOX_GAP + notes_height.round();
        let tall = go.y.max(column);
        Self {
            go: vec2(go.x, tall),
            go_font: (go.y * 0.5).min(go.x * 0.4),
            standby_font,
            notes_font: notes_font.round(),
            standby_box,
            height: tall + 2.0 * TOP,
        }
    }
}

/// Whether the window shows the masthead: as its toggle asks, and never over a cart in Show Mode (a
/// cart has no playhead to stand by; QLab 5, manual p. 136).
pub fn shown(view: &View<'_>) -> bool {
    let cart = view
        .doc
        .store
        .list(view.win.list)
        .is_some_and(|l| l.is_cart());
    view.win.layout.masthead && !(cart && view.doc.show_mode())
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let show_mode = view.doc.show_mode();
    // The window's inside below its menu bar, as the Mac's content view.
    let window = ui.ctx().content_rect().size() - vec2(0.0, super::window::MENU_BAR);
    let m = Metrics::of(show_mode, window);
    let doc = view.doc;
    let store = &doc.store;
    // GO can be on another list than the one shown: the line says what GO starts, and where.
    let standby = store
        .playhead(store.go_from(view.win.list))
        .and_then(|id| store.cue(id));
    // Notes being typed stay those of their cue, whatever stands by meanwhile.
    let noted = view
        .win
        .inspector
        .typing_for(NOTES_FIELD)
        .and_then(|id| store.cue(id))
        .or(standby);
    let whole = ui.max_rect();
    let area = egui::Rect::from_min_size(whole.min, vec2(whole.width(), m.height));
    ui.allocate_rect(area, Sense::hover());
    let go_rect = egui::Rect::from_min_size(area.min + vec2(SIDE, TOP), m.go);
    // A cart has no playhead: its GO reads Preview and starts the selected tiles (in Show Mode the
    // window shows no masthead over a cart: `shown`).
    let cart = store.list(view.win.list).is_some_and(|l| l.is_cart());
    let right = egui::Rect::from_min_max(
        egui::pos2(go_rect.right() + GAP, go_rect.top()),
        egui::pos2(area.right() - SIDE, go_rect.bottom()),
    );
    go(ui, view, go_rect, m.go_font, cart);
    if right.width() < 1.0 {
        return;
    }
    let standby_rect = egui::Rect::from_min_size(right.min, vec2(right.width(), m.standby_box));
    let notes_rect = egui::Rect::from_min_max(
        egui::pos2(right.left(), standby_rect.bottom() + BOX_GAP),
        right.max,
    );
    super::remote_strip::as_last_seen(ui, view, |ui, view| {
        standing_by(ui, view, standby, standby_rect, m.standby_font);
        notes(ui, view, noted, notes_rect, m.notes_font);
    });
}

/// The notes field here: apart from the inspector's, which may be open on the same cue.
pub(super) const NOTES_FIELD: &str = "Notes of the cue standing by";

fn go(ui: &mut Ui, view: &mut View<'_>, rect: egui::Rect, font: f32, cart: bool) {
    let look = view.look;
    let response = ui.interact(rect, ui.scope_id().with("go"), Sense::click());
    view.win.go_button = rect;
    let on = view.bound && view.doc.control_refusal().is_none();
    // Blue, and with a word of its own, while it auditions: what it plays is a try. A cart's Preview
    // is one either way.
    let auditions = view.doc.store.always_audition();
    let title = if cart {
        strings::PREVIEW
    } else if auditions {
        strings::GO_TRY
    } else {
        strings::action(Action::Go)
    };
    let store = &view.doc.store;
    let shown = view.win.list;
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Button, on, title);
        if !cart {
            // What a press fires, read as it stands now: GO's list may not be the one shown.
            let cue = store.playhead(store.go_from(shown));
            let cue = cue.and_then(|id| store.cue(id));
            let cue = cue.map(|c| cues::title(store, c));
            let cue = cue.as_deref().unwrap_or(strings::NOTHING_STANDING_BY);
            let said = strings::spoken::go(strings::action(Action::Go), cue);
            info.label = Some(said);
        }
        info.current_text_value = auditions.then(|| strings::AUDITIONING.to_owned());
        info
    });
    let blocked = view.win.flash_until > view.now;
    let protected = view.doc.store.go_protected;
    let painter = ui.painter();
    // A GO the protection held back: a red flash round the button.
    if blocked {
        painter.rect_filled(rect.expand(8.0), 14.0, look.red.gamma_multiply(0.9));
    }
    let (edge, width) = if !on {
        (look.dim, 3.0)
    } else if protected {
        (look.red, 4.0)
    } else if auditions {
        (look.go_audition_edge, 3.0)
    } else {
        (look.green, 3.0)
    };
    let face = if auditions { look.go_audition } else { look.go };
    let fill = if response.is_pointer_button_down_on() {
        face.gamma_multiply(0.7)
    } else {
        face
    };
    painter.rect(
        rect,
        4.0,
        fill,
        Stroke::new(width, edge),
        StrokeKind::Inside,
    );
    let text = if on { look.on_go } else { look.dim };
    // A longer word than GO is set smaller until it fits inside the button's edge, as the Mac's.
    let mut size = font;
    let room = rect.width() - 16.0;
    while size > 9.0
        && painter
            .layout_no_wrap(title.to_owned(), FontId::proportional(size), text)
            .size()
            .x
            > room
    {
        size -= 1.0;
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(size),
        text,
    );
    // On the press, not the release: GO is when the finger goes down.
    if on && response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        view.act(Action::Go);
    } else if on && super::spoken::pressed(ui, &response) {
        // A screen reader's press has no pointer.
        view.act(Action::Go);
    }
    if auditions {
        response.on_hover_text(strings::GO_AUDITIONS);
    }
}

/// The box under GO's top that names the cue standing by.
fn standing_by(ui: &mut Ui, view: &View<'_>, cue: Option<&Cue>, rect: egui::Rect, font: f32) {
    let look = view.look;
    let response = ui.interact(rect, ui.scope_id().with("standing-by"), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, box_fill(&look));
    let store = &view.doc.store;
    let text = match cue {
        Some(cue) => cues::title(store, cue),
        None => strings::NOTHING_STANDING_BY.to_owned(),
    };
    let cell = rect.shrink2(INSET);
    let elsewhere = store.go_elsewhere(view.win.list);
    let (text, (shown, font), ink) = match elsewhere {
        Some(list) => (
            strings::standby_elsewhere(list, &text),
            fitted_elsewhere(ui.painter(), list, &text, cell.width(), font),
            look.caution,
        ),
        None => (text.clone(), (text, line_font(font)), look.text),
    };
    super::cue_list::clipped(ui.painter(), cell, 0.0, &shown, &font, ink);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
    if let Some(list) = elsewhere {
        response.on_hover_text(strings::go_elsewhere(list));
    } else if let Some(cue) = cue
        && let Some(detail) = super::cue_list::state_detail(store, cue.id)
    {
        response.on_hover_text(detail);
    }
}

/// The line while GO is on another list and its font, for a room `width` wide. The cue GO fires is what
/// must be read, its number first: the list's name is cut in the middle to what the cue leaves it, down
/// to its ends; then the line is set smaller, down to its size outside Show Mode.
fn fitted_elsewhere(
    painter: &egui::Painter,
    list: &str,
    cue: &str,
    width: f32,
    size: f32,
) -> (String, FontId) {
    // A point to spare: the line laid out whole is rounded up.
    let width = width - 1.0;
    let wide = |text: String, font: &FontId| {
        painter
            .layout_no_wrap(text, font.clone(), Color32::WHITE)
            .size()
            .x
    };
    let least =
        strings::standby_elsewhere(&super::warnings::middle_cut(list, LIST_NAME_LEAST), cue);
    let mut size = size;
    while size > STANDBY_FONT && wide(least.clone(), &line_font(size)) > width {
        size = (size - 1.0).max(STANDBY_FONT);
    }
    let font = line_font(size);
    let rest = wide(strings::standby_elsewhere("", cue), &font);
    let name = super::controls::middle_cut(painter, list, width - rest, &font);
    let line = if name.chars().count() < LIST_NAME_LEAST {
        least
    } else {
        strings::standby_elsewhere(&name, cue)
    };
    (line, font)
}

/// The standing-by line's font at a size.
fn line_font(size: f32) -> FontId {
    if size >= 20.0 {
        super::theme::display(size)
    } else {
        FontId::proportional(size)
    }
}

/// The boxes' fill: a grey a step off the window.
fn box_fill(look: &super::theme::Look) -> Color32 {
    if look.dark {
        Color32::from_gray(77)
    } else {
        Color32::from_gray(230)
    }
}

fn notes(ui: &mut Ui, view: &mut View<'_>, cue: Option<&Cue>, rect: egui::Rect, font: f32) {
    let look = view.look;
    ui.painter().rect(
        rect.shrink(0.5),
        3.0,
        box_fill(&look),
        Stroke::new(1.0, look.line),
        StrokeKind::Middle,
    );
    let inner = rect.shrink2(vec2(4.0, 3.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    // The box is the field: the text edit inside it draws no frame of its own.
    child.style_mut().override_font_id = Some(FontId::proportional(font));
    let visuals = child.visuals_mut();
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    visuals.text_edit_bg_color = Some(Color32::TRANSPARENT);
    for w in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        w.bg_stroke = Stroke::NONE;
    }
    child.spacing_mut().text_edit_width = inner.width();
    // A text edit's own margin is the button padding: the Mac's text sits 4 points in from the
    // box's inset and right under its top.
    child.spacing_mut().button_padding = vec2(3.5, 0.0);
    match cue {
        Some(cue) if !view.doc.notes_locked() => {
            let cue = Chosen::one(&cue);
            basics::notes(
                &mut child,
                view,
                cue,
                inner.width(),
                inner.height(),
                NOTES_FIELD,
            );
        }
        _ => {
            let words = cue.map(|c| Words::new(c.notes.as_str(), &c.notes_runs));
            // Where the field has them. No hint: it says that notes can be typed here.
            let at = inner.with_min_x(inner.left() + child.spacing().button_padding.x);
            child.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("show-notes")
                    .max_height(at.height())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(words) = words.filter(|w| !w.text.is_empty()) {
                            let draw = Draw::notes(font, look.text);
                            let galley = draw.galley(ui, &words, ui.available_width());
                            ui.label(galley);
                        }
                    });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_go_area_is_sized_as_the_macs() {
        // The Mac's default window: GO is as tall as the boxes beside it, its words sized by its
        // own share of the window.
        let m = Metrics::of(false, vec2(1200.0, 800.0));
        assert_eq!(m.go, vec2(84.0, 84.0));
        assert_eq!(m.standby_box, 32.0);
        assert_eq!(m.height, 104.0);
        assert!((m.go_font - 33.6).abs() < 1e-3);
        // Show Mode: a larger button, the line twice as large, the notes 1.7 times.
        let s = Metrics::of(true, vec2(1200.0, 800.0));
        assert_eq!(s.go, vec2(144.0, 142.0));
        assert_eq!(s.standby_font, 44.0);
        assert_eq!(s.notes_font, 22.0);
        // The least window keeps GO at its least.
        let least = Metrics::of(false, vec2(800.0, 500.0));
        assert_eq!(least.go.x, 80.0);
    }
}
