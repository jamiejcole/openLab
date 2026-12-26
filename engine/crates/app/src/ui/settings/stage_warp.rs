// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage editor's Warping tab: the chosen region's middle and chosen point on its output
//! route, its mesh cells and the resets; the route shown, its warping and the point links; and
//! the canvas, where every region of the stage on that route is drawn as it is warped. A point, a
//! side or a whole region is dragged there; W, A, S and D pick the next point and the arrows move
//! it. A point linked to another region's takes that one along in the same undo step.

use eframe::egui::{
    self, Align, Align2, Color32, Mesh, Painter, Pos2, Rect, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{
    Command, OutputRoute, Region, RegionId, RegionProperty, RouteProperty, Warp, WarpKind,
};

use super::part;
use super::stage_canvas::{fitted, scrolled};
use super::stage_editor::{
    Editor, STEPPER, Scene, arrows, centred, coordinate, name_popup, rule, take_keys,
    typed_coordinate, words_at,
};
use super::stage_table::small_field;
use super::stage_tools;
use super::warp_tools::{self as warps, P, Side};
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::semibold;
use crate::ui::window::View;

/// The room round the route, and how near a press must be to take a point or a side, a side from
/// inside the region, and a guide line a dragged point, in points.
const MARGIN: f32 = 16.0;
const GRAB: f32 = 6.0;
const INSIDE_GRAB: f32 = 14.0;
const SNAP: f32 = 8.0;

/// What a drag on the canvas is moving.
#[derive(Clone, Copy, Debug)]
enum Part {
    Point(usize),
    /// The whole region, by this point of it if one was taken with Alt.
    Whole(Option<usize>),
    /// A side; only across it when it was taken from inside the region.
    Side(Side, bool),
}

/// A drag on the canvas: every step is worked out from the warps it began with.
#[derive(Clone, Debug)]
pub struct Gesture {
    region: RegionId,
    part: Part,
    starts: Vec<(RegionId, Warp)>,
    from: Pos2,
    key: String,
}

/// The chosen region, its output route and the regions of the stage on it.
struct Shown<'a> {
    region: &'a Region,
    warp: Warp,
    route: &'a OutputRoute,
    kind: WarpKind,
    /// The regions on the route, each with its place in the stage.
    all: Vec<(usize, &'a Region)>,
}

impl<'a> Shown<'a> {
    fn of(scene: &Scene<'a>) -> Option<Self> {
        let region = scene.stage.regions.get(scene.chosen?)?;
        let route = scene.route(region.route)?;
        let all = scene
            .stage
            .regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.route == Some(route.id))
            .collect();
        Some(Self {
            region,
            warp: warps::of(region.warp.as_ref()),
            route,
            kind: route.warp,
            all,
        })
    }

    fn size(&self) -> (f64, f64) {
        (
            f64::from(self.route.width.max(1)),
            f64::from(self.route.height.max(1)),
        )
    }

    /// A place on the route in pixels from its centre, up being more.
    fn pixels(&self, p: P) -> P {
        let (w, h) = self.size();
        [(p[0] - 0.5) * w, (0.5 - p[1]) * h]
    }

    fn starts(&self) -> Vec<(RegionId, Warp)> {
        self.all
            .iter()
            .map(|(_, r)| (r.id, warps::of(r.warp.as_ref())))
            .collect()
    }
}

/// The chosen point, where the region chosen still has it and its kind lets it be moved.
fn chosen_point(editor: &mut Editor, shown: &Shown<'_>) -> Option<usize> {
    let (region, i) = editor.point?;
    let there = region == shown.region.id && warps::editable(&shown.warp, shown.kind).contains(&i);
    if !there {
        editor.point = None;
    }
    there.then_some(i)
}

fn set_warp(scene: &Scene<'_>, id: RegionId, value: Option<Warp>) -> Command {
    Command::SetRegionProperty {
        stage: scene.stage.id,
        id,
        property: RegionProperty::Warp { value },
    }
}

/// `region`'s warp made `warp`, and every point linked to the one that `moved` (from where, to
/// where) taken along, from the warps in `starts`.
fn moved_with_links(
    scene: &Scene<'_>,
    shown: &Shown<'_>,
    region: RegionId,
    warp: Warp,
    moved: Option<([u32; 2], P)>,
    starts: &[(RegionId, Warp)],
) -> Command {
    let mut commands = vec![set_warp(scene, region, Some(warp))];
    if let Some((from, to)) = moved {
        for (id, start) in starts.iter().filter(|(id, _)| *id != region) {
            if let Some(followed) = warps::follow(start, shown.kind, from, to) {
                commands.push(set_warp(scene, *id, Some(followed)));
            }
        }
    }
    together(commands)
}

