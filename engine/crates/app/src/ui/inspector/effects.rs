// SPDX-License-Identifier: GPL-3.0-or-later

//! The Audio FX tab, as the macOS app's: a column that adds effects beside the cue's effects as
//! rows in the order the sound goes through them. The rows and the add menu are also the Fade's
//! tab's and the Video FX tabs', and as tiles side by side an output's in the patch editor.

use eframe::egui::{
    self, Color32, FontId, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use openlab_core::{Cue, Effect, EffectEdit, EffectId, EffectKind, Medium};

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
/// What a row with something to say grows by where it is said under the name.
const SECOND_LINE: f32 = 16.0;
/// A tile's height, and its least width (its three buttons side by side) and its most; the line
/// over tiles that are not used.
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

impl Row<'_> {
    /// How high it is: in a list as narrow as one that chooses, what is wrong with it stands under
    /// its name, which leaves both room.
    fn height(&self, chooses: bool) -> f32 {
        if chooses && self.trouble.is_some() {
            ROW + SECOND_LINE
        } else {
            ROW
        }
    }

    /// The row of an effect that can be changed; `owner` names the output it is on.
    pub fn of(effect: &Effect, owner: Option<&str>) -> Self {
        let known = effect.kind().is_some();
        let title = effects::title(effect);
        Self {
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
}

/// How a list is drawn.
pub struct Area<'a> {
    pub shape: Shape,
    pub locked: bool,
    pub reorder: bool,
    /// What it says with no rows.
    pub empty: &'a str,
    pub height: f32,
    /// The controls of the chosen effect stand beside the list: a press on a row chooses it, and
    /// there is no button that opens a window.
    pub chooses: bool,
    pub chosen: Option<EffectId>,
    /// The effect just added: its row is brought into view.
    pub reveal: Option<EffectId>,
    /// Said over tiles that are not used now, which are dimmed: the short words and the whole.
    pub unused: Option<(&'a str, &'a str)>,
}

impl<'a> Area<'a> {
    /// One that is not locked, whose rows open windows and stay in their order.
    pub fn new(shape: Shape, empty: &'a str, height: f32) -> Self {
        Self {
            shape,
            locked: false,
            reorder: false,
            empty,
            height,
            chooses: false,
            chosen: None,
            reveal: None,
            unused: None,
        }
    }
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

/// Carries out what was done in the list of `holder`'s effects.
pub fn carry_out(view: &mut View<'_>, holder: Holder, act: Act) {
    let edit = match act {
        Act::Open(id) => return effect_window::open(view, holder, id),
        // The list's own user keeps which one is chosen.
        Act::Choose(_) => return,
        Act::Tick(id, value) => EffectEdit::SetOn { id, value },
        Act::Remove(id) => EffectEdit::Remove { id },
        Act::Move(id, index) => EffectEdit::Move { id, index },
    };
    view.edit(holder.edit(edit));
}

/// The cue's effects of `medium` with the edits not answered yet.
pub fn current(view: &View<'_>, cue: &Cue, medium: Medium) -> Vec<Effect> {
    effects::of(&view.win.sent.cue(view.out, cue), medium)
}

/// The cue's own tab.
pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let holder = Holder::Cue(cue.id, Medium::Sound);
    let list = current(view, cue, Medium::Sound);
    let locked = view.doc.edit_locked();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(vec2(ADD_WIDTH, height), column, |ui| {
            ui.set_width(ADD_WIDTH);
            ui.spacing_mut().item_spacing.y = 10.0;
            let menu = AddMenu::new(ADD_WIDTH);
            if let Some(id) = add_menu(ui, view, holder, list.len(), &menu) {
                effect_window::open(view, holder, id);
            }
            help(ui, view, words::HELP);
        });
        let rows: Vec<Row<'_>> = list.iter().map(|e| Row::of(e, None)).collect();
        let area = Area {
            locked,
            reorder: true,
            reveal: take_reveal(view, &rows),
            ..Area::new(Shape::Rows, words::NONE, height)
        };
        if let Some(act) = rows_area(ui, view, &rows, &area) {
            carry_out(view, holder, act);
        }
    });
}

/// The effect just added, once the list has its row.
pub fn take_reveal(view: &mut View<'_>, rows: &[Row<'_>]) -> Option<EffectId> {
    let added = &mut view.win.effect_windows.added;
    added.take_if(|id| rows.iter().any(|row| row.id == *id))
}

/// The dim words under the add menu.
pub fn help(ui: &mut Ui, view: &View<'_>, text: &str) {
    let text = egui::RichText::new(text)
        .font(FontId::proportional(11.0))
        .color(view.look.label_dim);
    ui.add(egui::Label::new(text).wrap());
}

