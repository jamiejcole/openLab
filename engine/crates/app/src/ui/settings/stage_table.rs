// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage editor's table of regions, the same on both its tabs, and the Layout tab's own
//! parts: the chosen region's size, place and blends, and the row that adds regions and says what
//! a drag on the canvas does.

use eframe::egui::{
    self, Align, Rect, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::Request;
use openlab_core::{
    Command, EdgeBlend, MAX_BLEND_GAMMA, MAX_STAGE_PIXELS, MIN_BLEND_GAMMA, Region, RegionId,
    RegionProperty, RouteId, StageProperty,
};

use super::part;
use super::stage_editor::{
    Editor, Scene, centred, check_width, coordinate, name_popup, typed_coordinate, typed_gamma,
    words_at,
};
use super::stage_tools::{self, Place};
use crate::strings::settings as words;
use crate::ui::controls::{self, Bezel, Button, Segment, Size};
use crate::ui::icons;
use crate::ui::theme::semibold;
use crate::ui::window::View;

/// A row's height, its inset at the sides and the gap between its cells; the cells' widths, of
/// which the route's takes what the others leave: the macOS app's.
const ROW: f32 = 28.0;
const INSET: f32 = 6.0;
const GAP: f32 = 8.0;
const LETTER: f32 = 18.0;
const CHIP: f32 = 16.0;
const THUMB: egui::Vec2 = vec2(48.0, 28.0);
const GRID: f32 = 16.0;
const REMOVE: f32 = 16.0;
const GRID_TITLE: f32 = 24.0;
const REGION_TITLE: f32 = 42.0;

/// The column titles in `table`'s first `titles` points, then the bordered list.
pub fn show(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    table: Rect,
    titles: f32,
) {
    let look = view.look;
    let cy = table.top() + titles / 2.0;
    let left = table.left() + INSET;
    let grid = table.right() - 2.0 * INSET - GAP - GRID_TITLE;
    let preview = left + REGION_TITLE + GAP;
    let route = preview + THUMB.x + GAP;
    for (x, width, text) in [
        (left, REGION_TITLE, words::COL_REGION),
        (preview, THUMB.x, words::COL_PREVIEW),
        (route, grid - GAP - route, words::COL_ROUTE),
        (grid, GRID_TITLE, words::COL_GRID),
    ] {
        words_at(
            ui,
            (x, Align::Min),
            cy,
            text,
            semibold(Size::Small.font()),
            look.label_dim,
            Some(width),
        );
    }
    let list = Rect::from_min_max(pos2(table.left(), table.top() + titles + 2.0), table.max);
    super::list_border(ui, list);
    let inside = list.shrink(1.0);
    let mut inner = part(ui, inside, inside);
    ScrollArea::vertical()
        .id_salt("stage regions")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let origin = ui.max_rect().min;
            for (i, region) in scene.stage.regions.iter().enumerate() {
                let at = Rect::from_min_size(
                    pos2(origin.x, origin.y + i as f32 * ROW),
                    vec2(inside.width(), ROW),
                );
                let mut keyed = controls::keyed(ui, region.id.0);
                row(&mut keyed, view, editor, scene, i, region, at);
                // A region newly chosen is scrolled to: one drawn past the rows that show.
                if editor.region == Some(region.id) && editor.scrolled_to != Some(region.id) {
                    editor.scrolled_to = Some(region.id);
                    ui.scroll_to_rect(at, None);
                }
            }
            let height = scene.stage.regions.len() as f32 * ROW;
            ui.allocate_rect(
                Rect::from_min_size(origin, vec2(inside.width(), height)),
                Sense::hover(),
            );
        });
}

