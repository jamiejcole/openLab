// SPDX-License-Identifier: GPL-3.0-or-later

//! The patch editor's routing matrix: a strip over each device output (its fader, mute and solo,
//! level box and number), the main strip over the cue outputs' level boxes, and a row for each cue
//! output with its label, its level box, its meter and a box for each device output it can reach.
//! A crosspoint's box is lit with its level where the cue output reaches the device output and
//! empty where it does not; a double-click on it types a level.

use crate::ui::theme::semibold;
use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Rect, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::{LevelLimits, OutputPatch, PatchProperty, SILENCE_DB};

use super::State;
use crate::levels;
use crate::strings::settings as words;
use crate::ui::controls;
use crate::ui::matrix;
use crate::ui::theme::Look;

/// The matrix's measures, as the macOS app's: a row, the header over the rows, the label, level
/// and meter columns, and a crosspoint's column.
const ROW_H: f32 = 22.0;
const HEADER_H: f32 = 178.0;
const LABEL_W: f32 = 92.0;
const LEVEL_W: f32 = 45.0;
const METER_W: f32 = 20.0;
const CELL_W: f32 = 43.0;
const CROSS_X: f32 = LABEL_W + LEVEL_W + METER_W;
/// A strip's parts, top to bottom: the fader, the mute and solo toggles side by side, the level
/// box, the label, and the captions of the columns under it.
const FADER_Y: f32 = 4.0;
const FADER_H: f32 = 86.0;
const FADER_W: f32 = 20.0;
const TOGGLE_Y: f32 = 94.0;
const TOGGLE_H: f32 = 16.0;
const TOGGLE_W: f32 = 20.0;
const TOGGLE_GAP: f32 = 2.0;
const STRIP_BOX_Y: f32 = 114.0;
const STRIP_LABEL_Y: f32 = 138.0;
const CAPTION_Y: f32 = 156.0;
/// The text of a level box and of the header.
const LEVEL_FONT: f32 = 10.0;
const ROW_FONT: f32 = 11.0;

/// The Mac's medium face, for a strip's label.
fn medium(size: f32) -> FontId {
    FontId::proportional(size)
}

/// What the matrix shows of a patch.
pub(super) struct Matrix<'a> {
    pub patch: &'a OutputPatch,
    /// The columns drawn, and how many of them this device plays.
    pub columns: u32,
    pub usable: u32,
    /// The cue outputs a device output is reached from when the patch lists no crosspoint.
    pub mapped: &'a [u32],
    pub limits: LevelLimits,
    /// A cue output's peak while sound goes through it.
    pub peaks: &'a [f32],
}

/// The levels a crosspoint box shows: its level where it routes, nothing where it does not.
pub(super) fn crosses(matrix: &Matrix<'_>) -> BTreeMap<(u32, u32), f64> {
    let mut crosses = BTreeMap::new();
    for o in 0..matrix.patch.outputs.len() as u32 {
        for d in 0..matrix.columns {
            let db = match matrix.patch.crosspoint(o, d) {
                Some(db) if db <= SILENCE_DB => None,
                Some(db) => Some(db),
                None => (matrix.mapped.get(o as usize) == Some(&d)).then_some(0.0),
            };
            if let Some(db) = db {
                crosses.insert((o, d), db);
            }
        }
    }
    crosses
}

/// An edit the matrix asks for, and the fader's drag it is part of.
pub type Edit = (PatchProperty, Option<String>);

/// Draws the matrix in `area`, bordered, scrolling when it is bigger.
pub(super) fn show(ui: &mut Ui, state: &mut State, look: &Look, matrix: &Matrix<'_>) -> Vec<Edit> {
    let area = ui.max_rect();
    super::list_border(ui, area);
    let rows = matrix.patch.outputs.len();
    let size = vec2(
        (CROSS_X + matrix.columns as f32 * CELL_W + 8.0).max(area.width() - 2.0),
        (HEADER_H + rows as f32 * ROW_H + 4.0).max(area.height() - 2.0),
    );
    let mut inner = super::part(ui, area.shrink(1.0), area.shrink(1.0));
    let mut edits = Vec::new();
    ScrollArea::both()
        .id_salt(("patch routing", matrix.patch.id.0))
        .auto_shrink(false)
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
        )
        .show_viewport(&mut inner, |ui, seen| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let seen = seen.translate(rect.min.to_vec2());
            draw(ui, state, look, matrix, rect, seen, &mut edits);
        });
    edits
}

