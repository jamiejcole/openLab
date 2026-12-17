// SPDX-License-Identifier: GPL-3.0-or-later

//! The top of the window: the GO button, the cue standing by and its notes.

use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Margin, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, vec2,
};
use openlab_core::Cue;

use super::actions::Action;
use super::inspector::{Chosen, basics};
use super::window::View;
use crate::{cues, strings};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let show_mode = view.doc.show_mode();
    let window = ui.ctx().content_rect().size();
    let share = if show_mode {
        vec2(0.12, 0.13)
    } else {
        vec2(0.08, 0.1)
    };
    let size = vec2(
        (window.x * share.x).clamp(88.0, 220.0),
        (window.y * share.y).clamp(62.0, 150.0),
    );
    let doc = view.doc;
    let store = &doc.store;
    let standby = store.playhead(view.win.list).and_then(|id| store.cue(id));
    // Notes being typed stay those of their cue, whatever stands by meanwhile.
    let noted = view
        .win
        .inspector
        .typing_for(NOTES_FIELD)
        .and_then(|id| store.cue(id))
        .or(standby);
    ui.horizontal_top(|ui| {
        go(ui, view, size);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            let width = ui.available_width();
            standing_by(ui, view, standby, width, (size.y * 0.42).max(26.0));
            ui.add_space(2.0);
            let left = (size.y - (size.y * 0.42).max(26.0) - 8.0).max(24.0);
            notes(ui, view, noted, width, left, show_mode);
        });
    });
}

/// The notes field here: apart from the inspector's, which may be open on the same cue.
const NOTES_FIELD: &str = "Notes of the cue standing by";

fn go(ui: &mut Ui, view: &mut View<'_>, size: egui::Vec2) {
    let look = view.look;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let on = view.bound;
    response.widget_info(|| WidgetInfo::labeled(Role::Button, on, strings::action(Action::Go)));
    let blocked = view.win.flash_until > view.now;
    let protected = view.doc.store.go_protected;
    let edge = if !on {
        look.dim
    } else if protected || blocked {
        look.red
    } else {
        look.green
    };
    let fill = if blocked {
        look.red
    } else if response.is_pointer_button_down_on() {
        look.go.gamma_multiply(0.7)
    } else {
        look.go
    };
    let painter = ui.painter();
    painter.rect(rect, 5.0, fill, Stroke::new(3.0, edge), StrokeKind::Inside);
    let font = FontId::proportional((size.y * 0.5).min(size.x * 0.36));
    let text = if on { look.on_go } else { look.dim };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        strings::action(Action::Go),
        font,
        text,
    );
    // On the press, not the release: GO is when the finger goes down.
    if on && response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        view.act(Action::Go);
    } else if on && response.clicked() && !ui.input(|i| i.pointer.any_released()) {
        // A screen reader's press has no pointer.
        view.act(Action::Go);
    }
}

fn standing_by(ui: &mut Ui, view: &View<'_>, cue: Option<&Cue>, width: f32, height: f32) {
    let look = view.look;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, look.bar);
    let store = &view.doc.store;
    let (text, colour) = match cue {
        Some(cue) => (cues::title(store, cue), look.text),
        None => (strings::NOTHING_STANDING_BY.to_owned(), look.dim),
    };
    let broken = cue.is_some_and(|c| !store.problems(c.id).is_empty());
    let colour = if broken { look.red } else { colour };
    let font = FontId::proportional((height * 0.5).min(24.0));
    super::cue_list::clipped(
        ui.painter(),
        rect.shrink2(vec2(8.0, 0.0)),
        0.0,
        &text,
        &font,
        colour,
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
    if let Some(cue) = cue
        && let Some(detail) = super::cue_list::state_detail(store, cue.id)
    {
        response.on_hover_text(detail);
    }
}

fn notes(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: Option<&Cue>,
    width: f32,
    height: f32,
    show_mode: bool,
) {
    let look = view.look;
    let frame = |fill: Color32| {
        Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, look.line))
            .corner_radius(3.0)
            .inner_margin(Margin::symmetric(6, 2))
    };
    match cue {
        Some(cue) if !show_mode => {
            let cue = Chosen::one(&cue);
            basics::notes(ui, view, cue, width - 2.0, height, NOTES_FIELD);
        }
        _ => {
            let text = cue.map_or("", |c| c.notes.as_str());
            let size = if show_mode { 17.0 } else { 13.0 };
            frame(look.well).show(ui, |ui| {
                ui.set_min_size(vec2(width - 14.0, height - 6.0));
                ui.set_max_height(height - 6.0);
                egui::ScrollArea::vertical()
                    .id_salt("show-notes")
                    .max_height(height - 6.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| ui.label(RichText::new(text).size(size)));
            });
        }
    }
}
