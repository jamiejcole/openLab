// SPDX-License-Identifier: GPL-3.0-or-later

//! The dialog over a stage's editor that changes the stage's size: the new width and height,
//! whether they keep its shape, and what becomes of its regions, with a picture of the stage as
//! it will be. Its regions are scaled with it, or keep their size and stay at the side, corner or
//! middle chosen, cut to the new stage.

use eframe::egui::{
    self, Align, Color32, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{MAX_STAGE_PIXELS, Region, Stage, StageId, StageProperty};

use super::stage_editor::{Editor, centred, name_popup, words_at};
use super::stage_tools::{self, Place};
use super::{Answered, live_field, part};
use crate::strings::settings as words;
use crate::ui::controls::{self, Bezel, Button, Size};
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::View;

/// The dialog's width and insets, the gaps between its parts and between the rows of its first
/// part, and the sizes of what is in it: the macOS app's.
const WIDTH: f32 = 340.0;
const SIDE: f32 = 20.0;
const TOP: f32 = 18.0;
const BOTTOM: f32 = 16.0;
const GAP: f32 = 14.0;
const ROW_GAP: f32 = 10.0;
const FIELD: f32 = 64.0;
const PREVIEW: egui::Vec2 = vec2(300.0, 150.0);
const CELL: egui::Vec2 = vec2(22.0, 18.0);
const CELL_GAP: f32 = 2.0;
const MESSAGE: f32 = 320.0;
/// How far under the editor's top it opens.
const DROP: f32 = 60.0;

pub struct Dialog {
    original: (u32, u32),
    width: String,
    height: String,
    /// Typing one side sets the other.
    keep_shape: bool,
    /// The regions keep their size.
    crop: bool,
    /// Where they stay then: the row and the column, each 0, 1 or 2.
    anchor: (usize, usize),
    /// Its height as its contents last needed it.
    tall: Option<f32>,
    new: bool,
}

impl Dialog {
    pub fn new(stage: &Stage) -> Self {
        Self {
            original: (stage.width, stage.height),
            width: stage.width.to_string(),
            height: stage.height.to_string(),
            keep_shape: true,
            crop: false,
            anchor: (1, 1),
            tall: None,
            new: true,
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        Some((side(&self.width)?, side(&self.height)?))
    }

    /// The side not typed in follows in the stage's shape.
    fn follow(&mut self, height_typed: bool) {
        let (w, h) = self.original;
        let (typed, of, other) = if height_typed {
            (&self.height, h, w)
        } else {
            (&self.width, w, h)
        };
        let Some(typed) = side(typed).filter(|_| self.keep_shape && of > 0) else {
            return;
        };
        let to = (f64::from(typed) * f64::from(other) / f64::from(of)).round();
        let to = to.clamp(1.0, f64::from(MAX_STAGE_PIXELS));
        let to = format!("{to:.0}");
        if height_typed {
            self.width = to;
        } else {
            self.height = to;
        }
    }

    /// The regions of `stage` in the new `size`.
    fn regions(&self, stage: &Stage, size: (u32, u32)) -> Vec<Region> {
        let mode = |r: &Region| {
            if self.crop {
                cropped(r, self.original, size, self.anchor)
            } else {
                r.scaled(self.original, size)
            }
        };
        stage.regions.iter().map(mode).collect()
    }
}

/// A side as typed, where a stage can have it.
fn side(text: &str) -> Option<u32> {
    let side = text.trim().parse().ok()?;
    (1..=MAX_STAGE_PIXELS).contains(&side).then_some(side)
}

/// A region that keeps its size as its stage goes from `from` to `to`, `anchor` staying where it
/// is, cut to the new stage. One that would fall wholly outside goes to the nearest edge.
fn cropped(region: &Region, from: (u32, u32), to: (u32, u32), anchor: (usize, usize)) -> Region {
    let shift = |from: u32, to: u32, at: usize| {
        let by = i64::from(to) - i64::from(from);
        match at {
            0 => 0,
            2 => by,
            _ => by.div_euclid(2),
        }
    };
    let fit = |start: i64, length: i64, most: i64| {
        let (low, high) = (start.max(0), (start + length).min(most));
        let kept = length.min(most);
        match high - low {
            1.. => (low, high - low),
            _ if start + length <= 0 => (0, kept),
            _ => (most - kept, kept),
        }
    };
    let old = Place::of(region);
    let (x, width) = fit(
        old.x + shift(from.0, to.0, anchor.1),
        old.width,
        to.0.into(),
    );
    let (y, height) = fit(
        old.y + shift(from.1, to.1, anchor.0),
        old.height,
        to.1.into(),
    );
    let mut out = region.clone();
    let whole = |v: i64| u32::try_from(v).unwrap_or(0);
    (out.x, out.y) = (whole(x), whole(y));
    (out.width, out.height) = (whole(width), whole(height));
    out.blend.clamp_to(out.width, out.height);
    out
}

fn which(stage: StageId) -> Which {
    Which::part(Tool::ResizeStage, stage.0.as_u128())
}

pub fn to_front(ctx: &egui::Context, view: &View<'_>, stage: StageId) {
    super::to_front(ctx, view.win.key.0, which(stage));
}

/// Draws the dialog while the editor has it open.
pub fn window(ctx: &egui::Context, view: &mut View<'_>, editor: &mut Editor, stage: &Stage) {
    let Some(mut dialog) = editor.resize.take() else {
        return;
    };
    let over = Which::part(Tool::StageEditor, editor.stage.0.as_u128());
    let tall = dialog.tall.unwrap_or(Tool::ResizeStage.spec().size.y);
    let mut open = true;
    let opening = std::mem::take(&mut dialog.new);
    let answered = tool_window::show_over(
        ctx,
        view,
        which(editor.stage),
        vec2(WIDTH, tall),
        (over, DROP),
        words::RESIZE_TITLE,
        &mut open,
        |ui, view| {
            let whole = super::inside(ui);
            draw(ui, view, &mut dialog, stage, whole, opening)
        },
    );
    if opening {
        to_front(ctx, view, editor.stage);
    }
    match answered.flatten() {
        Some(Answered::Ok) => {
            // A size that cannot be is said in the dialog, which stays.
            let Some(size) = dialog.size() else {
                editor.resize = Some(dialog);
                return;
            };
            if size != dialog.original {
                let regions = dialog.crop.then(|| dialog.regions(stage, size));
                let (width, height) = size;
                editor.set(
                    view,
                    StageProperty::Size {
                        width,
                        height,
                        regions,
                    },
                );
            }
        }
        Some(Answered::Cancel) => {}
        None => {
            if open {
                editor.resize = Some(dialog);
            }
        }
    }
}

fn draw(
    ui: &mut Ui,
    view: &mut View<'_>,
    dialog: &mut Dialog,
    stage: &Stage,
    whole: Rect,
    opening: bool,
) -> Option<Answered> {
    let look = view.look;
    let regular = controls::font(Size::Regular);
    let keys = super::dialog_keys(ui);
    let right = whole.right() - SIDE;
    let modes = [words::RESIZE_SCALE, words::RESIZE_CROP];
    let wide = controls::popup_width(ui, &modes, Size::Regular);
    let left = right - wide;
    let mut y = whole.top() + TOP;

    // The new size.
    let row = Size::Regular.field_height();
    let label = |ui: &mut Ui, x: f32, cy: f32, text: &str| {
        words_at(
            ui,
            (x, Align::Max),
            cy,
            text,
            regular.clone(),
            look.label,
            None,
        );
    };
    label(ui, left - 8.0, y + row / 2.0, words::NEW_SIZE);
    let by = controls::text_width(ui, "\u{d7}", Size::Regular).ceil();
    let second = left + FIELD + 6.0 + by + 6.0;
    for (x, name, is_height) in [
        (left, words::WIDTH_PIXELS, false),
        (second, words::HEIGHT_PIXELS, true),
    ] {
        let mut cell = part(ui, centred(x, FIELD, row, y + row / 2.0), whole);
        let text = if is_height {
            &mut dialog.height
        } else {
            &mut dialog.width
        };
        let response = live_field(&mut cell, name, text, FIELD, Align::Max);
        if opening && !is_height {
            response.request_focus();
            crate::ui::cue_list::select_all(ui.ctx(), response.id);
        }
        if response.changed() {
            dialog.follow(is_height);
        }
    }
    words_at(
        ui,
        (left + FIELD + 6.0, Align::Min),
        y + row / 2.0,
        "\u{d7}",
        regular.clone(),
        look.label_dim,
        None,
    );
    y += row + ROW_GAP;

    let row = Size::Regular.check();
    let mut cell = part(
        ui,
        Rect::from_min_max(pos2(left, y), pos2(right, y + row)),
        whole,
    );
    let tick = super::tick_of(dialog.keep_shape);
    if controls::check(&mut cell, tick, words::KEEP_SHAPE, Size::Regular).clicked() {
        dialog.keep_shape = !dialog.keep_shape;
        dialog.follow(false);
    }
    y += row + ROW_GAP;

    let row = Size::Regular.height();
    label(ui, left - 8.0, y + row / 2.0, words::RESIZE_REGIONS);
    let mut cell = part(ui, centred(left, wide, row, y + row / 2.0), whole);
    let shown = if dialog.crop {
        words::RESIZE_CROP
    } else {
        words::RESIZE_SCALE
    };
    let (response, picked) =
        controls::popup(&mut cell, shown, Some(wide), Size::Regular, false, |ui| {
            let scale = controls::menu_choice(ui, !dialog.crop, words::RESIZE_SCALE)
                .clicked()
                .then_some(false);
            let crop = controls::menu_choice(ui, dialog.crop, words::RESIZE_CROP)
                .clicked()
                .then_some(true);
            scale.or(crop)
        });
    name_popup(&response, words::RESIZE_REGIONS, shown);
    if let Some(crop) = picked.flatten() {
        dialog.crop = crop;
    }
    y += row + GAP;

    if dialog.crop {
        anchors(ui, dialog, whole, y, &regular, look.label);
        y += 3.0 * CELL.y + 2.0 * CELL_GAP + GAP;
    }

    let room = Rect::from_min_size(pos2(whole.center().x - PREVIEW.x / 2.0, y), PREVIEW);
    let id = ui.make_persistent_id("resize preview");
    ui.interact(room, id, Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Image, true, words::RESIZE_PREVIEW));
    // A side that cannot be is drawn as the stage has it.
    let size = (
        side(&dialog.width).unwrap_or(dialog.original.0),
        side(&dialog.height).unwrap_or(dialog.original.1),
    );
    preview(ui, room, size, &dialog.regions(stage, size));
    y += PREVIEW.y + GAP;

    // Why the size cannot be, following what is typed; its line is kept when there is nothing.
    let message = if dialog.size().is_none() {
        words::bad_stage_size(MAX_STAGE_PIXELS)
    } else {
        String::new()
    };
    let at = pos2(whole.center().x - MESSAGE / 2.0, y);
    y += super::message_at(ui, at, MESSAGE, &message, Size::Regular) + GAP;

    let cancel = Button::new(words::CANCEL);
    let ok = Button::new(crate::strings::OK).default_button(true);
    let (cancel_w, ok_w) = (cancel.fitting(ui).x, ok.fitting(ui).x);
    let x = whole.center().x - (cancel_w + ROW_GAP + ok_w) / 2.0;
    let row = Size::Regular.height();
    let mut cell = part(ui, centred(x, cancel_w, row, y + row / 2.0), whole);
    let cancelled = cancel.show(&mut cell).clicked();
    let x = x + cancel_w + ROW_GAP;
    let mut cell = part(ui, centred(x, ok_w, row, y + row / 2.0), whole);
    let done = ok.show(&mut cell).clicked();
    y += row + BOTTOM;
    dialog.tall = Some(y - whole.top());
    if cancelled {
        Some(Answered::Cancel)
    } else if done {
        Some(Answered::Ok)
    } else {
        keys
    }
}

/// The nine places the regions can stay at, the chosen one lit.
fn anchors(
    ui: &mut Ui,
    dialog: &mut Dialog,
    whole: Rect,
    y: f32,
    font: &egui::FontId,
    ink: Color32,
) {
    let words_w = controls::text_width(ui, words::RESIZE_ANCHOR, Size::Regular).ceil();
    let grid = 3.0 * CELL.x + 2.0 * CELL_GAP;
    let left = (whole.center().x - (words_w + 8.0 + grid) / 2.0).round();
    words_at(
        ui,
        (left, Align::Min),
        y + Size::Regular.line() / 2.0,
        words::RESIZE_ANCHOR,
        font.clone(),
        ink,
        None,
    );
    let left = left + words_w + 8.0;
    for row in 0..3 {
        for column in 0..3 {
            let at = pos2(
                left + column as f32 * (CELL.x + CELL_GAP),
                y + row as f32 * (CELL.y + CELL_GAP),
            );
            let mut cell = part(ui, Rect::from_min_size(at, CELL), whole);
            let on = dialog.anchor == (row, column);
            let response = Button::new("")
                .bezel(Bezel::SmallSquare)
                .on(on)
                .width(CELL.x)
                .height(CELL.y)
                .show(&mut cell);
            let name = words::anchor(row, column);
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &name));
            if response.clicked() {
                dialog.anchor = (row, column);
            }
        }
    }
}

