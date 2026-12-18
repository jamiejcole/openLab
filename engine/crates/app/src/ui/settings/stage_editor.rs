// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage editor, in a plain form: the stage drawn to scale with its regions, and for the
//! chosen region its route, place and size, edge blend, warp mesh and the place of each of its
//! corners; the stage's blend gamma and mask; the test grids. The engine checks every value; a
//! refusal is said and the old value stays.

use eframe::egui::{self, Align2, ComboBox, FontId, Grid, Sense, Stroke, Ui, vec2};
use openlab_core::protocol::Request;
use openlab_core::{
    BlendGamma, Command, EdgeBlend, MAX_REGIONS, MediaRef, Region, RegionId, RegionProperty, Stage,
    StageProperty, WARP_UNIT, Warp, mesh_side,
};

use super::{heading, note, set, tell};
use crate::strings::settings as words;
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::View;

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let Some(id) = view.win.settings.stage else {
        return;
    };
    let doc = view.doc;
    let Some(stage) = doc.store.workspace().stages.iter().find(|s| s.id == id) else {
        view.win.settings.stage = None;
        return;
    };
    // The first region is chosen until another is.
    let chosen = view.win.settings.region;
    if !chosen.is_some_and(|r| stage.regions.iter().any(|x| x.id == r)) {
        view.win.settings.region = stage.regions.first().map(|r| r.id);
    }
    let mut open = true;
    let title = words::stage_editor_title(&stage.name);
    let which = Which::part(Tool::StageEditor, id.0.as_u128());
    tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        // The stage and its regions on the left, the chosen region's values beside them.
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(360.0);
                ui.label(egui::RichText::new(&stage.name).strong());
                canvas(ui, view, stage);
                regions(ui, view, stage);
                stage_form(ui, view, stage);
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("region form")
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        if let Some(region) = view
                            .win
                            .settings
                            .region
                            .and_then(|r| stage.regions.iter().find(|x| x.id == r))
                        {
                            region_form(ui, view, stage, region);
                        }
                    });
                });
        });
    });
    if !open {
        view.win.settings.stage = None;
    }
}

/// The stage to scale, each region an outline with its number; a click chooses a region.
fn canvas(ui: &mut Ui, view: &mut View<'_>, stage: &Stage) {
    let width = ui.available_width().min(360.0);
    let scale = width / stage.width.max(1) as f32;
    let height = (stage.height as f32 * scale).min(240.0);
    let scale = scale.min(height / stage.height.max(1) as f32);
    let (rect, response) =
        ui.allocate_exact_size(vec2(stage.width as f32 * scale, height), Sense::click());
    let painter = ui.painter_at(rect);
    let look = view.look;
    painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
    let mut clicked = None;
    for (n, region) in stage.regions.iter().enumerate() {
        let min = rect.min + vec2(region.x as f32 * scale, region.y as f32 * scale);
        let size = vec2(region.width as f32 * scale, region.height as f32 * scale);
        let area = egui::Rect::from_min_size(min, size);
        let chosen = view.win.settings.region == Some(region.id);
        let colour = if chosen { look.blue } else { look.dim };
        painter.rect_stroke(
            area,
            0.0,
            Stroke::new(2.0, colour),
            egui::StrokeKind::Inside,
        );
        painter.text(
            area.center(),
            Align2::CENTER_CENTER,
            (n + 1).to_string(),
            FontId::proportional(14.0),
            colour,
        );
        if response
            .interact_pointer_pos()
            .is_some_and(|p| response.clicked() && area.contains(p))
        {
            clicked = Some(region.id);
        }
    }
    if clicked.is_some() {
        view.win.settings.region = clicked;
    }
}

fn regions(ui: &mut Ui, view: &mut View<'_>, stage: &Stage) {
    heading(ui, words::REGIONS);
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for (n, region) in stage.regions.iter().enumerate() {
            let on = view.win.settings.region == Some(region.id);
            if ui.selectable_label(on, words::region(n)).clicked() {
                view.win.settings.region = Some(region.id);
            }
        }
    });
    ui.horizontal(|ui| {
        let room = stage.regions.len() < MAX_REGIONS;
        if ui
            .add_enabled(room, egui::Button::new(words::NEW_REGION))
            .clicked()
        {
            let id = RegionId(uuid::Uuid::new_v4());
            let route = view.doc.store.workspace().routes.first().map(|r| r.id);
            let region = Region::whole(id, route, stage.width, stage.height);
            set(
                view,
                Command::AddRegion {
                    stage: stage.id,
                    index: stage.regions.len(),
                    region,
                },
            );
            view.win.settings.region = Some(id);
        }
        if let Some(chosen) = view.win.settings.region
            && ui.button(words::REMOVE_REGION).clicked()
        {
            remove = Some(chosen);
        }
        let all: Vec<RegionId> = stage.regions.iter().map(|r| r.id).collect();
        for (show, name) in [(true, words::SHOW_GRIDS), (false, words::HIDE_GRIDS)] {
            if ui
                .add_enabled(!all.is_empty(), egui::Button::new(name))
                .clicked()
            {
                tell(
                    view,
                    Request::SetRegionGrids {
                        stage: stage.id,
                        regions: all.clone(),
                        show,
                    },
                );
            }
        }
    });
    if let Some(id) = remove {
        set(
            view,
            Command::RemoveRegion {
                stage: stage.id,
                id,
            },
        );
        view.win.settings.region = None;
    }
}