/// Several commands as one undo step; one as it is.
fn together(mut commands: Vec<Command>) -> Command {
    match (commands.len(), commands.pop()) {
        (1, Some(only)) => only,
        (_, last) => {
            commands.extend(last);
            Command::Transaction { commands }
        }
    }
}

/// The box beside the table.
pub fn fields(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    boxed: Rect,
) {
    let look = view.look;
    let small = controls::font(Size::Small);
    let shown = Shown::of(scene);
    let on = shown.is_some();
    let ink = controls::ink(&look, on);
    let left = boxed.left() + 10.0;
    let at = |y: f32| boxed.top() + y;
    let heading = match scene.chosen {
        Some(i) => words::region(&stage_tools::letter(i)),
        None => words::NO_REGION.to_owned(),
    };
    words_at(
        ui,
        (left, Align::Min),
        at(26.0),
        &heading,
        semibold(Size::Small.font()),
        look.label,
        None,
    );

    let label_w = [words::WARP_MIDDLE, words::WARP_POINT]
        .map(|t| controls::text_width(ui, t, Size::Small).ceil())
        .into_iter()
        .fold(0.0, f32::max);
    let first = left + label_w + 6.0;
    let second = first + FIELD + 6.0;
    let point = shown.as_ref().and_then(|s| chosen_point(editor, s));
    let middle = shown
        .as_ref()
        .map(|s| s.pixels(warps::middle(&s.warp, s.kind)));
    let of_point = shown
        .as_ref()
        .zip(point)
        .and_then(|(s, i)| Some(s.pixels(warps::point(&s.warp, i)?)));
    let rows = [
        (
            words::WARP_MIDDLE,
            52.0,
            [words::WARP_MIDDLE_X, words::WARP_MIDDLE_Y],
            middle,
        ),
        (
            words::WARP_POINT,
            85.0,
            [words::WARP_POINT_X, words::WARP_POINT_Y],
            of_point,
        ),
    ];
    for (row, (label, y, names, now)) in rows.into_iter().enumerate() {
        words_at(
            ui,
            (left, Align::Min),
            at(y),
            label,
            small.clone(),
            look.label,
            None,
        );
        for (axis, (name, x)) in names.into_iter().zip([first, second]).enumerate() {
            let text = now
                .and_then(|p| p.get(axis).copied())
                .map_or(words::DASH.to_owned(), coordinate);
            let of = shown.as_ref().filter(|_| now.is_some()).map(|s| s.region);
            let typed = small_field(ui, editor, of, name, &text, (x, at(y), FIELD), Align::Max);
            if let (Some(typed), Some(shown)) = (typed, &shown) {
                let point = if row == 1 { point } else { None };
                place_typed(view, editor, scene, shown, point, axis, &typed);
            }
        }
    }

    // The mesh: a title, the two counts with their steppers, and what each counts.
    let mesh = second + FIELD + 14.0;
    let times = controls::text_width(ui, "\u{d7}", Size::Small).ceil();
    let side = COUNT + 2.0 + STEPPER.x;
    let end = mesh + 2.0 * side + 8.0 + times;
    words_at(
        ui,
        ((mesh + end) / 2.0, Align::Center),
        at(48.0),
        words::MESH,
        small.clone(),
        look.label,
        None,
    );
    words_at(
        ui,
        (mesh + side + 4.0, Align::Min),
        at(67.0),
        "\u{d7}",
        small.clone(),
        look.label,
        None,
    );
    let (columns, down) = shown
        .as_ref()
        .map_or((1, 1), |s| (s.warp.columns, s.warp.rows));
    let mut cells = [columns, down];
    let sides = [
        (mesh, words::MESH_ACROSS_STEPPER, words::MESH_ACROSS),
        (
            mesh + side + 8.0 + times,
            words::MESH_DOWN_STEPPER,
            words::MESH_DOWN,
        ),
    ];
    for (n, (x, name, caption)) in cells.iter_mut().zip(sides) {
        words_at(
            ui,
            (x + COUNT, Align::Max),
            at(70.0),
            &n.to_string(),
            small.clone(),
            ink,
            None,
        );
        let rect = centred(x + COUNT + 2.0, STEPPER.x, STEPPER.y, at(70.0));
        let mut cell = part(ui, rect, boxed);
        if !on {
            cell.disable();
        }
        // Each step doubles or halves the cells.
        match controls::stepper_sized(&mut cell, name, name, Size::Small) {
            s if s > 0 && *n < openlab_core::MAX_MESH_SPLITS => *n *= 2,
            s if s < 0 && *n > 1 => *n /= 2,
            _ => {}
        }
        words_at(
            ui,
            (x + side / 2.0, Align::Center),
            at(89.0),
            caption,
            egui::FontId::proportional(Size::Small.font() - 1.0),
            look.label_dim,
            None,
        );
    }
    if let Some(shown) = &shown
        && cells != [columns, down]
    {
        let [columns, rows] = cells;
        editor.point = None;
        editor.set_region(
            view,
            shown.region.id,
            RegionProperty::MeshSplits { columns, rows },
        );
    }
    rule(
        ui,
        Rect::from_min_max(pos2(left, at(103.0)), pos2(end - 6.0, at(104.0))),
    );

    // Both give one cell filling the route: a region always fills its route, its place on the
    // stage saying what of the stage it shows.
    let label = words_at(
        ui,
        (left, Align::Min),
        at(123.0),
        words::WARP_RESET,
        small,
        look.label,
        None,
    );
    let resets = [
        (words::WARP_REGION_SIZE, words::WARP_REGION_SIZE_TIP),
        (words::WARP_WHOLE_ROUTE, words::WARP_WHOLE_ROUTE_TIP),
    ];
    let each = resets
        .iter()
        .map(|(t, _)| Button::new(t).size(Size::Small).fitting(ui).x)
        .fold(0.0, f32::max);
    let mut x = label.rect.right() + 8.0;
    for (text, tip) in resets {
        let mut cell = part(ui, centred(x, each, Size::Small.height(), at(123.0)), boxed);
        if !on {
            cell.disable();
        }
        let clicked = Button::new(text)
            .size(Size::Small)
            .width(each)
            .show(&mut cell)
            .on_hover_text(tip)
            .clicked();
        if clicked
            && let Some(shown) = &shown
            && shown.region.warp.is_some()
        {
            editor.point = None;
            editor.edit(view, set_warp(scene, shown.region.id, None));
        }
        x += each + 8.0;
    }
}

