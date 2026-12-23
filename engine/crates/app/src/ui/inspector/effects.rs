// SPDX-License-Identifier: GPL-3.0-or-later

//! The Audio FX tab, as the macOS app's: a column that adds effects beside the cue's effects as
//! rows in the order the sound goes through them. The rows are also the Fade's tab's, and as tiles
//! side by side an output's in the patch editor.

use eframe::egui::{
    self, Color32, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use openlab_core::{Cue, Effect, EffectCatalogue, EffectEdit, EffectId, EffectKind, Medium};

use super::Chosen;
use crate::effects::{self, Holder};
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Bezel, Button, Size, Tick};
use crate::ui::effect_window;
use crate::ui::settings::{Along, dropped_at};
use crate::ui::window::View;

/// The column that adds effects.
const ADD_WIDTH: f32 = 210.0;
const ROW: f32 = 28.0;
const GAP: f32 = 5.0;
const INSET: f32 = 5.0;
/// A tile's height, and its least width (its three buttons side by side) and its most.
const TILE: f32 = 46.0;
const TILE_LEAST: f32 = 104.0;
const TILE_MOST: f32 = 168.0;
const NOTE: f32 = 14.0;

/// How the effects are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// One under the other, the full width each.
    Rows,
    /// Side by side, the name under the buttons.
    Tiles,
}

/// The outlined list and how it is used.
pub struct Area<'a> {
    pub shape: Shape,
    pub height: f32,
    pub locked: bool,
    pub reorder: bool,
    /// Said in the middle while there are no effects.
    pub empty: &'a str,
    /// Said over tiles that are not used now, which are dimmed: the short words and the whole.
    pub unused: Option<(&'a str, &'a str)>,
}

/// One row of the list.
pub struct Row<'a> {
    pub id: EffectId,
    pub title: String,
    /// The effect as a screen reader names it: with its output's name where several outputs'
    /// effects are on view.
    pub spoken: String,
    pub on: bool,
    pub can_edit: bool,
    pub can_tick: bool,
    pub can_remove: bool,
    pub trouble: Option<&'a str>,
}

/// The row of an effect that can be edited; `owner` names its output.
pub fn row(effect: &Effect, owner: Option<&str>) -> Row<'static> {
    let known = effect.kind().is_some();
    let title = effects::title(effect);
    Row {
        id: effect.id,
        spoken: owner.map_or_else(|| title.clone(), |o| words::of_output(&title, o)),
        title,
        on: effect.on,
        can_edit: known,
        can_tick: true,
        can_remove: true,
        trouble: (!known).then_some(words::MISSING),
    }
}

/// What was done in the list this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open(EffectId),
    Tick(EffectId, bool),
    Remove(EffectId),
    Move(EffectId, usize),
}

/// Carries out what was done in the list of `holder`'s effects.
pub fn carry_out(view: &mut View<'_>, holder: Holder, act: Act) {
    let edit = match act {
        Act::Open(id) => return effect_window::open(view, holder, id),
        Act::Tick(id, value) => EffectEdit::SetOn { id, value },
        Act::Remove(id) => EffectEdit::Remove { id },
        Act::Move(id, index) => EffectEdit::Move { id, index },
    };
    view.edit(holder.edit(edit));
}

/// The cue's effects with the edits not answered yet.
pub fn current(view: &View<'_>, cue: &Cue) -> Vec<Effect> {
    effects::of(&view.win.sent.cue(view.out, cue))
}

/// The cue's own tab.
pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let list = current(view, cue);
    let locked = view.doc.show_mode();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(ADD_WIDTH, height), column, |ui| {
            ui.set_width(ADD_WIDTH);
            ui.spacing_mut().item_spacing.y = 10.0;
            let menu = AddMenu {
                width: ADD_WIDTH,
                size: Size::Regular,
                locked,
                owner: None,
            };
            add_menu(ui, view, Holder::Cue(cue.id), list.len(), &menu);
            let font = FontId::proportional(11.0);
            let look = view.look;
            ui.add(
                egui::Label::new(
                    egui::RichText::new(words::HELP)
                        .font(font)
                        .color(look.label_dim),
                )
                .wrap(),
            );
        });
        let rows: Vec<Row<'_>> = list.iter().map(|e| row(e, None)).collect();
        let area = Area {
            shape: Shape::Rows,
            height,
            locked,
            reorder: true,
            empty: words::NONE,
            unused: None,
        };
        if let Some(act) = rows_area(ui, view, &rows, &area) {
            carry_out(view, Holder::Cue(cue.id), act);
        }
    });
}

/// How an add menu is drawn; `owner` names the output it is for.
pub struct AddMenu<'a> {
    pub width: f32,
    pub size: Size,
    pub locked: bool,
    pub owner: Option<&'a str>,
}