fn region_form(ui: &mut Ui, view: &mut View<'_>, stage: &Stage, region: &Region) {
    let (stage_id, id) = (stage.id, region.id);
    let put = |view: &mut View<'_>, property| {
        set(
            view,
            Command::SetRegionProperty {
                stage: stage_id,
                id,
                property,
            },
        );
    };
    let doc = view.doc;
    let routes = &doc.store.workspace().routes;
    heading(ui, words::REGION_PLACE);
    Grid::new("region").num_columns(2).show(ui, |ui| {
        ui.label(words::COL_ROUTE);
        let mut route = region.route;
        let shown = route
            .and_then(|r| routes.iter().find(|x| x.id == r))
            .map_or(words::NO_ROUTE, |r| r.name.as_str());
        ComboBox::from_id_salt("region route")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut route, None, words::NO_ROUTE);
                for r in routes {
                    ui.selectable_value(&mut route, Some(r.id), &r.name);
                }
            });
        if route != region.route {
            put(view, RegionProperty::Route { value: route });
        }
        ui.end_row();
        let fields = [
            (words::REGION_X, region.x, stage.width.saturating_sub(1), 0),
            (words::REGION_Y, region.y, stage.height.saturating_sub(1), 1),
            (words::COL_WIDTH, region.width, stage.width, 2),
            (words::COL_HEIGHT, region.height, stage.height, 3),
        ];
        for (name, now, max, which) in fields {
            ui.label(name);
            let low = if which >= 2 { 1.0 } else { 0.0 };
            let field = words::region_field(name);
            if let Some(value) =
                super::number(ui, view, &field, f64::from(now), low..=f64::from(max), 60.0)
            {
                let mut bounds = [region.x, region.y, region.width, region.height];
                if let Some(slot) = bounds.get_mut(which) {
                    *slot = value as u32;
                }
                let [x, y, width, height] = bounds;
                put(
                    view,
                    RegionProperty::Bounds {
                        x,
                        y,
                        width,
                        height,
                        blend: None,
                    },
                );
            }
            ui.end_row();
        }
    });

    heading(ui, words::BLEND);
    let blend = region.blend;
    let mut auto = blend.auto;
    if ui.checkbox(&mut auto, words::BLEND_AUTO).changed() {
        let value = EdgeBlend {
            auto,
            ..view.win.sent.blend(view.out, stage_id, id).unwrap_or(blend)
        };
        put(view, RegionProperty::Blend { value });
    }
    if !blend.auto {
        Grid::new("blend").num_columns(8).show(ui, |ui| {
            let sides = [
                (words::LEFT, blend.left, 0),
                (words::RIGHT, blend.right, 1),
                (words::TOP, blend.top, 2),
                (words::BOTTOM, blend.bottom, 3),
            ];
            for (name, now, which) in sides {
                ui.label(name);
                let field = words::blend_field(name);
                let max = f64::from(region.width.max(region.height));
                if let Some(value) =
                    super::number(ui, view, &field, f64::from(now), 0.0..=max, 50.0)
                {
                    let mut new = view.win.sent.blend(view.out, stage_id, id).unwrap_or(blend);
                    let value = value as u32;
                    match which {
                        0 => new.left = value,
                        1 => new.right = value,
                        2 => new.top = value,
                        _ => new.bottom = value,
                    }
                    put(view, RegionProperty::Blend { value: new });
                }
            }
        });
    }

    // An unwarped region is the flat 1 x 1 mesh: moving a corner warps it, and a mesh that is
    // flat again is stored as no warp.
    heading(ui, words::WARP);
    let flat = Warp::identity(1, 1);
    let warp = region.warp.as_ref().unwrap_or(&flat);
    ui.horizontal(|ui| {
        let (mut columns, mut rows) = (warp.columns, warp.rows);
        for (name, value) in [
            (words::MESH_ACROSS, &mut columns),
            (words::MESH_DOWN, &mut rows),
        ] {
            ui.label(name);
            ComboBox::from_id_salt(name)
                .selected_text(value.to_string())
                .width(40.0)
                .show_ui(ui, |ui| {
                    for n in [1u8, 2, 4, 8, 16, 32] {
                        ui.selectable_value(value, n, n.to_string());
                    }
                });
        }
        if (columns, rows) != (warp.columns, warp.rows) {
            put(view, RegionProperty::MeshSplits { columns, rows });
        }
        if ui
            .add_enabled(region.warp.is_some(), egui::Button::new(words::WARP_RESET))
            .clicked()
        {
            put(view, RegionProperty::Warp { value: None });
        }
    });
    corners(ui, view, stage_id, region, warp);
}