const FIELD: f32 = 56.0;
const COUNT: f32 = 22.0;

/// The region's middle (no `point`) or a point's place typed, in pixels from the route's centre.
fn place_typed(
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    shown: &Shown<'_>,
    point: Option<usize>,
    axis: usize,
    typed: &str,
) {
    let Some(value) = typed_coordinate(typed) else {
        return editor.refuse(words::BAD_NUMBER);
    };
    let (w, h) = shown.size();
    let to = |at: P| -> P {
        if axis == 0 {
            [value / w + 0.5, at[1]]
        } else {
            [at[0], 0.5 - value / h]
        }
    };
    if let Some(i) = point {
        if let Some(at) = warps::point(&shown.warp, i) {
            put_point(view, editor, scene, shown, &shown.starts(), i, to(at));
        }
        return;
    }
    let middle = warps::middle(&shown.warp, shown.kind);
    let to = to(middle);
    let warp = warps::translate(
        &shown.warp,
        shown.kind,
        to[0] - middle[0],
        to[1] - middle[1],
    );
    if warp != shown.warp {
        editor.edit(view, set_warp(scene, shown.region.id, Some(warp)));
    }
}

/// Puts the chosen region's point at `to`, as one edit; gives the warps it leaves.
fn put_point(
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    shown: &Shown<'_>,
    starts: &[(RegionId, Warp)],
    i: usize,
    to: P,
) -> Vec<(RegionId, Warp)> {
    let id = shown.region.id;
    let mut after = starts.to_vec();
    let Some(start) = starts.iter().find(|(r, _)| *r == id).map(|(_, w)| w) else {
        return after;
    };
    let warp = warps::move_point(start, shown.kind, i, to);
    let (Some(from), Some(at)) = (start.points.get(i).copied(), warps::point(&warp, i)) else {
        return after;
    };
    if warp == *start {
        return after;
    }
    for (other, w) in &mut after {
        if *other == id {
            w.clone_from(&warp);
        } else if let Some(followed) = warps::follow(w, shown.kind, from, at) {
            *w = followed;
        }
    }
    let command = moved_with_links(scene, shown, id, warp, Some((from, at)), starts);
    editor.edit(view, command);
    after
}