/// The pull-down that adds an effect at its defaults and opens its window.
/// `count`: how many effects `holder` has.
pub fn add_menu(
    ui: &mut Ui,
    view: &mut View<'_>,
    holder: Holder,
    count: usize,
    menu: &AddMenu<'_>,
) {
    let (kinds, most) =
        view.doc
            .store
            .effects
            .as_ref()
            .map_or((Vec::new(), 0), |c: &EffectCatalogue| {
                let sound = c.kinds.iter().filter(|k| k.medium == Medium::Sound);
                let most = match holder {
                    Holder::Cue(_) => c.max_per_cue,
                    Holder::Output(..) => c.max_per_output,
                };
                (sound.map(|k| k.kind).collect(), most)
            });
    let full = !kinds.is_empty() && count >= most;
    let enabled = !menu.locked && !full && !kinds.is_empty();
    let mut picked: Option<EffectKind> = None;
    let button = ui
        .add_enabled_ui(enabled, |ui| {
            ctl::popup(ui, words::ADD, Some(menu.width), menu.size, true, |ui| {
                ctl::menu_rows(ui);
                ui.set_min_width(menu.width - ui.spacing().menu_margin.sum().x);
                for &kind in &kinds {
                    if ui.button(words::kind(kind)).clicked() {
                        picked = Some(kind);
                    }
                }
            })
            .0
        })
        .inner;
    if let Some(owner) = menu.owner {
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, words::add_to(owner))
        });
    }
    if full {
        button.on_disabled_hover_text(match menu.owner {
            Some(_) => words::output_full(most),
            None => words::full(most),
        });
    }
    if let Some(kind) = picked {
        let effect = Effect::new(EffectId(uuid::Uuid::new_v4()), kind);
        let id = effect.id;
        view.edit(holder.edit(EffectEdit::Add {
            index: count,
            effect,
        }));
        effect_window::open(view, holder, id);
    }
}

/// The outlined list, as wide as what is left.
pub fn rows_area(ui: &mut Ui, view: &View<'_>, rows: &[Row<'_>], of: &Area<'_>) -> Option<Act> {
    let look = view.look;
    let empty = of.empty;
    let (area, said) =
        ui.allocate_exact_size(vec2(ui.available_width(), of.height), Sense::hover());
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
    let mut inside = area.shrink(1.0);
    if let Some((short, whole)) = of.unused {
        said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, whole));
        said.on_hover_text(whole);
        let room = inside.width() - 2.0 * INSET;
        let note = ctl::truncated(ui, short, Size::Small, room, look.label_dim);
        let at = pos2(
            inside.left() + INSET,
            inside.top() + 4.0 + (NOTE - note.size().y) / 2.0,
        );
        ui.painter().galley(at.round(), note, look.label_dim);
        inside.min.y += 4.0 + NOTE;
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(inside));
    child.set_clip_rect(inside.intersect(ui.clip_rect()));
    let scroll = match of.shape {
        Shape::Rows => ScrollArea::vertical(),
        Shape::Tiles => ScrollArea::horizontal(),
    };
    scroll
        .id_salt("effect-list")
        .auto_shrink(false)
        .show(&mut child, |ui| {
            let rects = match of.shape {
                Shape::Rows => row_rects(ui, rows.len()),
                Shape::Tiles => tile_rects(ui, rows.len(), inside.height()),
            };
            let movable = of.reorder && !of.locked && rows.len() > 1;
            let mut moving = None;
            for (i, (row, rect)) in rows.iter().zip(&rects).enumerate() {
                let id = ui.scope_id().with(("effect", row.id.0));
                let held = movable.then(|| {
                    let held = ui.interact(*rect, id, Sense::drag());
                    let enabled = ui.is_enabled();
                    let title = row.spoken.clone();
                    held.widget_info(move || {
                        egui::WidgetInfo::labeled(egui::Role::ListItem, enabled, &title)
                    });
                    held
                });
                let dragged = held.as_ref().is_some_and(egui::Response::dragged);
                if let Some(held) = held.filter(|h| h.dragged() || h.drag_stopped()) {
                    moving = Some((i, row.id, held));
                }
                let ui = &mut ctl::keyed(ui, row.id.0);
                if let Some(a) = draw_row(ui, view, row, *rect, of, dragged) {
                    act = Some(a);
                }
                if of.shape == Shape::Tiles && ctl::tabbed_into(ui, *rect) {
                    ui.scroll_to_rect(*rect, None);
                }
            }
            let along = match of.shape {
                Shape::Rows => Along::Down,
                Shape::Tiles => Along::Across,
            };
            // A press on a row's button is the button's, though the rows moved under it.
            if act.is_none()
                && let Some((from, id, held)) = moving
                && let Some(to) = dropped_at(ui, &held, &rects, from, along)
            {
                act = Some(Act::Move(id, to));
            }
        });
    act
}