fn row(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    i: usize,
    region: &Region,
    row: Rect,
) {
    let look = view.look;
    let stage = scene.stage.id;
    let letter = stage_tools::letter(i);
    let cy = row.center().y;
    // What a row's parts are cut to: a row half scrolled out shows its half.
    let clip = row.intersect(ui.clip_rect());
    let on = editor.region == Some(region.id);
    if on {
        ui.painter().rect_filled(row, 0, look.selection_behind);
    }
    let id = ui.make_persistent_id(("region row", region.id.0));
    let mut choose = ui.interact(row, id, Sense::click()).clicked();

    let mut x = row.left() + INSET;
    words_at(
        ui,
        (x + LETTER / 2.0, Align::Center),
        cy,
        &letter,
        semibold(Size::Small.font()),
        look.label,
        None,
    );
    x += LETTER + GAP;
    let chip = centred(x, CHIP, CHIP, cy);
    let response = ui.interact(chip, id.with("chip"), Sense::click());
    let name = words::region(&letter);
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, &name));
    choose |= response.clicked();
    let radius = (CHIP - 4.0) / 2.0;
    let painter = ui.painter();
    painter.circle_filled(chip.center(), radius, stage_tools::colour(i));
    if on {
        painter.circle_stroke(chip.center(), radius + 1.5, Stroke::new(1.5, look.accent));
    }
    x += CHIP + GAP;
    thumbnail(ui, scene, i, region, centred(x, THUMB.x, THUMB.y, cy));
    x += THUMB.x + GAP;

    let remove = row.right() - INSET - REMOVE;
    let grid = remove - GAP - GRID;
    route_popup(
        ui,
        view,
        editor,
        scene,
        region,
        &letter,
        centred(x, grid - GAP - x, Size::Small.height(), cy),
    );
    let shown = scene.grids.contains(&region.id);
    let mut cell = part(ui, centred(grid, GRID, Size::Small.check(), cy), clip);
    super::off_elsewhere(&mut cell, view);
    let response = cell
        .push_id("grid", |ui| {
            controls::check(ui, super::tick_of(shown), "", Size::Small)
        })
        .inner
        .on_hover_text(words::GRID_TIP);
    let name = words::region_grid(&letter);
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, shown, &name));
    if response.clicked() {
        editor.ask(
            view,
            Request::SetRegionGrids {
                stage,
                regions: vec![region.id],
                show: !shown,
            },
        );
    }
    let mut cell = part(ui, centred(remove, REMOVE, REMOVE, cy), clip);
    if icons::remove(
        &mut cell,
        vec2(REMOVE, REMOVE),
        &words::remove_region(&letter),
    )
    .clicked()
    {
        editor.edit(
            view,
            Command::RemoveRegion {
                stage,
                id: region.id,
            },
        );
    }
    if choose {
        editor.choose(region.id);
    }
}

/// The stage small, the region lit in its colour.
fn thumbnail(ui: &mut Ui, scene: &Scene<'_>, i: usize, region: &Region, room: Rect) {
    let name = words::region_place(&stage_tools::letter(i));
    let response = ui.interact(
        room,
        ui.make_persistent_id(("thumbnail", region.id.0)),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &name));
    let size = vec2(scene.stage.width as f32, scene.stage.height as f32).max(vec2(1.0, 1.0));
    let scale = (room.width() / size.x).min(room.height() / size.y);
    let stage = Rect::from_center_size(room.center(), size * scale);
    let lit = Rect::from_min_size(
        stage.min + vec2(region.x as f32, region.y as f32) * scale,
        vec2(region.width as f32, region.height as f32) * scale,
    );
    let painter = ui.painter().with_clip_rect(room.intersect(ui.clip_rect()));
    painter.rect_filled(stage, 0, egui::Color32::from_gray(230));
    painter.rect_filled(lit, 0, stage_tools::colour(i));
    painter.rect_stroke(
        stage,
        0,
        Stroke::new(1.0, egui::Color32::from_gray(115)),
        StrokeKind::Inside,
    );
}

fn route_popup(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    region: &Region,
    letter: &str,
    rect: Rect,
) {
    let store = &view.doc.store;
    let shown = scene
        .route(region.route)
        .map_or(words::NO_ROUTE.to_owned(), |r| store.route_title(r));
    let mut cell = part(ui, rect, ui.clip_rect());
    let (response, picked) = cell
        .push_id(region.id.0, |ui| {
            controls::popup(ui, &shown, Some(rect.width()), Size::Small, false, |ui| {
                let none =
                    controls::menu_choice(ui, scene.route(region.route).is_none(), words::NO_ROUTE)
                        .clicked()
                        .then_some(None);
                if !scene.routes.is_empty() {
                    controls::menu_separator(ui);
                }
                scene.routes.iter().fold(none, |picked, route| {
                    let now = region.route == Some(route.id);
                    let on = controls::menu_choice(ui, now, store.route_title(route)).clicked();
                    picked.or(on.then_some(Some(route.id)))
                })
            })
        })
        .inner;
    name_popup(&response, &words::region_route(letter), &shown);
    if let Some(value) = picked.flatten()
        && value != region.route
    {
        editor.set_region(view, region.id, RegionProperty::Route { value });
    }
}