/// The output route shown, how it warps, and the links of its regions' points.
pub fn tools(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, row: Rect) {
    let look = view.look;
    let small = controls::font(Size::Small);
    let cy = row.center().y;
    let shown = Shown::of(scene);
    let gear = icon_popup_width();
    let mut x = row.right() - gear;
    let mut cell = part(ui, centred(x, gear, Size::Small.height(), cy), row);
    if shown.is_none() {
        cell.disable();
    }
    let (response, picked) = controls::popup(&mut cell, "", Some(gear), Size::Small, true, |ui| {
        let link = ui
            .add(controls::menu_item(words::WARP_LINK))
            .clicked()
            .then_some(true);
        let unlink = ui
            .add(controls::menu_item(words::WARP_UNLINK))
            .clicked()
            .then_some(false);
        link.or(unlink)
    });
    name_popup(&response, words::WARP_LINKS, "");
    let icon = Rect::from_center_size(pos2(response.rect.left() + 16.0, cy), vec2(14.0, 14.0));
    icons::draw(
        cell.painter(),
        icon,
        Icon::Drawing("settings"),
        controls::ink(&look, shown.is_some()),
    );
    if let (Some(link), Some(shown)) = (picked.flatten(), &shown) {
        set_links(view, editor, scene, shown, link);
    }

    let kinds = [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier];
    let titles = kinds.map(words::warp_kind);
    let w = controls::popup_width(ui, &titles, Size::Small);
    x -= 6.0 + w;
    let mut cell = part(ui, centred(x, w, Size::Small.height(), cy), row);
    if shown.is_none() {
        cell.disable();
    }
    let kind = shown.as_ref().map_or(WarpKind::Perspective, |s| s.kind);
    let title = words::warp_kind(kind);
    let (response, picked) = controls::popup(&mut cell, title, Some(w), Size::Small, false, |ui| {
        kinds.into_iter().fold(None, |picked, kind| {
            let words = words::warp_kind(kind);
            let on = controls::menu_choice(ui, words == title, words).clicked();
            picked.or(on.then_some(kind))
        })
    });
    name_popup(&response, words::WARP_KIND, title);
    if let (Some(value), Some(shown)) = (picked.flatten(), &shown)
        && value != kind
    {
        editor.edit(
            view,
            Command::SetRouteProperty {
                id: shown.route.id,
                property: RouteProperty::WarpKind { value },
            },
        );
    }
    let label = words_at(
        ui,
        (x - 6.0, Align::Max),
        cy,
        words::WARP_KIND,
        small.clone(),
        look.label,
        None,
    );
    let viewing = words_at(
        ui,
        (row.left(), Align::Min),
        cy,
        words::WARP_VIEWING,
        small,
        look.label,
        None,
    );
    let from = viewing.rect.right() + 6.0;
    let title = shown.as_ref().map_or(words::DASH.to_owned(), |s| {
        view.doc.store.route_title(s.route)
    });
    words_at(
        ui,
        (from, Align::Min),
        cy,
        &title,
        semibold(Size::Small.font()),
        look.label,
        Some(label.rect.left() - 12.0 - from),
    )
    .on_hover_text(&title);
}

/// A small pull-down's width with an icon for its title.
fn icon_popup_width() -> f32 {
    46.0
}

/// Links the points of the route's regions that lie at one place, or unlinks every one: one step.
fn set_links(
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    shown: &Shown<'_>,
    link: bool,
) {
    let starts = shown.starts();
    let now: Vec<Warp> = starts.iter().map(|(_, w)| w.clone()).collect();
    let to = if link {
        warps::link_meeting(&now, shown.kind)
    } else {
        let mut to = now.clone();
        for warp in &mut to {
            warp.linked.clear();
        }
        to
    };
    let commands: Vec<Command> = starts
        .iter()
        .zip(to)
        .filter(|((_, was), warp)| was != warp)
        .map(|((id, _), warp)| set_warp(scene, *id, Some(warp)))
        .collect();
    if !commands.is_empty() {
        editor.edit(view, together(commands));
    }
}