/// The parts the matrix is drawn in: as it scrolls, the header stays over the crosspoints and the
/// row labels beside them, so what a box routes can always be read.
struct Pane {
    ui: Ui,
    /// Where the matrix's top left is for what this part draws.
    origin: egui::Pos2,
}

impl Pane {
    fn new(ui: &mut Ui, name: &str, clip: Rect, origin: egui::Pos2) -> Self {
        let mut ui = ui.new_child(UiBuilder::new().id_salt(name).max_rect(clip));
        ui.shrink_clip_rect(clip);
        Self { ui, origin }
    }

    fn at(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.origin + vec2(x, y), vec2(w, h))
    }
}

/// Draws the matrix, `whole` in size, of which `seen` is in view.
fn draw(
    ui: &mut Ui,
    state: &mut State,
    look: &Look,
    matrix: &Matrix<'_>,
    whole: Rect,
    seen: Rect,
    edits: &mut Vec<Edit>,
) {
    let split = seen.min + vec2(CROSS_X, HEADER_H);
    let scrolled = seen.min - whole.min;
    let body = Rect::from_min_max(split, seen.max);
    let side = Rect::from_min_max(pos2(seen.left(), split.y), pos2(split.x, seen.bottom()));
    let head = Rect::from_min_max(pos2(split.x, seen.top()), pos2(seen.right(), split.y));
    let corner = Rect::from_min_max(seen.min, split);
    let mut body = Pane::new(ui, "boxes", body, whole.min);
    let mut side = Pane::new(ui, "rows", side, whole.min + vec2(scrolled.x, 0.0));
    let mut head = Pane::new(ui, "strips", head, whole.min + vec2(0.0, scrolled.y));
    let mut corner = Pane::new(ui, "main strip", corner, seen.min);
    crosspoints(&mut body, state, look, matrix, whole.width(), edits);
    row_heads(&mut side, state, look, matrix, edits);
    strips(&mut head, state, look, matrix, whole.width(), edits);
    main_strip(&mut corner, state, look, matrix, edits);
}

/// A row's stripe: every other one has it.
fn stripe(pane: &Pane, look: &Look, o: usize, x: f32, w: f32) {
    if o % 2 == 1 {
        let y = HEADER_H + o as f32 * ROW_H;
        let rect = pane.at(x, y, w, ROW_H);
        pane.ui
            .painter()
            .rect_filled(rect, 0.0, controls::tone(look, 0.04));
    }
}

/// The rows' labels, level boxes and meters.
fn row_heads(
    pane: &mut Pane,
    state: &mut State,
    look: &Look,
    matrix: &Matrix<'_>,
    edits: &mut Vec<Edit>,
) {
    let patch = matrix.patch;
    let painter = pane.ui.painter().clone();
    // The row labels' column is on the window's colour; the crosspoints show the box they sit in.
    let rows_h = patch.outputs.len() as f32 * ROW_H;
    painter.rect_filled(pane.at(0.0, HEADER_H, CROSS_X, rows_h), 0.0, look.window);
    for (o, output) in patch.outputs.iter().enumerate() {
        let y = HEADER_H + o as f32 * ROW_H;
        stripe(pane, look, o, 0.0, CROSS_X);
        let number = if output.mute {
            words::muted_row(o + 1)
        } else {
            (o + 1).to_string()
        };
        let text = if output.name.is_empty() {
            number
        } else {
            format!("{number}  {}", output.name)
        };
        let label = pane.at(4.0, y, LABEL_W - 8.0, ROW_H);
        let clip = pane.ui.clip_rect();
        let mut cell = super::part(&mut pane.ui, label, clip);
        cell.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(FontId::proportional(ROW_FONT))
                        .color(look.label),
                )
                .truncate(),
            );
        });
        let colour = if output.mute { look.red } else { look.text };
        let name = words::output_level(o);
        let rect = pane.at(LABEL_W + 2.0, y + 1.0, LEVEL_W - 6.0, ROW_H - 2.0);
        if let Some(typed) = level_box(
            &mut pane.ui,
            state,
            look,
            &name,
            &levels::text(output.level_db),
            rect,
            colour,
        ) {
            edits.extend(
                levels::typed(&typed, matrix.limits)
                    .map(|value| (PatchProperty::OutputLevel { output: o, value }, None)),
            );
        }
        if let Some(peak) = matrix.peaks.get(o).filter(|p| p.is_finite() && **p > 0.0) {
            let db = 20.0 * peak.log10();
            // As the Mac's: one meter down the rows, each row's bar a point from the next.
            let rows = patch.outputs.len() as f32;
            let tall = (rows_h - 6.0 - (rows - 1.0)) / rows;
            let top = HEADER_H + 4.0 + o as f32 * (tall + 1.0);
            let bar = pane.at(LABEL_W + LEVEL_W + 2.0, top, METER_W - 8.0, tall);
            painter.rect_filled(bar, 0.0, matrix::quaternary(look));
            let mut fill = bar;
            fill.set_width(bar.width() * matrix::meter_fill(db));
            painter.rect_filled(fill, 0.0, matrix::meter_colour(look, db));
        }
    }
}

