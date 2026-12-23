// SPDX-License-Identifier: GPL-3.0-or-later

//! The Audio FX tab, as the macOS app's: a column that adds effects beside the cue's effects as
//! rows in the order the sound goes through them. The rows and the add menu are also the Fade's
//! tab's and the Video FX tabs'.

use eframe::egui::{
    self, Color32, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use openlab_core::{Command, Cue, CueProperty, Effect, EffectCatalogue, EffectEdit, EffectId};
use openlab_core::{EffectKind, Medium};

use super::Chosen;
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Bezel, Button, Size, Tick};
use crate::ui::effect_window;
use crate::ui::settings::dropped_at;
use crate::ui::window::View;
use crate::{cues, effects};

/// The column that adds effects.
const ADD_WIDTH: f32 = 210.0;
const ROW: f32 = 28.0;
const GAP: f32 = 5.0;
const INSET: f32 = 5.0;

/// One row of the list.
pub struct Row<'a> {
    pub id: EffectId,
    pub title: String,
    pub on: bool,
    /// It has a box.
    pub has_tick: bool,
    pub can_edit: bool,
    pub can_tick: bool,
    pub can_remove: bool,
    pub trouble: Option<&'a str>,
}

impl Row<'_> {
    /// The row of one of a cue's own effects.
    pub fn own(effect: &Effect) -> Self {
        let known = effect.kind().is_some();
        Self {
            id: effect.id,
            title: effects::title(effect),
            on: effect.on,
            has_tick: true,
            can_edit: known,
            can_tick: true,
            can_remove: true,
            trouble: (!known).then_some(words::MISSING),
        }
    }
}

/// How a list is drawn.
pub struct Area<'a> {
    pub locked: bool,
    pub reorder: bool,
    /// What it says with no rows.
    pub empty: &'a str,
    pub height: f32,
    /// The controls of the chosen effect stand beside the list: a press on a row chooses it, and
    /// there is no button that opens a window.
    pub chooses: bool,
    pub chosen: Option<EffectId>,
}

/// What was done in the list this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open(EffectId),
    /// A row was pressed, in a list that chooses.
    Choose(EffectId),
    Tick(EffectId, bool),
    Remove(EffectId),
    Move(EffectId, usize),
}

/// An edit of `cue`'s effects of `medium`.
pub fn edit(cue: &Cue, medium: Medium, edit: EffectEdit) -> Command {
    cues::set(cue.id, CueProperty::EditEffects { list: medium, edit })
}

/// The cue's effects of `medium` with the edits not answered yet.
pub fn current(view: &View<'_>, cue: &Cue, medium: Medium) -> Vec<Effect> {
    effects::of(&view.win.sent.cue(view.out, cue), medium)
}

/// The cue's own tab.
pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let list = current(view, cue, Medium::Sound);
    let locked = view.doc.show_mode();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(ADD_WIDTH, height), column, |ui| {
            ui.set_width(ADD_WIDTH);
            ui.spacing_mut().item_spacing.y = 10.0;
            if let Some(id) = add_menu(ui, view, cue, Medium::Sound, list.len(), ADD_WIDTH) {
                effect_window::open(view, cue.id, id);
            }
            help(ui, view, words::HELP);
        });
        let rows: Vec<Row<'_>> = list.iter().map(Row::own).collect();
        let area = Area {
            locked,
            reorder: true,
            empty: words::NONE,
            height,
            chooses: false,
            chosen: None,
        };
        match rows_area(ui, view, &rows, &area) {
            Some(Act::Open(id)) => effect_window::open(view, cue.id, id),
            Some(act) => own_edit(view, cue, Medium::Sound, act),
            None => {}
        }
    });
}

/// Makes what was done to a row of one of the cue's own lists.
pub fn own_edit(view: &mut View<'_>, cue: &Cue, medium: Medium, act: Act) {
    let made = match act {
        Act::Tick(id, value) => EffectEdit::SetOn { id, value },
        Act::Remove(id) => EffectEdit::Remove { id },
        Act::Move(id, index) => EffectEdit::Move { id, index },
        Act::Open(_) | Act::Choose(_) => return,
    };
    view.edit(edit(cue, medium, made));
}

/// The dim words under the add menu.
pub fn help(ui: &mut Ui, view: &View<'_>, text: &str) {
    let text = egui::RichText::new(text)
        .font(FontId::proportional(11.0))
        .color(view.look.label_dim);
    ui.add(egui::Label::new(text).wrap());
}