/// How an add menu is drawn.
pub struct AddMenu<'a> {
    pub width: f32,
    pub size: Size,
    /// Off, though not in Show Mode: the effects are not used now.
    pub locked: bool,
    /// The output it is for, by name.
    pub owner: Option<&'a str>,
    /// What the button says while it is pointed at.
    pub tip: Option<&'a str>,
}

impl AddMenu<'_> {
    pub fn new(width: f32) -> Self {
        Self {
            width,
            size: Size::Regular,
            locked: false,
            owner: None,
            tip: None,
        }
    }
}

/// The pull-down that adds an effect at its defaults after the `count` that `holder` has: the one
/// added.
pub fn add_menu(
    ui: &mut Ui,
    view: &mut View<'_>,
    holder: Holder,
    count: usize,
    menu: &AddMenu<'_>,
) -> Option<EffectId> {
    let (kinds, most) = (view.doc.store.effects.as_ref()).map_or((Vec::new(), 0), |c| {
        let most = match holder {
            Holder::Cue(..) => c.max_per_cue,
            Holder::Output(..) => c.max_per_output,
        };
        (effects::offered(c, holder.medium()), most)
    });
    let full = !kinds.is_empty() && count >= most;
    let enabled = !menu.locked && !view.doc.edit_locked() && !full && !kinds.is_empty();
    let mut picked: Option<EffectKind> = None;
    let button = ui
        .add_enabled_ui(enabled, |ui| {
            ctl::popup(ui, words::ADD, Some(menu.width), menu.size, true, |ui| {
                ctl::menu_rows(ui);
                ui.set_min_width(menu.width - ui.spacing().menu_margin.sum().x);
                for &kind in &kinds {
                    if ui.add(ctl::menu_item(words::kind(kind))).clicked() {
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
        button.on_disabled_hover_text(match holder {
            Holder::Cue(..) => words::full(most),
            Holder::Output(..) => words::output_full(most),
        });
    } else if let Some(tip) = menu.tip {
        button.on_hover_text(tip);
    }
    let effect = Effect::new(EffectId(uuid::Uuid::new_v4()), picked?);
    let id = effect.id;
    let index = count;
    view.edit(holder.edit(EffectEdit::Add { index, effect }));
    view.win.effect_windows.added = Some(id);
    Some(id)
}

/// The line round a list or the controls beside it.
pub fn outline(ui: &Ui, area: Rect, line: Color32) {
    let line = Stroke::new(1.0, line);
    ui.painter()
        .rect_stroke(area.shrink(0.5), 4, line, StrokeKind::Middle);
}

/// Words in the middle of an outlined area with nothing in it.
pub fn say_empty(ui: &Ui, area: Rect, said: &egui::Response, words: &str, ink: Color32) {
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
    let room = (area.width() - 16.0).max(0.0);
    let note = ctl::truncated(ui, words, Size::Regular, room, ink);
    let at = area.center() - note.size() / 2.0;
    ui.painter().galley(at.round(), note, ink);
}

/// The outlined list, as wide as what is left.
pub fn rows_area(ui: &mut Ui, view: &View<'_>, rows: &[Row<'_>], drawn: &Area<'_>) -> Option<Act> {
    let (locked, empty, height) = (drawn.locked, drawn.empty, drawn.height);
    let look = view.look;
    let (area, said) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    outline(ui, area, look.line);
    if rows.is_empty() {
        say_empty(ui, area, &said, empty, look.label_dim);
        return None;
    }
    let mut act = None;
    let mut inside = area.shrink(1.0);
    if let Some((short, whole)) = drawn.unused {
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
    let scroll = match drawn.shape {
        Shape::Rows => ScrollArea::vertical(),
        Shape::Tiles => ScrollArea::horizontal(),
    };
    scroll
        .id_salt("effect-list")
        .auto_shrink(false)
        .show(&mut child, |ui| {
            let rects = match drawn.shape {
                Shape::Rows => row_rects(ui, rows, drawn.chooses),
                Shape::Tiles => tile_rects(ui, rows.len(), inside.height()),
            };
            let added = rows.iter().position(|row| Some(row.id) == drawn.reveal);
            if let Some(rect) = added.and_then(|i| rects.get(i)) {
                ui.scroll_to_rect(rect.expand(INSET), None);
            }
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
                    let title = row.spoken.clone();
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
                    shape: drawn.shape,
                    unused: drawn.unused.is_some(),
                };
                if let Some(a) = draw_row(ui, view, row, *rect, state) {
                    act = Some(a);
                }
                if drawn.shape == Shape::Tiles && ctl::tabbed_into(ui, *rect) {
                    ui.scroll_to_rect(*rect, None);
                }
            }
            let along = match drawn.shape {
                Shape::Rows => Along::Down,
                Shape::Tiles => Along::Across,
            };
            // A press on a row's button is the button's, though the rows moved under it.
            if matches!(act, None | Some(Act::Choose(_)))
                && let Some((from, id, held)) = moving
                && let Some(to) = dropped_at(ui, &held, &rects, from, along)
            {
                act = Some(Act::Move(id, to));
            }
        });
    act
}

/// The places of `rows`, one under the other.
fn row_rects(ui: &mut Ui, rows: &[Row<'_>], chooses: bool) -> Vec<Rect> {
    let heights = rows.iter().map(|r| r.height(chooses) + GAP);
    let tall = heights.sum::<f32>() - GAP + 2.0 * INSET;
    let (content, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
    let mut top = content.top() + INSET - 1.0;
    (rows.iter())
        .map(|row| {
            let high = row.height(chooses);
            let at = pos2(content.left() + INSET - 1.0, top);
            top += high + GAP;
            Rect::from_min_size(at, vec2(content.width() - 2.0 * INSET + 2.0, high))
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

#[derive(Clone, Copy)]
struct RowState {
    locked: bool,
    dragged: bool,
    chooses: bool,
    chosen: bool,
    shape: Shape,
    unused: bool,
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
        shape,
        unused,
    }: RowState,
) -> Option<Act> {
    // A tile scrolled out sideways is drawn too, for Tab to come to it.
    if shape == Shape::Rows && !ui.is_rect_visible(rect) {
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
    // The line of the buttons.
    let line = match shape {
        Shape::Rows => rect.with_max_y(rect.top() + ROW).shrink2(vec2(8.0, 0.0)),
        Shape::Tiles => Rect::from_min_size(
            rect.min + vec2(6.0, 3.0),
            vec2(rect.width() - 12.0, Size::Small.height()),
        ),
    };
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(line)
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
                    words::row_on(&row.spoken),
                )
            });
            response
        })
    };
    if tick(ui_row).inner.clicked() {
        act = Some(Act::Tick(row.id, !row.on));
    }
    let open = |ui_row: &mut Ui| {
        ui_row.add_enabled_ui(row.can_edit, |ui| {
            let response = Button::new(words::OPEN).size(Size::Small).show(ui);
            let enabled = ui.is_enabled();
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled, words::row_edit(&row.spoken))
            });
            response
        })
    };
    if !chooses && open(ui_row).inner.clicked() {
        act = Some(Act::Open(row.id));
    }
    // The name shortens; what is wrong stays readable and the remove button whole.
    let side = 16.0;
    let cross = Rect::from_center_size(
        pos2(line.right() - side / 2.0, line.center().y),
        vec2(side, side),
    );
    let ink = if row.can_edit && !unused {
        look.text
    } else {
        look.label_dim
    };
    if shape == Shape::Tiles {
        // On a line of its own, with as much of what is wrong as there is room for after it.
        let under = Rect::from_min_max(pos2(line.left(), line.bottom()), rect.max - vec2(6.0, 2.0));
        let name = ctl::truncated(ui_row, &row.title, Size::Regular, under.width(), ink);
        let top = |g: &egui::Galley| under.center().y - g.size().y / 2.0;
        let after = under.left() + name.size().x + 8.0;
        ctl::crisp(ui_row).galley(pos2(under.left(), top(&name)).round(), name, ink);
        let mut whole = row.title.clone();
        if let Some(trouble) = row.trouble {
            whole = format!("{whole} \u{2013} {trouble}");
            let room = under.right() - after;
            if room > 24.0 {
                let words = ctl::truncated(ui, trouble, Size::Small, room, look.caution);
                let at = pos2(after, top(&words)).round();
                ctl::crisp(ui).galley(at, words, look.caution);
            }
        }
        ui_row
            .interact(under, ui_row.scope_id().with("name"), Sense::hover())
            .on_hover_text(whole);
    } else {
        let left = ui_row.cursor().left();
        let mut room = (cross.left() - 8.0 - left).max(0.0);
        if let Some(trouble) = row.trouble {
            let whole = if chooses { rect.width() - 16.0 } else { room };
            let words = ctl::truncated(ui, trouble, Size::Small, whole.max(0.0), look.caution);
            let at = if chooses {
                pos2(rect.left() + 8.0, line.bottom() - 4.0)
            } else {
                room = (room - words.size().x - 8.0).max(0.0);
                pos2(left + room + 8.0, line.center().y - words.size().y / 2.0)
            };
            ctl::crisp(ui).galley(at.round(), words, look.caution);
        }
        let name = ctl::truncated(ui_row, &row.title, Size::Regular, room, ink);
        let at = pos2(left, line.center().y - name.size().y / 2.0).round();
        let cut = name.elided;
        ctl::crisp(ui_row).galley(at, name, ink);
        if cut {
            let over = line.with_min_x(left).with_max_x(left + room);
            ui_row
                .interact(over, ui_row.scope_id().with("name"), Sense::hover())
                .on_hover_text(&row.title);
        }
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