/// The guide lines' pop-up at the foot, ending at `right`.
pub fn guide_lines(
    ui: &mut Ui,
    view: &View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    row: Rect,
    right: f32,
) {
    let choices: Vec<(u8, u8)> = (1..=4)
        .flat_map(|rows| (1..=4).map(move |columns| (columns, rows)))
        .collect();
    let (columns, rows) = editor.guides;
    let title = words::guide_lines(columns, rows);
    let w = controls::popup_width(ui, &[&title], Size::Small);
    let x = right - w;
    let mut cell = part(ui, centred(x, w, Size::Small.height(), row.center().y), row);
    if Shown::of(scene).is_none() {
        cell.disable();
    }
    let (response, picked) =
        controls::popup(&mut cell, &title, Some(w), Size::Small, false, |ui| {
            choices.iter().fold(None, |picked, (c, r)| {
                let on = controls::menu_choice(
                    ui,
                    editor.guides == (*c, *r),
                    words::guide_lines(*c, *r),
                )
                .clicked();
                picked.or(on.then_some((*c, *r)))
            })
        });
    name_popup(&response, words::WARP_GUIDES_POPUP, &title);
    if let Some(guides) = picked.flatten() {
        editor.guides = guides;
    }
    words_at(
        ui,
        (x - 4.0, Align::Max),
        row.center().y,
        words::WARP_GUIDES,
        controls::font(Size::Small),
        view.look.label,
        None,
    );
}

pub fn canvas(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    room: Rect,
) {
    let size = Shown::of(scene).map_or((1920, 1080), |s| (s.route.width, s.route.height));
    scrolled(
        ui,
        view,
        editor,
        room,
        size,
        MARGIN,
        |ui, view, editor, area| {
            let response = ui.interact(
                area,
                ui.make_persistent_id("warp canvas"),
                Sense::click_and_drag(),
            );
            response.widget_info(|| WidgetInfo::labeled(Role::Image, true, words::WARP_CANVAS));
            let frame = fitted(area, size, MARGIN);
            let Some(shown) = Shown::of(scene) else {
                editor.warp_gesture = None;
                if let Some(i) = scene.chosen {
                    let text = words::warp_no_route(&stage_tools::letter(i));
                    let middle = room.center();
                    let font = controls::font(Size::Regular);
                    let colour = view.look.label_dim;
                    words_at(
                        ui,
                        (middle.x, Align::Center),
                        middle.y,
                        &text,
                        font,
                        colour,
                        Some(room.width()),
                    );
                }
                return;
            };
            if !frame.is_positive() {
                return;
            }
            pointer(ui, view, editor, scene, &shown, frame, &response);
            if take_keys(ui, editor, &response) {
                keys(ui, view, editor, scene, &shown);
            }
            let point = chosen_point(editor, &shown);
            draw(
                ui.painter(),
                &view.look,
                editor.guides,
                &shown,
                point,
                frame,
            );
        },
    );
}

/// A place on the route as a point on the canvas.
fn on(frame: Rect, p: P) -> Pos2 {
    frame.min + vec2(p[0] as f32, p[1] as f32) * frame.size()
}

fn outline(frame: Rect, warp: &Warp, kind: WarpKind) -> Vec<Pos2> {
    warps::outline(warp, kind)
        .into_iter()
        .map(|p| on(frame, p))
        .collect()
}