/// The chosen region's size and place, measured from the stage's middle, and its edge blends.
pub fn fields(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    boxed: Rect,
) {
    let look = view.look;
    let small = controls::font(Size::Small);
    let region = scene.chosen.and_then(|i| scene.stage.regions.get(i));
    let heading = match scene.chosen {
        Some(i) => words::region(&stage_tools::letter(i)),
        None => words::NO_REGION.to_owned(),
    };
    // The heading stands in the box's top edge, which stops round it.
    let left = boxed.left() + 10.0;
    let font = semibold(Size::Small.font());
    let wide = ui
        .painter()
        .layout_no_wrap(heading.clone(), font.clone(), look.label)
        .size()
        .x;
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(left - 1.0, boxed.top() - 1.0), vec2(wide + 2.0, 3.0)),
        0,
        look.window,
    );
    words_at(
        ui,
        (left, Align::Min),
        boxed.top(),
        &heading,
        font,
        look.label,
        None,
    );

    // The rows' middles, under the box's top.
    let rows = [19.5, 45.5, 71.5].map(|y| boxed.top() + y);
    let labels = [words::REGION_SIZE, words::LOWER_LEFT, words::UPPER_RIGHT];
    let label_w = labels
        .iter()
        .map(|t| controls::text_width(ui, t, Size::Small).ceil())
        .fold(0.0, f32::max);
    for (text, cy) in labels.into_iter().zip(rows) {
        words_at(
            ui,
            (left + label_w, Align::Max),
            cy,
            text,
            small.clone(),
            look.label,
            None,
        );
    }
    let first = left + label_w + COLUMN_GAP;
    let lock = first + FIELD + COLUMN_GAP;
    let second = lock + LOCK + COLUMN_GAP;
    let (cx, cy) = (
        f64::from(scene.stage.width) / 2.0,
        f64::from(scene.stage.height) / 2.0,
    );
    let place = region.map(Place::of);
    let shown =
        |of: &dyn Fn(Place) -> f64| place.map_or(words::DASH.to_owned(), |p| coordinate(of(p)));
    let fields = [
        (words::REGION_WIDTH, first, 0, shown(&|p| p.width as f64)),
        (words::REGION_HEIGHT, second, 0, shown(&|p| p.height as f64)),
        (words::LOWER_LEFT_X, first, 1, shown(&|p| p.x as f64 - cx)),
        (
            words::LOWER_LEFT_Y,
            second,
            1,
            shown(&|p| cy - p.bottom() as f64),
        ),
    ];
    for (which, (name, x, row, text)) in fields.into_iter().enumerate() {
        let row = rows.get(row).copied().unwrap_or_default();
        let typed = small_field(ui, editor, region, name, &text, (x, row, FIELD), Align::Max);
        if let (Some(typed), Some(region)) = (typed, region) {
            place_typed(view, editor, scene, region, which, &typed);
        }
    }
    for (x, text) in [
        (first, shown(&|p| p.right() as f64 - cx)),
        (second, shown(&|p| cy - p.y as f64)),
    ] {
        let row = rows.get(2).copied().unwrap_or_default();
        words_at(
            ui,
            (x + FIELD, Align::Max),
            row,
            &text,
            small.clone(),
            look.label,
            None,
        );
    }
    let row = rows.first().copied().unwrap_or_default();
    let mut cell = part(ui, centred(lock, LOCK, LOCK, row), boxed);
    if region.is_none() {
        cell.disable();
    }
    let drawing = if editor.locked {
        "colour-locked"
    } else {
        "colour-unlocked"
    };
    if Button::icon(drawing, words::ASPECT_LOCK)
        .size(Size::Small)
        .bezel(Bezel::Borderless)
        .width(LOCK)
        .height(LOCK)
        .show(&mut cell)
        .on_hover_text(words::ASPECT_LOCK_TIP)
        .clicked()
    {
        editor.locked = !editor.locked;
    }
    blends(
        ui,
        view,
        editor,
        scene,
        region,
        boxed,
        second + FIELD + 14.0,
    );
}

const FIELD: f32 = 60.0;
const LOCK: f32 = 18.0;
const COLUMN_GAP: f32 = 6.0;
const BLEND_FIELD: f32 = 46.0;