/// The pull-down that adds an effect of `medium` at its defaults after the cue's `count`: the one
/// added.
pub fn add_menu(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    medium: Medium,
    count: usize,
    width: f32,
) -> Option<EffectId> {
    let (kinds, most) = view
        .doc
        .store
        .effects
        .as_ref()
        .map_or((Vec::new(), 0), |c: &EffectCatalogue| {
            (effects::offered(c, medium), c.max_per_cue)
        });
    let full = !kinds.is_empty() && count >= most;
    let enabled = !view.doc.show_mode() && !full && !kinds.is_empty();
    let mut picked: Option<EffectKind> = None;
    let button = ui
        .add_enabled_ui(enabled, |ui| {
            ctl::popup(ui, words::ADD, Some(width), Size::Regular, true, |ui| {
                ctl::menu_rows(ui);
                ui.set_min_width(width - ui.spacing().menu_margin.sum().x);
                for &kind in &kinds {
                    if ui.button(words::kind(kind)).clicked() {
                        picked = Some(kind);
                    }
                }
            })
            .0
        })
        .inner;
    if full {
        button.on_disabled_hover_text(words::full(most));
    }
    let effect = Effect::new(EffectId(uuid::Uuid::new_v4()), picked?);
    let id = effect.id;
    let index = count;
    view.edit(edit(cue, medium, EffectEdit::Add { index, effect }));
    Some(id)
}