/// Whether `p` lies inside the closed outline.
fn within(outline: &[Pos2], p: Pos2) -> bool {
    let ends = outline.iter().skip(1).chain(outline.first());
    outline.iter().zip(ends).fold(false, |inside, (a, b)| {
        let crosses =
            (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x;
        inside != crosses
    })
}

/// How far `p` is from the line from `a` to `b`.
fn away(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let line = b - a;
    let length = line.length_sq();
    let t = if length > 0.0 {
        ((p - a).dot(line) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p - (a + line * t)).length()
}

/// What a press at `p` takes: the chosen region's point or side, else the region under it, the
/// chosen one first.
fn taken(shown: &Shown<'_>, frame: Rect, p: Pos2, alt: bool) -> Option<(RegionId, Part)> {
    let kind = shown.kind;
    let id = shown.region.id;
    let near = warps::editable(&shown.warp, kind)
        .into_iter()
        .filter_map(|i| {
            let away = (on(frame, warps::point(&shown.warp, i)?) - p).length();
            (away <= GRAB).then_some((i, away))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((i, _)) = near {
        let part = if alt {
            Part::Whole(Some(i))
        } else {
            Part::Point(i)
        };
        return Some((id, part));
    }
    let inside = within(&outline(frame, &shown.warp, kind), p);
    let side = Side::ALL
        .into_iter()
        .filter_map(|side| {
            let line: Vec<Pos2> = warps::edge(&shown.warp, kind, side)
                .into_iter()
                .map(|p| on(frame, p))
                .collect();
            let away = line
                .iter()
                .zip(line.iter().skip(1))
                .map(|(a, b)| away(p, *a, *b))
                .min_by(f32::total_cmp)?;
            Some((side, away))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((side, away)) = side {
        if away <= GRAB {
            return Some((id, Part::Side(side, false)));
        }
        if away <= INSIDE_GRAB && inside {
            return Some((id, Part::Side(side, true)));
        }
    }
    if inside {
        return Some((id, Part::Whole(None)));
    }
    shown
        .all
        .iter()
        .rev()
        .find(|(_, r)| {
            let warp = warps::of(r.warp.as_ref());
            within(&outline(frame, &warp, kind), p)
        })
        .map(|(_, r)| (r.id, Part::Whole(None)))
}

#[allow(clippy::too_many_arguments)]
fn pointer(
    ui: &Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    scene: &Scene<'_>,
    shown: &Shown<'_>,
    frame: Rect,
    response: &egui::Response,
) {
    let (pressed, down, at, origin, modifiers) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
            i.pointer.press_origin(),
            i.modifiers,
        )
    });
    if pressed
        && response.contains_pointer()
        && let Some(p) = origin.or(at)
    {
        editor.warp_gesture = None;
        if let Some((region, part)) = taken(shown, frame, p, modifiers.alt) {
            if region != shown.region.id {
                editor.choose(region);
                editor.point = None;
            }
            if let Part::Point(i) | Part::Whole(Some(i)) = part {
                editor.point = Some((region, i));
            }
            editor.warp_gesture = Some(Gesture {
                region,
                part,
                starts: shown.starts(),
                from: p,
                key: uuid::Uuid::new_v4().to_string(),
            });
        }
    }
    let (Some(p), Some(gesture)) = (at, editor.warp_gesture.take()) else {
        return;
    };
    // Its region went, or left the route, while it was dragged: the drag ends.
    let Some((_, region)) = shown.all.iter().find(|(_, r)| r.id == gesture.region) else {
        return;
    };
    if p != gesture.from
        && let Some((warp, moved)) =
            dragged(&gesture, shown.kind, frame, p, modifiers, editor.guides)
        && warp != warps::of(region.warp.as_ref())
    {
        let command = moved_with_links(scene, shown, gesture.region, warp, moved, &gesture.starts);
        editor.drag(view, command, &gesture.key);
    }
    if down {
        editor.warp_gesture = Some(gesture);
    }
}

/// The place of a warp's point, as the model holds it, and where it went.
type MovedPoint = ([u32; 2], P);

/// The dragged region's warp with the pointer at `p`, and the point that moved, if one alone did:
/// its place before, as the model holds it, and after. Shift makes the move a tenth as long; a
/// point goes to the guide lines and the route's edges near it unless Ctrl is held.
fn dragged(
    gesture: &Gesture,
    kind: WarpKind,
    frame: Rect,
    p: Pos2,
    modifiers: egui::Modifiers,
    guides: (u8, u8),
) -> Option<(Warp, Option<MovedPoint>)> {
    let start = gesture
        .starts
        .iter()
        .find(|(id, _)| *id == gesture.region)
        .map(|(_, w)| w)?;
    let scale = if modifiers.shift { 0.1 } else { 1.0 };
    let by = (p - gesture.from) / frame.size() * scale;
    let (dx, dy) = (f64::from(by.x), f64::from(by.y));
    let near = [
        f64::from(SNAP / frame.width()),
        f64::from(SNAP / frame.height()),
    ];
    let to = |i: usize| -> Option<(P, P)> {
        let from = warps::point(start, i)?;
        let to = [from[0] + dx, from[1] + dy];
        let to = if modifiers.command {
            to
        } else {
            warps::snap(to, guides, near)
        };
        Some((from, to))
    };
    Some(match gesture.part {
        Part::Point(i) => {
            let (_, to) = to(i)?;
            let warp = warps::move_point(start, kind, i, to);
            let moved = (start.points.get(i).copied()?, warps::point(&warp, i)?);
            (warp, Some(moved))
        }
        Part::Whole(by) => {
            let (dx, dy) = match by {
                Some(i) => {
                    let (from, to) = to(i)?;
                    (to[0] - from[0], to[1] - from[1])
                }
                None => (dx, dy),
            };
            (warps::translate(start, kind, dx, dy), None)
        }
        Part::Side(side, across) => (warps::move_side(start, kind, side, (dx, dy), across), None),
    })
}

/// W, A, S and D choose the next point that way (the first one with none chosen); an arrow moves
/// the chosen point a pixel of the route, ten with Shift.
fn keys(ui: &Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, shown: &Shown<'_>) {
    let picks: Vec<(i32, i32)> = ui.input(|i| {
        i.events
            .iter()
            .filter_map(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return None;
                };
                if modifiers.command || modifiers.alt {
                    return None;
                }
                match key {
                    egui::Key::W => Some((0, -1)),
                    egui::Key::A => Some((-1, 0)),
                    egui::Key::S => Some((0, 1)),
                    egui::Key::D => Some((1, 0)),
                    _ => None,
                }
            })
            .collect()
    });
    for (dx, dy) in picks {
        let next = match chosen_point(editor, shown) {
            None => Some(0),
            Some(i) => warps::beside(&shown.warp, shown.kind, i, dx, dy),
        };
        if let Some(i) = next {
            editor.point = Some((shown.region.id, i));
        }
    }
    let Some(i) = chosen_point(editor, shown) else {
        return;
    };
    let (w, h) = shown.size();
    let mut now = shown.starts();
    for (dx, dy, _) in arrows(ui) {
        let at = now
            .iter()
            .find(|(id, _)| *id == shown.region.id)
            .and_then(|(_, warp)| warps::point(warp, i));
        if let Some(at) = at {
            let to = [at[0] + dx as f64 / w, at[1] + dy as f64 / h];
            now = put_point(view, editor, scene, shown, &now, i, to);
        }
    }
}

fn draw(
    painter: &Painter,
    look: &crate::ui::theme::Look,
    guides: (u8, u8),
    shown: &Shown<'_>,
    point: Option<usize>,
    frame: Rect,
) {
    let kind = shown.kind;
    painter.rect_filled(frame, 0, Color32::from_gray(128));
    let clipped = painter.with_clip_rect(frame.intersect(painter.clip_rect()));
    // The chosen region last, over the others.
    let (chosen, others): (Vec<_>, Vec<_>) =
        shown.all.iter().partition(|(_, r)| r.id == shown.region.id);
    for (i, region) in others.into_iter().chain(chosen.iter().copied()) {
        let warp = warps::of(region.warp.as_ref());
        let colour = stage_tools::colour(i);
        let alpha = if region.id == shown.region.id {
            0.7
        } else {
            0.45
        };
        fill(&clipped, frame, &warp, kind, colour.gamma_multiply(alpha));
        let [r, g, b, _] = colour.to_array();
        let [r, g, b] = [r, g, b].map(|c| (f32::from(c) * 0.55).round() as u8);
        let darker = Color32::from_rgb(r, g, b).gamma_multiply(0.9);
        for line in warps::mesh_lines(&warp, kind) {
            let line: Vec<Pos2> = line.into_iter().map(|p| on(frame, p)).collect();
            clipped.add(Shape::line(line, Stroke::new(0.75, darker)));
        }
        clipped.add(Shape::closed_line(
            outline(frame, &warp, kind),
            Stroke::new(1.0, darker),
        ));
    }

    let dashes = Stroke::new(1.0, Color32::from_white_alpha(140));
    let (columns, rows) = guides;
    for c in 1..columns {
        let part = f32::from(c) / f32::from(columns);
        let x = (frame.left() + frame.width() * part).round() + 0.5;
        let line = [pos2(x, frame.top()), pos2(x, frame.bottom())];
        painter.extend(Shape::dashed_line(&line, dashes, 4.0, 4.0));
    }
    for r in 1..rows {
        let part = f32::from(r) / f32::from(rows);
        let y = (frame.top() + frame.height() * part).round() + 0.5;
        let line = [pos2(frame.left(), y), pos2(frame.right(), y)];
        painter.extend(Shape::dashed_line(&line, dashes, 4.0, 4.0));
    }
    painter.rect_stroke(
        frame,
        0,
        Stroke::new(1.0, Color32::from_rgb(140, 115, 230)),
        StrokeKind::Inside,
    );
    if !chosen.is_empty() {
        points(painter, look.yellow, shown, point, frame);
    }
}

/// The warped region filled: its cells as triangles, a curve's cut finer.
fn fill(painter: &Painter, frame: Rect, warp: &Warp, kind: WarpKind, colour: Color32) {
    let (columns, rows) = (u32::from(warp.columns), u32::from(warp.rows));
    let cut = if kind == WarpKind::Bezier {
        (64 / columns.max(rows).max(1)).clamp(2, 8)
    } else {
        1
    };
    let (across, down) = (columns * cut, rows * cut);
    let mut mesh = Mesh::default();
    for y in 0..=down {
        for x in 0..=across {
            let u = f64::from(x) / f64::from(across.max(1));
            let v = f64::from(y) / f64::from(down.max(1));
            mesh.colored_vertex(on(frame, warp.map(kind, u, v)), colour);
        }
    }
    for y in 0..down {
        for x in 0..across {
            let i = y * (across + 1) + x;
            mesh.add_triangle(i, i + 1, i + across + 1);
            mesh.add_triangle(i + 1, i + across + 1, i + across + 2);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// The chosen region's outline, its middle's mark and its points.
fn points(
    painter: &Painter,
    yellow: Color32,
    shown: &Shown<'_>,
    chosen: Option<usize>,
    frame: Rect,
) {
    let (warp, kind) = (&shown.warp, shown.kind);
    painter.add(Shape::closed_line(
        outline(frame, warp, kind),
        Stroke::new(1.5, yellow),
    ));
    let thin = Stroke::new(1.0, yellow);
    let mark = Rect::from_center_size(on(frame, warps::middle(warp, kind)), vec2(10.0, 10.0));
    painter.rect_stroke(mark, 0, thin, StrokeKind::Middle);
    painter.line_segment([mark.left_center(), mark.right_center()], thin);
    painter.line_segment([mark.center_top(), mark.center_bottom()], thin);
    let bezier = kind == WarpKind::Bezier;
    if bezier {
        // Each curve's handle joined to the cell's corner nearest it.
        let join = Stroke::new(0.5, yellow.gamma_multiply(0.6));
        for i in 0..warp.points.len() {
            let (x, y) = warps::place(warp, i);
            if warps::is_node(warp, i) || !(x % 3 == 0 || y % 3 == 0) {
                continue;
            }
            let node = warps::index(warp, (x + 1) / 3 * 3, (y + 1) / 3 * 3);
            if let (Some(a), Some(b)) = (warps::point(warp, i), warps::point(warp, node)) {
                painter.line_segment([on(frame, a), on(frame, b)], join);
            }
        }
    }
    let per = if bezier { 3.0 } else { 1.0 };
    let spacing = (frame.width() / (f32::from(warp.columns) * per))
        .min(frame.height() / (f32::from(warp.rows) * per));
    for i in warps::editable(warp, kind) {
        let Some(p) = warps::point(warp, i).map(|p| on(frame, p)) else {
            continue;
        };
        // Smaller where a fine mesh leaves little room between them.
        let full: f32 = if warps::is_node(warp, i) { 4.5 } else { 3.0 };
        let radius = full.min((spacing * 0.3).max(1.0));
        let line = Stroke::new((radius * 0.4).min(1.5), yellow);
        let inside = if chosen == Some(i) {
            yellow
        } else {
            Color32::from_gray(51).gamma_multiply(0.6)
        };
        let linked = u32::try_from(i).is_ok_and(|i| warp.linked.contains(&i));
        if linked {
            let r = radius + 1.0;
            let corners = [
                Align2::CENTER_TOP,
                Align2::RIGHT_CENTER,
                Align2::CENTER_BOTTOM,
                Align2::LEFT_CENTER,
            ]
            .map(|a| a.pos_in_rect(&Rect::from_center_size(p, vec2(2.0 * r, 2.0 * r))));
            painter.add(Shape::convex_polygon(corners.to_vec(), inside, line));
        } else {
            painter.circle(p, radius, inside, line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inside, outside and in the notch of an outline that is not convex.
    #[test]
    fn a_press_is_inside_the_outline_it_is_in() {
        let shape = [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (5.0, 2.0),
            (0.0, 10.0),
        ]
        .map(|(x, y)| pos2(x, y));
        assert!(within(&shape, pos2(1.0, 5.0)));
        assert!(!within(&shape, pos2(5.0, 6.0)));
        assert!(!within(&shape, pos2(12.0, 5.0)));
        assert_eq!(away(pos2(5.0, -3.0), pos2(0.0, 0.0), pos2(10.0, 0.0)), 3.0);
    }
}