/// The crosspoints' boxes over their rows' stripes, `width` being the whole matrix's.
fn crosspoints(
    pane: &mut Pane,
    state: &mut State,
    look: &Look,
    matrix: &Matrix<'_>,
    width: f32,
    edits: &mut Vec<Edit>,
) {
    let patch = matrix.patch;
    let painter = pane.ui.painter().clone();
    let crosses = crosses(matrix);
    for o in 0..patch.outputs.len() {
        let y = HEADER_H + o as f32 * ROW_H;
        stripe(pane, look, o, CROSS_X, width - CROSS_X);
        for d in 0..matrix.columns {
            let cell = pane
                .at(CROSS_X + d as f32 * CELL_W, y, CELL_W, ROW_H)
                .shrink(2.0);
            let typing = state.patch_typing == Some((o as u32, d));
            // Up to 128 rows by 64 columns: only what is in view is drawn. A box being typed in
            // is kept, or what was typed would be lost.
            if !typing && !pane.ui.is_rect_visible(cell) {
                continue;
            }
            let level = crosses.get(&(o as u32, d)).copied();
            if typing {
                let name = words::crosspoint(o as u32, d);
                let id = pane.ui.make_persistent_id(&name);
                // Selected once, as the box opens: the draft is kept from its second frame, and selecting
                // there again would let the next key replace the first.
                let was = state.draft.holds(id) || pane.ui.memory(|m| m.has_focus(id));
                let shown = level.map(levels::text).unwrap_or_default();
                let typed = level_box(&mut pane.ui, state, look, &name, &shown, cell, look.text);
                if !was {
                    pane.ui.memory_mut(|m| m.request_focus(id));
                    crate::ui::cue_list::select_all(pane.ui.ctx(), id);
                } else if !state.draft.holds(id) {
                    state.patch_typing = None;
                }
                if let Some(typed) = typed {
                    let mapped = matrix.mapped.get(o) == Some(&d);
                    let listed = patch.crosspoint(o as u32, d);
                    if let Some(value) = typed_cross(&typed, matrix.limits, mapped, listed) {
                        let (o, d) = (o as u32, d);
                        let cross = PatchProperty::Crosspoint {
                            output: o,
                            device_output: d,
                            value,
                        };
                        edits.push((cross, None));
                    }
                }
                continue;
            }
            let id = Id::unique(("patch crosspoint", patch.id.0, o, d));
            let response = pane.ui.interact(cell, id, Sense::click());
            let shown = level.map(levels::text).unwrap_or_default();
            let said = words::crosspoint(o as u32, d);
            response.widget_info(|| {
                let mut info = WidgetInfo::labeled(Role::SpinButton, true, &said);
                info.current_text_value = Some(shown.clone());
                info
            });
            // A click just before, even elsewhere, makes the second of two a third.
            let again = response.double_clicked() || response.triple_clicked();
            if response.clicked() || again {
                state.patch_selected = Some((o as u32, d));
            }
            if again && (d < matrix.usable || level.is_some()) {
                state.patch_typing = Some((o as u32, d));
                pane.ui.ctx().request_repaint();
            }
            let selected = state.patch_selected == Some((o as u32, d));
            let muted = patch.device_output(d).mute;
            crosspoint(
                &painter,
                look,
                cell,
                level,
                d < matrix.usable,
                muted,
                selected,
            );
        }
    }
}