/// The stage at its new size, its regions in their colours.
fn preview(ui: &Ui, room: Rect, size: (u32, u32), regions: &[Region]) {
    let room = room.shrink(4.0);
    let size = vec2(size.0 as f32, size.1 as f32);
    let scale = (room.width() / size.x).min(room.height() / size.y);
    let stage = Rect::from_center_size(room.center(), size * scale);
    let painter = ui.painter();
    painter.rect_filled(stage, 0, Color32::from_gray(235));
    for (i, r) in regions.iter().enumerate() {
        let rect = Rect::from_min_size(
            stage.min + vec2(r.x as f32, r.y as f32) * scale,
            vec2(r.width as f32, r.height as f32) * scale,
        );
        let colour = stage_tools::colour(i);
        painter.rect(
            rect,
            0,
            colour.gamma_multiply(0.35),
            Stroke::new(1.0, colour),
            StrokeKind::Inside,
        );
    }
    let edge = Stroke::new(1.0, Color32::from_gray(77));
    painter.rect_stroke(stage, 0, edge, StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlab_core::RegionId;

    fn region(x: u32, y: u32, width: u32, height: u32) -> Region {
        let mut region = Region::whole(RegionId(uuid::Uuid::nil()), None, width, height);
        (region.x, region.y) = (x, y);
        region
    }

    fn at(r: &Region) -> (u32, u32, u32, u32) {
        (r.x, r.y, r.width, r.height)
    }

    /// Regions that keep their size stay about the anchor, are cut at the new stage's edges, and
    /// one left wholly outside goes to the nearest edge.
    #[test]
    fn regions_that_keep_their_size_stay_at_the_anchor() {
        let whole = region(0, 0, 100, 100);
        let grown = cropped(&whole, (100, 100), (201, 100), (1, 1));
        assert_eq!(at(&grown), (50, 0, 100, 100));
        let right = cropped(&whole, (100, 100), (200, 200), (0, 2));
        assert_eq!(at(&right), (100, 0, 100, 100));
        let cut = cropped(&whole, (100, 100), (50, 100), (1, 1));
        assert_eq!(at(&cut), (0, 0, 50, 100));
        let far = cropped(&region(90, 0, 10, 100), (100, 100), (40, 100), (0, 0));
        assert_eq!(at(&far), (30, 0, 10, 100));
    }
}