/// The places of `count` rows, one under the other.
fn row_rects(ui: &mut Ui, count: usize) -> Vec<Rect> {
    let tall = count as f32 * (ROW + GAP) - GAP + 2.0 * INSET;
    let (content, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
    (0..count)
        .map(|i| {
            let top = content.top() + INSET + i as f32 * (ROW + GAP) - 1.0;
            Rect::from_min_size(
                pos2(content.left() + INSET - 1.0, top),
                vec2(content.width() - 2.0 * INSET + 2.0, ROW),
            )
        })
        .collect()
}

/// The places of `count` tiles side by side, over the middle of `height`: they share the width,
/// and scroll where that leaves one less than its buttons take.
fn tile_rects(ui: &mut Ui, count: usize, height: f32) -> Vec<Rect> {
    let many = count as f32;
    let room = ui.available_width() - 2.0 * INSET + GAP;
    let wide = (room / many - GAP).clamp(TILE_LEAST, TILE_MOST).floor();
    let all = many * (wide + GAP) - GAP + 2.0 * INSET;
    let (content, _) = ui.allocate_exact_size(vec2(all, height), Sense::hover());
    let top = (content.center().y - TILE / 2.0).round();
    (0..count)
        .map(|i| {
            let left = content.left() + INSET + i as f32 * (wide + GAP);
            Rect::from_min_size(pos2(left, top), vec2(wide, TILE))
        })
        .collect()
}

fn draw_row(
    ui: &mut Ui,
    view: &View<'_>,
    row: &Row<'_>,
    rect: Rect,
    of: &Area<'_>,
    dragged: bool,
) -> Option<Act> {
    // A tile scrolled out sideways is drawn too, for Tab to come to it.
    if of.shape == Shape::Rows && !ui.is_rect_visible(rect) {
        return None;
    }
    let look = view.look;
    let locked = of.locked;
    // The line of the buttons: the whole row, or a tile's upper part.
    let line = match of.shape {
        Shape::Rows => rect.shrink2(vec2(8.0, 0.0)),
        Shape::Tiles => Rect::from_min_size(
            rect.min + vec2(6.0, 3.0),
            vec2(rect.width() - 12.0, Size::Small.height()),
        ),
    };
    let fade = |alpha: f32| -> Color32 {
        let base = if look.dark {
            Color32::WHITE
        } else {
            Color32::BLACK
        };
        base.gamma_multiply(if dragged { alpha / 2.0 } else { alpha })
    };
    ui.painter().rect_filled(rect, 4, fade(0.085));
    ui.painter()
        .rect_stroke(rect, 4, Stroke::new(1.0, fade(0.18)), StrokeKind::Inside);
    let mut act = None;
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(line)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui_row = &mut inner;
    ui_row.spacing_mut().item_spacing.x = 8.0;
    let tick = ui_row
        .add_enabled_ui(!locked && row.can_tick, |ui| {
            let tick = if row.on { Tick::On } else { Tick::Off };
            let response = ctl::check(ui, tick, "", Size::Regular);
            let (enabled, on) = (ui.is_enabled(), row.on);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::CheckBox,
                    enabled,
                    on,
                    words::row_on(&row.spoken),
                )
            });
            response
        })
        .inner;
    if tick.clicked() {
        act = Some(Act::Tick(row.id, !row.on));
    }
    let open = ui_row
        .add_enabled_ui(row.can_edit, |ui| {
            let response = Button::new(words::OPEN).size(Size::Small).show(ui);
            let enabled = ui.is_enabled();
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled, words::row_edit(&row.spoken))
            });
            response
        })
        .inner;
    if open.clicked() {
        act = Some(Act::Open(row.id));
    }
    // The name shortens; the remove button stays at the end of its line.
    let side = 16.0;
    let cross = Rect::from_center_size(
        pos2(line.right() - side / 2.0, line.center().y),
        vec2(side, side),
    );
    let (left, room, middle) = match of.shape {
        Shape::Rows => {
            let left = ui_row.cursor().left();
            (left, cross.left() - 8.0 - left, rect.center().y)
        }
        Shape::Tiles => (
            line.left(),
            line.width(),
            (line.bottom() + rect.bottom()) / 2.0 - 1.0,
        ),
    };
    let room = room.max(0.0);
    let ink = if row.can_edit && of.unused.is_none() {
        look.text
    } else {
        look.label_dim
    };
    if of.shape == Shape::Tiles {
        // A tile cuts most names short.
        let name = Rect::from_min_max(pos2(rect.left(), line.bottom()), rect.max);
        let whole = match row.trouble {
            Some(trouble) => format!("{} \u{2013} {trouble}", row.title),
            None => row.title.clone(),
        };
        let id = ui_row.scope_id().with("name");
        ui_row
            .interact(name, id, Sense::hover())
            .on_hover_text(whole);
    }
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
    let at = pos2(left, middle - galley.size().y / 2.0).round();
    ctl::crisp(ui_row).galley(at, galley, ink);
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
                    words::row_remove(&row.spoken),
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