/// The main level's strip over the level boxes, and the captions of the left columns.
fn main_strip(
    pane: &mut Pane,
    state: &mut State,
    look: &Look,
    matrix: &Matrix<'_>,
    edits: &mut Vec<Edit>,
) {
    let patch = matrix.patch;
    let painter = pane.ui.painter().clone();
    let small = FontId::proportional(LEVEL_FONT);
    painter.rect_filled(pane.at(0.0, 0.0, CROSS_X, HEADER_H), 0.0, look.window);
    let main_mid = LABEL_W + 2.0 + (LEVEL_W - 6.0) / 2.0;
    let rect = pane.at(main_mid - FADER_W / 2.0, FADER_Y, FADER_W, FADER_H);
    if let Some((value, drag)) = fader(
        &mut pane.ui,
        look,
        Id::unique(("patch main fader", patch.id.0)),
        rect,
        patch.master_db,
        matrix.limits,
        words::MAIN_LEVEL,
    ) {
        edits.push((PatchProperty::MasterDb { value }, Some(drag)));
    }
    let rect = pane.at(LABEL_W + 2.0, STRIP_BOX_Y, LEVEL_W - 6.0, ROW_H - 2.0);
    let shown = levels::text(patch.master_db);
    if let Some(typed) = level_box(
        &mut pane.ui,
        state,
        look,
        words::MAIN_LEVEL,
        &shown,
        rect,
        look.text,
    ) {
        edits.extend(
            levels::typed(&typed, matrix.limits)
                .map(|value| (PatchProperty::MasterDb { value }, None)),
        );
    }
    centred(
        &painter,
        pane.at(main_mid - 24.0, STRIP_LABEL_Y, 48.0, 14.0),
        words::ROUTING_MAIN,
        medium(LEVEL_FONT),
        look.label,
    );
    let caption = pane.at(4.0, CAPTION_Y, LABEL_W - 8.0, 18.0);
    painter.text(
        pos2(caption.right(), caption.center().y),
        Align2::RIGHT_CENTER,
        words::ROUTING_CUE_OUTPUTS,
        small.clone(),
        look.label_dim,
    );
    centred(
        &painter,
        pane.at(LABEL_W + 2.0, CAPTION_Y, LEVEL_W - 6.0, 18.0),
        words::ROUTING_INPUTS,
        small.clone(),
        look.label_dim,
    );
}