/// Where each node of a coarse mesh is on the route, in percent of its width and height. A finer
/// mesh is too many to list here; it is reset or re-meshed.
fn corners(
    ui: &mut Ui,
    view: &mut View<'_>,
    stage: openlab_core::StageId,
    region: &Region,
    warp: &Warp,
) {
    let (w, h) = (mesh_side(warp.columns), mesh_side(warp.rows));
    let nodes_x = usize::from(warp.columns) + 1;
    let nodes_y = usize::from(warp.rows) + 1;
    if nodes_x * nodes_y > 25 {
        note(ui, view, words::WARP_TOO_FINE);
        return;
    }
    let route = region
        .route
        .and_then(|r| view.doc.store.workspace().routes.iter().find(|x| x.id == r));
    let kind = route.map(|r| r.warp).unwrap_or_default();
    Grid::new("warp nodes").num_columns(3).show(ui, |ui| {
        for ny in 0..nodes_y {
            for nx in 0..nodes_x {
                let at = 3 * ny * w + 3 * nx;
                let Some(point) = warp.points.get(at).copied() else {
                    continue;
                };
                ui.label(words::node(nx, ny));
                for (axis, coordinate) in point.into_iter().enumerate() {
                    let now = f64::from(coordinate) * 100.0 / f64::from(WARP_UNIT);
                    let name = words::node_axis(nx, ny, axis);
                    if let Some(value) = super::number(ui, view, &name, now, 0.0..=100.0, 60.0) {
                        let mut new = warp.clone();
                        let moved = (value / 100.0 * f64::from(WARP_UNIT)).round() as u32;
                        if let Some(slot) = new.points.get_mut(at).and_then(|p| p.get_mut(axis)) {
                            *slot = moved;
                        }
                        if kind != openlab_core::WarpKind::Bezier {
                            new.straighten();
                        }
                        set(
                            view,
                            Command::SetRegionProperty {
                                stage,
                                id: region.id,
                                property: RegionProperty::Warp { value: Some(new) },
                            },
                        );
                    }
                }
                ui.end_row();
            }
        }
    });
    let _ = h;
}

fn stage_form(ui: &mut Ui, view: &mut View<'_>, stage: &Stage) {
    let id = stage.id;
    let put = |view: &mut View<'_>, property| {
        set(view, Command::SetStageProperty { id, property });
    };
    heading(ui, words::STAGE_LOOK);
    Grid::new("stage look").num_columns(2).show(ui, |ui| {
        let max = f64::from(openlab_core::MAX_STAGE_PIXELS);
        for (i, column) in [words::COL_WIDTH, words::COL_HEIGHT]
            .into_iter()
            .enumerate()
        {
            ui.label(column);
            let now = if i == 0 { stage.width } else { stage.height };
            let name = words::stage_field(column);
            if let Some(value) = super::number(ui, view, &name, f64::from(now), 1.0..=max, 60.0) {
                let (width, height) = if i == 0 {
                    (value as u32, stage.height)
                } else {
                    (stage.width, value as u32)
                };
                put(
                    view,
                    StageProperty::Size {
                        width,
                        height,
                        regions: None,
                    },
                );
            }
            ui.end_row();
        }
        ui.label(words::COL_LAYER);
        let name = words::stage_field(words::COL_LAYER);
        let layer = f64::from(stage.layer);
        if let Some(value) = super::number(ui, view, &name, layer, 0.0..=1000.0, 60.0) {
            put(
                view,
                StageProperty::Layer {
                    value: value as u16,
                },
            );
        }
        ui.end_row();
        ui.label("");
        let keep = stage.keep_black;
        if crate::ui::controls::check(
            ui,
            super::tick_of(keep),
            words::KEEP_BLACK,
            crate::ui::controls::Size::Regular,
        )
        .clicked()
        {
            put(view, StageProperty::KeepBlack { value: !keep });
        }
        ui.end_row();
        ui.label(words::BLEND_GAMMA);
        let now = stage.blend_gamma.0;
        if let Some(value) = super::number(ui, view, words::BLEND_GAMMA, now, 0.1..=5.0, 50.0) {
            put(
                view,
                StageProperty::BlendGamma {
                    value: BlendGamma(value),
                },
            );
        }
        ui.end_row();
        ui.label(words::MASK);
        let shown = stage
            .mask
            .as_ref()
            .map(|m| m.as_str().to_owned())
            .unwrap_or_default();
        let state = &mut view.win.settings;
        if let Some(path) = super::text(ui, state, words::MASK, &shown, 280.0) {
            let path = path.trim();
            let value = (!path.is_empty()).then(|| MediaRef::new(path));
            put(view, StageProperty::Mask { value });
        }
        ui.end_row();
    });
    note(ui, view, words::MASK_NOTE);
}