/// A small field of the chosen region (off with none): what was typed in it, once typing ends.
/// What is typed for one region is not another's, so the field is each region's own.
#[allow(clippy::too_many_arguments)]
pub(super) fn small_field(
    ui: &mut Ui,
    editor: &mut Editor,
    region: Option<&Region>,
    name: &str,
    shown: &str,
    (x, cy, width): (f32, f32, f32),
    align: Align,
) -> Option<String> {
    let rect = centred(x, width, Size::Small.field_height(), cy);
    let mut cell = part(ui, rect, ui.clip_rect());
    if region.is_none() {
        cell.disable();
    }
    let id = region.map(|r| r.id.0);
    cell.push_id(id, |ui| {
        super::field_in(
            ui,
            &mut editor.draft,
            name,
            shown,
            width,
            align,
            Size::Small,
        )
    })
    .inner
}

/// A size or a lower left corner typed. The lower left corner stays where it is for a size, the
/// size for a corner; with the lock on the other side follows in the region's shape.
fn place_typed(
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    region: &Region,
    which: usize,
    typed: &str,
) {
    let stage = scene.size();
    let outside = words::outside_stage(scene.stage.width, scene.stage.height);
    let old = Place::of(region);
    let mut new = old;
    if which < 2 {
        let side = match typed.trim().parse::<i64>() {
            Ok(side) if (1..=i64::from(MAX_STAGE_PIXELS)).contains(&side) => side,
            Ok(side) if side >= 1 => return editor.refuse(outside),
            _ => return editor.refuse(words::BAD_NUMBER),
        };
        let follows = |other: i64, of: i64| {
            let to = side as f64 * other as f64 / of.max(1) as f64;
            (to.round() as i64).max(1)
        };
        if which == 0 {
            new.width = side;
            if editor.locked {
                new.height = follows(old.height, old.width);
            }
        } else {
            new.height = side;
            if editor.locked {
                new.width = follows(old.width, old.height);
            }
        }
        new.y = old.bottom() - new.height;
    } else {
        let Some(value) = typed_coordinate(typed) else {
            return editor.refuse(words::BAD_NUMBER);
        };
        if which == 2 {
            new.x = (value + stage.0 as f64 / 2.0).round() as i64;
        } else {
            new.y = (stage.1 as f64 / 2.0 - value).round() as i64 - new.height;
        }
    }
    if !new.inside(stage) {
        return editor.refuse(outside);
    }
    if new != old
        && let Some(property) = new.property()
    {
        editor.set_region(view, region.id, property);
    }
}

/// The four blend widths in a cross, as the edges they are at, and the box that takes them from
/// the overlaps.
fn blends(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    region: Option<&Region>,
    boxed: Rect,
    left: f32,
) {
    let look = view.look;
    let width = check_width(ui, words::BLEND_AUTO).max(3.0 * BLEND_FIELD + 8.0);
    let middle = left + width / 2.0;
    words_at(
        ui,
        (middle, Align::Center),
        boxed.top() + 19.5,
        words::BLEND,
        controls::font(Size::Small),
        look.label,
        None,
    );
    let auto = region.is_some_and(|r| r.blend.auto);
    let typed_widths = region.map(|r| r.blend.sides());
    let widths = if auto {
        scene.chosen.and_then(|i| scene.widths.get(i).copied())
    } else {
        typed_widths
    };
    let half = BLEND_FIELD / 2.0;
    let out = BLEND_FIELD + 4.0;
    let places = [
        (middle - half, 43.5),
        (middle - half - out, 69.5),
        (middle - half + out, 69.5),
        (middle - half, 95.5),
    ];
    for (side, (name, (x, y))) in words::BLEND_SIDES.into_iter().zip(places).enumerate() {
        let shown = widths
            .and_then(|w| w.get(side).copied())
            .map_or(words::DASH.to_owned(), |w| w.to_string());
        // Widths taken from the overlaps are shown, not typed.
        let of = region.filter(|_| !auto);
        let at = (x, boxed.top() + y, BLEND_FIELD);
        let typed = small_field(ui, editor, of, name, &shown, at, Align::Center);
        if let (Some(typed), Some(region)) = (typed, of) {
            blend_typed(view, editor, region, side, &typed);
        }
    }
    let at = centred(
        middle - check_width(ui, words::BLEND_AUTO) / 2.0,
        width,
        Size::Small.check(),
        boxed.top() + 119.5,
    );
    let mut cell = part(ui, at, boxed);
    if region.is_none() {
        cell.disable();
    }
    let tick = super::tick_of(auto);
    if controls::check(&mut cell, tick, words::BLEND_AUTO, Size::Small)
        .on_hover_text(words::BLEND_AUTO_TIP)
        .clicked()
        && let Some(region) = region
    {
        let value = if auto {
            // Off starts from the widths in force, so nothing changes on the output.
            let [top, left, right, bottom] = widths.unwrap_or_default();
            EdgeBlend {
                auto: false,
                top,
                left,
                right,
                bottom,
            }
        } else {
            EdgeBlend::default()
        };
        editor.set_region(view, region.id, RegionProperty::Blend { value });
    }
}