/// A strip over each device output's column.
fn strips(
    pane: &mut Pane,
    state: &mut State,
    look: &Look,
    matrix: &Matrix<'_>,
    width: f32,
    edits: &mut Vec<Edit>,
) {
    let patch = matrix.patch;
    let painter = pane.ui.painter().clone();
    let small = FontId::proportional(LEVEL_FONT);
    painter.rect_filled(pane.at(CROSS_X, 0.0, width, HEADER_H), 0.0, look.window);
    if matrix.columns > 0 {
        painter.text(
            pane.origin + vec2(CROSS_X + 2.0, CAPTION_Y + 9.0),
            Align2::LEFT_CENTER,
            words::ROUTING_CROSSPOINTS,
            small.clone(),
            look.label_dim,
        );
    }
    for d in 0..matrix.columns {
        let now = patch.device_output(d);
        let mid = CROSS_X + (d as f32 + 0.5) * CELL_W;
        let name = words::device_output(d);
        let rect = pane.at(mid - FADER_W / 2.0, FADER_Y, FADER_W, FADER_H);
        if let Some((value, drag)) = fader(
            &mut pane.ui,
            look,
            Id::unique(("patch device fader", patch.id.0, d)),
            rect,
            now.level_db,
            matrix.limits,
            &name,
        ) {
            let level = PatchProperty::DeviceOutputLevel {
                device_output: d,
                value,
            };
            edits.push((level, Some(drag)));
        }
        let toggles = [
            (
                mid - TOGGLE_GAP / 2.0 - TOGGLE_W,
                words::MUTE_SHORT,
                words::MUTE,
                now.mute,
            ),
            (
                mid + TOGGLE_GAP / 2.0,
                words::SOLO_SHORT,
                words::SOLO,
                now.solo,
            ),
        ];
        for (k, (x, short, long, on)) in toggles.into_iter().enumerate() {
            let rect = pane.at(x, TOGGLE_Y, TOGGLE_W, TOGGLE_H);
            let id = Id::unique(("patch toggle", patch.id.0, d, k));
            let response = pane.ui.interact(rect, id, Sense::click());
            let lit = if k == 0 { look.red } else { look.yellow };
            toggle(
                &painter,
                look,
                rect,
                short,
                on.then_some(lit),
                k == 1,
                response.is_pointer_button_down_on(),
            );
            let said = format!("{long} {name}");
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &said));
            if response.clicked() {
                let toggled = if k == 0 {
                    PatchProperty::DeviceOutputMute {
                        device_output: d,
                        value: !on,
                    }
                } else {
                    PatchProperty::DeviceOutputSolo {
                        device_output: d,
                        value: !on,
                    }
                };
                edits.push((toggled, None));
            }
        }
        let rect = pane.at(
            mid - (CELL_W - 4.0) / 2.0,
            STRIP_BOX_Y,
            CELL_W - 4.0,
            ROW_H - 2.0,
        );
        let field = words::device_output_level(d);
        if let Some(typed) = level_box(
            &mut pane.ui,
            state,
            look,
            &field,
            &levels::text(now.level_db),
            rect,
            look.text,
        ) {
            edits.extend(levels::typed(&typed, matrix.limits).map(|value| {
                let level = PatchProperty::DeviceOutputLevel {
                    device_output: d,
                    value,
                };
                (level, None)
            }));
        }
        let label = pane.at(CROSS_X + d as f32 * CELL_W, STRIP_LABEL_Y, CELL_W, 14.0);
        if now.mute {
            let text = words::muted_column(d + 1);
            centred(&painter, label, &text, medium(LEVEL_FONT), look.red);
        } else {
            centred(
                &painter,
                label,
                &(d + 1).to_string(),
                medium(LEVEL_FONT),
                look.label,
            );
        }
    }
}

/// What typing in a crosspoint's box sends: nothing when nothing changes, else its new value,
/// `None` taking it out of the list where the mapping already routes it so, as the list stays as
/// short as the routing allows.
pub(super) fn typed_cross(
    typed: &str,
    limits: LevelLimits,
    mapped: bool,
    listed: Option<f64>,
) -> Option<Option<f64>> {
    let wanted = levels::typed(typed, limits)?;
    let by_mapping = if mapped { 0.0 } else { SILENCE_DB };
    if wanted == by_mapping {
        return listed.is_some().then_some(None);
    }
    (listed != Some(wanted)).then_some(Some(wanted))
}

/// A crosspoint's box: lit with its level where it routes, the field's colour where it does not,
/// a faint wash past the outputs this device plays.
fn crosspoint(
    painter: &egui::Painter,
    look: &Look,
    rect: Rect,
    level: Option<f64>,
    usable: bool,
    muted: bool,
    selected: bool,
) {
    let fill = match level {
        Some(_) => {
            let lit = if usable { look.accent } else { look.red };
            lit.gamma_multiply(if muted { 0.45 } else { 0.85 })
        }
        None if usable => look.well,
        None => controls::tone(look, 0.06),
    };
    painter.rect_filled(rect, 3, fill);
    let stroke = if selected {
        Stroke::new(2.0, look.focus)
    } else {
        Stroke::new(0.5, look.line)
    };
    painter.rect_stroke(rect, 3, stroke, StrokeKind::Inside);
    if let Some(db) = level {
        let font = FontId::monospace(LEVEL_FONT);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            levels::text(db),
            font,
            Color32::WHITE,
        );
    }
}