/// The outlined list, as wide as what is left.
pub fn rows_area(ui: &mut Ui, view: &View<'_>, rows: &[Row<'_>], drawn: &Area<'_>) -> Option<Act> {
    let (locked, empty, height) = (drawn.locked, drawn.empty, drawn.height);
    let look = view.look;
    let (area, said) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_stroke(
        area.shrink(0.5),
        4,
        Stroke::new(1.0, look.line),
        StrokeKind::Middle,
    );
    if rows.is_empty() {
        said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, empty));
        let note = ctl::truncated(
            ui,
            empty,
            Size::Regular,
            (area.width() - 16.0).max(0.0),
            look.label_dim,
        );
        let at = area.center() - note.size() / 2.0;
        ui.painter().galley(at.round(), note, look.label_dim);
        return None;
    }
    let mut act = None;
    let inside = area.shrink(1.0);
    let mut child = ui.new_child(UiBuilder::new().max_rect(inside));
    child.set_clip_rect(inside.intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .id_salt("effect-list")
        .auto_shrink(false)
        .show(&mut child, |ui| {
            let count = rows.len() as f32;
            let tall = count * (ROW + GAP) - GAP + 2.0 * INSET;
            let (content, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
            let rects: Vec<Rect> = (0..rows.len())
                .map(|i| {
                    let top = content.top() + INSET + i as f32 * (ROW + GAP) - 1.0;
                    Rect::from_min_size(
                        pos2(content.left() + INSET - 1.0, top),
                        vec2(content.width() - 2.0 * INSET + 2.0, ROW),
                    )
                })
                .collect();
            let movable = drawn.reorder && !locked && rows.len() > 1;
            let mut moving = None;
            for (i, (row, rect)) in rows.iter().zip(&rects).enumerate() {
                let id = ui.scope_id().with(("effect", row.id.0));
                let chosen = drawn.chooses && drawn.chosen == Some(row.id);
                let held = (movable || drawn.chooses).then(|| {
                    let sense = match (movable, drawn.chooses) {
                        (true, true) => Sense::click_and_drag(),
                        (true, false) => Sense::drag(),
                        (false, _) => Sense::click(),
                    };
                    let held = ui.interact(*rect, id, sense);
                    let enabled = ui.is_enabled();
                    let title = row.title.clone();
                    let chooses = drawn.chooses;
                    held.widget_info(move || {
                        let role = egui::Role::ListItem;
                        if chooses {
                            egui::WidgetInfo::selected(role, enabled, chosen, &title)
                        } else {
                            egui::WidgetInfo::labeled(role, enabled, &title)
                        }
                    });
                    held
                });
                // As a list's rows, chosen as the button goes down.
                let pressed = held.as_ref().is_some_and(|h| {
                    let down = h.is_pointer_button_down_on();
                    h.clicked() || down && ui.input(|i| i.pointer.primary_pressed())
                });
                if drawn.chooses && pressed {
                    act = Some(Act::Choose(row.id));
                }
                let dragged = held.as_ref().is_some_and(egui::Response::dragged);
                if let Some(held) = held.filter(|h| movable && (h.dragged() || h.drag_stopped())) {
                    moving = Some((i, row.id, held));
                }
                let ui = &mut ctl::keyed(ui, row.id.0);
                let state = RowState {
                    locked,
                    dragged,
                    chooses: drawn.chooses,
                    chosen,
                };
                if let Some(a) = draw_row(ui, view, row, *rect, state) {
                    act = Some(a);
                }
            }
            // A press on a row's button is the button's, though the rows moved under it.
            if matches!(act, None | Some(Act::Choose(_)))
                && let Some((from, id, held)) = moving
                && let Some(to) = dropped_at(ui, &held, &rects, from)
            {
                act = Some(Act::Move(id, to));
            }
        });
    act
}

#[derive(Clone, Copy)]
struct RowState {
    locked: bool,
    dragged: bool,
    chooses: bool,
    chosen: bool,
}

fn draw_row(
    ui: &mut Ui,
    view: &View<'_>,
    row: &Row<'_>,
    rect: Rect,
    RowState {
        locked,
        dragged,
        chooses,
        chosen,
    }: RowState,
) -> Option<Act> {
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let look = view.look;
    let fade = |alpha: f32| -> Color32 {
        let base = if look.dark {
            Color32::WHITE
        } else {
            Color32::BLACK
        };
        base.gamma_multiply(if dragged { alpha / 2.0 } else { alpha })
    };
    ui.painter().rect_filled(rect, 4, fade(0.085));
    if chosen {
        let wash = look.accent.gamma_multiply(0.35);
        ui.painter().rect_filled(rect, 4, wash);
    }
    let edge = if chosen { look.accent } else { fade(0.18) };
    ui.painter()
        .rect_stroke(rect, 4, Stroke::new(1.0, edge), StrokeKind::Inside);
    let mut act = None;
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(8.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui_row = &mut inner;
    ui_row.spacing_mut().item_spacing.x = 8.0;
    let tick = |ui_row: &mut Ui| {
        ui_row.add_enabled_ui(!locked && row.can_tick, |ui| {
            let tick = if row.on { Tick::On } else { Tick::Off };
            let response = ctl::check(ui, tick, "", Size::Regular);
            let (enabled, on) = (ui.is_enabled(), row.on);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::CheckBox,
                    enabled,
                    on,
                    words::row_on(&row.title),
                )
            });
            response
        })
    };
    if row.has_tick && tick(ui_row).inner.clicked() {
        act = Some(Act::Tick(row.id, !row.on));
    }
    let open = |ui_row: &mut Ui| {
        ui_row.add_enabled_ui(row.can_edit, |ui| {
            let response = Button::new(words::OPEN).size(Size::Small).show(ui);
            let enabled = ui.is_enabled();
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled, words::row_edit(&row.title))
            });
            response
        })
    };
    if !chooses && open(ui_row).inner.clicked() {
        act = Some(Act::Open(row.id));
    }
    // The name shortens; the remove button stays at the row's end.
    let side = 16.0;
    let cross = Rect::from_center_size(
        pos2(rect.right() - 8.0 - side / 2.0, rect.center().y),
        vec2(side, side),
    );
    let removable = row.can_remove || !chooses;
    let end = if removable {
        cross.left() - 8.0
    } else {
        cross.right()
    };
    let left = ui_row.cursor().left();
    let room = (end - left).max(0.0);
    let ink = if row.can_edit {
        look.text
    } else {
        look.label_dim
    };
    let mut job = egui::text::LayoutJob::default();
    let font = |size| egui::TextFormat {
        font_id: FontId::proportional(size),
        ..Default::default()
    };
    job.append(
        &row.title,
        0.0,
        egui::TextFormat {
            color: ink,
            ..font(13.0)
        },
    );
    if let Some(trouble) = row.trouble {
        job.append(
            trouble,
            8.0,
            egui::TextFormat {
                color: look.caution,
                valign: egui::Align::Center,
                ..font(11.0)
            },
        );
    }
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = ctl::crisp(ui_row).layout_job(job);
    let at = pos2(left, rect.center().y - galley.size().y / 2.0).round();
    ctl::crisp(ui_row).galley(at, galley, ink);
    if !removable {
        return act;
    }
    let remove = ui_row
        .add_enabled_ui(!locked && row.can_remove, |ui| {
            let button = Button::icon("field-clear", words::REMOVE)
                .size(Size::Small)
                .bezel(Bezel::Borderless)
                .width(side)
                .height(side)
                .tint(look.label_dim);
            let response = ui.put(cross, |ui: &mut Ui| button.show(ui));
            let enabled = ui.is_enabled();
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    enabled,
                    words::row_remove(&row.title),
                )
            });
            response
        })
        .inner;
    if remove.on_hover_text(words::REMOVE).clicked() {
        act = Some(Act::Remove(row.id));
    }
    act
}