fn blend_typed(
    view: &mut View<'_>,
    editor: &mut Editor,
    region: &Region,
    side: usize,
    typed: &str,
) {
    // The top and bottom run across the height, the left and right across the width.
    let most = if side == 0 || side == 3 {
        region.height
    } else {
        region.width
    };
    let Some(width) = typed.trim().parse::<u32>().ok().filter(|w| *w <= most) else {
        return editor.refuse(words::bad_blend(most));
    };
    let mut value = region.blend;
    match side {
        0 => value.top = width,
        1 => value.left = width,
        2 => value.right = width,
        _ => value.bottom = width,
    }
    if value != region.blend {
        editor.set_region(view, region.id, RegionProperty::Blend { value });
    }
}

/// New Region, what a drag on the canvas does, and the blends' gamma.
pub fn tools(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, row: Rect) {
    let look = view.look;
    let store = &view.doc.store;
    let cy = row.center().y;
    let w = controls::text_width(ui, words::NEW_REGION, Size::Small).ceil() + 40.0;
    let mut cell = part(ui, centred(row.left(), w, Size::Small.height(), cy), row);
    let (response, picked) = controls::popup(
        &mut cell,
        words::NEW_REGION,
        Some(w),
        Size::Small,
        true,
        |ui| {
            let mut picked: Option<Option<RouteId>> = None;
            for route in scene.routes {
                let title = words::new_region_on(&store.route_title(route));
                if ui.add(controls::menu_item(title)).clicked() {
                    picked = Some(Some(route.id));
                }
            }
            if !scene.routes.is_empty() {
                controls::menu_separator(ui);
            }
            if ui
                .add(controls::menu_item(words::NEW_REGION_NONE))
                .clicked()
            {
                picked = Some(None);
            }
            picked
        },
    );
    name_popup(&response, words::NEW_REGION, words::NEW_REGION);
    if let Some(route) = picked.flatten() {
        let id = RegionId(uuid::Uuid::new_v4());
        let region = Region::whole(id, route, scene.stage.width, scene.stage.height);
        add(view, editor, scene, region);
    }
    let modes = [
        Segment::text(words::MODE_MOVE),
        Segment::text(words::MODE_DRAW),
    ];
    let x = row.left() + w + 10.0;
    let at = Rect::from_min_max(pos2(x, (cy - Size::Small.height() / 2.0).round()), row.max);
    let mut cell = part(ui, at, row);
    let chosen = Some(usize::from(editor.drawing()));
    let mode = controls::segments(
        &mut cell,
        "stage canvas mode",
        &modes,
        chosen,
        Size::Small,
        None,
    );
    if let Some(mode) = mode {
        editor.drawing = Some(mode == 1);
        editor.gesture = None;
        editor.quiet();
    }

    let x = row.right() - BLEND_FIELD;
    let at = centred(x, BLEND_FIELD, Size::Small.field_height(), cy);
    let mut cell = part(ui, at, row);
    let shown = super::trim(scene.stage.blend_gamma.0);
    let typed = super::field_in(
        &mut cell,
        &mut editor.draft,
        words::BLEND_GAMMA,
        &shown,
        BLEND_FIELD,
        Align::Max,
        Size::Small,
    );
    if let Some(typed) = typed {
        match typed_gamma(&typed) {
            Some(value) => editor.set(view, StageProperty::BlendGamma { value }),
            None => editor.refuse(words::bad_gamma(MIN_BLEND_GAMMA, MAX_BLEND_GAMMA)),
        }
    }
    words_at(
        ui,
        (x - 10.0, Align::Max),
        cy,
        words::BLEND_GAMMA,
        controls::font(Size::Small),
        look.label,
        None,
    )
    .on_hover_text(words::BLEND_GAMMA_TIP);
}

/// Adds a region after the others and chooses it.
pub fn add(view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, region: Region) {
    let id = region.id;
    let command = Command::AddRegion {
        stage: scene.stage.id,
        index: scene.stage.regions.len(),
        region,
    };
    editor.edit(view, command);
    editor.before_added = editor.region;
    editor.choose(id);
}