/// A level box the operator types in: rounded, its level in small figures in the middle. What
/// was typed when typing ends.
fn level_box(
    ui: &mut Ui,
    state: &mut State,
    look: &Look,
    name: &str,
    shown: &str,
    rect: Rect,
    colour: Color32,
) -> Option<String> {
    let id = ui.make_persistent_id(name);
    let mut text = state.draft.text(id, shown);
    let focused = ui.memory(|m| m.has_focus(id));
    let painter = ui.painter();
    painter.rect_filled(rect, 3, look.well);
    let stroke = if focused {
        Stroke::new(2.0, look.focus)
    } else {
        Stroke::new(0.5, look.line)
    };
    painter.rect_stroke(rect, 3, stroke, StrokeKind::Inside);
    let inner = rect.shrink2(vec2(3.0, (rect.height() - LEVEL_FONT * 1.2) / 2.0));
    let mut cell = ui.new_child(UiBuilder::new().max_rect(inner));
    let response = cell.add(
        TextEdit::singleline(&mut text)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(FontId::monospace(LEVEL_FONT))
            .text_color(colour)
            .align(Align2([Align::Center, Align::Min]))
            .desired_width(inner.width())
            .margin(egui::Vec2::ZERO),
    );
    crate::ui::cue_list::select_on_tab(&response);
    super::named(&response, name, &text);
    state.draft.drawn(&response, text, shown)
}

/// A vertical fader from the least level to the most: a press or a drag puts its knob under the
/// pointer. Each new level as it moves, and the drag's own name.
fn fader(
    ui: &mut Ui,
    look: &Look,
    id: Id,
    rect: Rect,
    db: f64,
    limits: LevelLimits,
    name: &str,
) -> Option<(f64, String)> {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let low = limits.min_db;
    let span = (limits.max_db - low).max(1.0);
    let knob_h = 18.0;
    let travel = rect.height() - knob_h;
    let held = ui.data(|d| d.get_temp::<(f64, String)>(id));
    let at_pointer = |y: f32| {
        let part = ((rect.bottom() - knob_h / 2.0 - y) / travel).clamp(0.0, 1.0);
        let db = low + f64::from(part) * span;
        (db * 10.0).round() / 10.0
    };
    let mut moved = None;
    if (response.is_pointer_button_down_on() || response.drag_stopped() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let now = at_pointer(pointer.y);
        let (was, drag) = held
            .clone()
            .unwrap_or_else(|| (db, uuid::Uuid::new_v4().to_string()));
        moved = (now != was).then(|| (now, drag.clone()));
        ui.data_mut(|d| d.insert_temp(id, (now, drag)));
    }
    if !response.is_pointer_button_down_on() {
        ui.data_mut(|d| d.remove::<(f64, String)>(id));
    }
    let shown = held.map_or(db, |(db, _)| db).max(low);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Slider, true, format!("{name} fader"));
        info.value = Some(shown);
        info
    });
    let painter = ui.painter();
    let groove = Rect::from_center_size(rect.center(), vec2(4.0, rect.height() - 4.0));
    painter.rect_filled(groove, CornerRadius::same(2), controls::tone(look, 0.22));
    let part = ((shown - low) / span).clamp(0.0, 1.0) as f32;
    let y = rect.bottom() - knob_h / 2.0 - part * travel;
    crate::ui::matrix::knob(painter, look, pos2(rect.center().x, y));
    moved
}

/// A device output's mute or solo toggle: a small square button, filled red (mute) or yellow
/// (solo, with a dark letter) while on.
fn toggle(
    painter: &egui::Painter,
    look: &Look,
    rect: Rect,
    letter: &str,
    lit: Option<Color32>,
    dark_letter: bool,
    pressed: bool,
) {
    let colour = match lit {
        Some(fill) => {
            painter.rect_filled(rect, 3, fill);
            if dark_letter {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        }
        None => {
            let fill = controls::tone(look, if pressed { 0.3 } else { 0.18 });
            painter.rect_filled(rect, 0, fill);
            painter.rect_stroke(
                rect,
                0,
                Stroke::new(1.0, controls::tone(look, 0.3)),
                StrokeKind::Inside,
            );
            look.label
        }
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        letter,
        semibold(9.0),
        colour,
    );
}

fn centred(painter: &egui::Painter, rect: Rect, text: &str, font: FontId, colour: Color32) {
    painter.text(rect.center(), Align2::CENTER_CENTER, text, font, colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ui::settings::patch_editor;
    use crate::ui::tool_window::tests::{
        click_elsewhere, doc, drawn_on, edits, key, panics, typed_in_each,
    };
    use crate::ui::window::{View, Window};
    use egui::{Event, Key, Modifiers};

    /// Esc in a level box or a name of the patch editor, a window of its own, panics and drops
    /// what was typed: a 1 on the way to -12 is never a level on a live patch. Return, Tab and a
    /// click elsewhere keep it.
    #[test]
    fn esc_in_a_patchs_level_box_panics_and_sends_no_level() {
        let doc = doc();
        let patch = doc.store.workspace().patches[0].id;
        let draw = |ui: &mut Ui, view: &mut View<'_>| patch_editor::window(ui.ctx(), view);
        for tab in [
            patch_editor::Tab::Routing,
            patch_editor::Tab::CueOutputs,
            patch_editor::Tab::DeviceOutputs,
        ] {
            let set = |w: &mut Window| {
                w.settings.patch = Some(patch);
                w.settings.patch_tab = tab;
            };
            let esc = [key(Key::Escape, Modifiers::NONE)];
            for (at, out) in typed_in_each(&doc, &esc, set, draw).iter().enumerate() {
                assert_eq!((edits(out), panics(out)), (0, 1), "{tab:?} {at}");
            }
            for end in [
                vec![key(Key::Enter, Modifiers::NONE)],
                vec![key(Key::Tab, Modifiers::NONE)],
                click_elsewhere(),
            ] {
                let fields = typed_in_each(&doc, &end, set, draw);
                let kept = fields.iter().filter(|out| edits(out) > 0).count();
                assert!(kept >= 2, "{tab:?} {end:?}: {kept} fields kept");
            }
        }
    }

    /// The same of a crosspoint's box, which Esc also puts away.
    #[test]
    fn esc_in_a_patchs_crosspoint_panics_and_puts_the_box_away() {
        let doc = doc();
        let patch = doc.store.workspace().patches[0].id;
        let typed = |end: Vec<Event>| {
            let frames = vec![
                Vec::new(),
                Vec::new(),
                vec![Event::Text("1".to_owned())],
                end,
                Vec::new(),
                Vec::new(),
            ];
            let mut at = 0;
            drawn_on(
                &doc,
                frames,
                |w| w.settings.patch = Some(patch),
                |ui, view| {
                    at += 1;
                    if at == 2 {
                        view.win.settings.patch_typing = Some((0, 0));
                    }
                    patch_editor::window(ui.ctx(), view);
                },
            )
        };
        let (out, win) = typed(vec![key(Key::Escape, Modifiers::NONE)]);
        assert_eq!((edits(&out), panics(&out)), (0, 1));
        assert_eq!(win.settings.patch_typing, None);
        let (out, win) = typed(vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(edits(&out), 1);
        assert_eq!(win.settings.patch_typing, None);
    }

    const LIMITS: LevelLimits = LevelLimits {
        max_db: 10.0,
        min_db: -60.0,
    };

    fn typed(text: &str, mapped: bool, listed: Option<f64>) -> Option<Option<f64>> {
        typed_cross(text, LIMITS, mapped, listed)
    }

    /// A typed crosspoint is sent only when it changes the routing, and the list stays as short as
    /// the routing allows: a level the mapping already gives takes the pair out of it.
    #[test]
    fn a_typed_crosspoint_keeps_the_list_short() {
        assert_eq!(typed("-6", false, None), Some(Some(-6.0)));
        assert_eq!(typed("6", false, None), Some(Some(-6.0)));
        assert_eq!(typed("+6 dB", false, None), Some(Some(6.0)));
        assert_eq!(typed("-6", false, Some(-6.0)), None);
        assert_eq!(typed("-", false, Some(-6.0)), Some(None));
        assert_eq!(typed("", false, Some(-6.0)), Some(None));
        assert_eq!(typed(" ", false, Some(-6.0)), None);
        assert_eq!(typed("0", true, None), None);
        assert_eq!(typed("-", true, None), Some(Some(SILENCE_DB)));
        assert_eq!(typed("0", true, Some(SILENCE_DB)), Some(None));
        assert_eq!(typed("+40", false, None), Some(Some(10.0)));
        assert_eq!(typed("loud", true, None), Some(Some(SILENCE_DB)));
        assert_eq!(typed("NaN", false, None), None);
    }
}
