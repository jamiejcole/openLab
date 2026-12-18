// SPDX-License-Identifier: GPL-3.0-or-later

//! Video: the stages cues play on and the output routes their regions are shown through, with
//! the display each route is shown on on this computer. A stage's regions, warps, blends and mask
//! are edited in the stage editor; its monitor window is drawn by the stage host.

use eframe::egui::{Button, ComboBox, Grid, Ui};
use openlab_core::protocol::Request;
use openlab_core::{
    Command, MAX_ROUTE_PIXELS, MAX_STAGE_PIXELS, OutputRoute, RouteId, RouteProperty, RouteScaling,
    Stage, StageId, StageProperty, WarpKind,
};

use super::{note, set, tell};
use crate::strings::settings as words;
use crate::ui::window::View;

pub fn stages(ui: &mut Ui, view: &mut View<'_>) {
    note(ui, view, words::STAGES_NOTE);
    let doc = view.doc;
    let stages = &doc.store.workspace().stages;
    let mut remove = None;
    Grid::new("stages")
        .num_columns(7)
        .striped(true)
        .show(ui, |ui| {
            for title in [
                words::COL_NAME,
                words::COL_WIDTH,
                words::COL_HEIGHT,
                words::COL_LAYER,
                words::KEEP_BLACK,
            ] {
                ui.label(title);
            }
            ui.end_row();
            for (at, stage) in stages.iter().enumerate() {
                stage_row(ui, view, at, stage);
                ui.horizontal(|ui| {
                    if ui.button(words::EDIT).clicked() {
                        view.win.settings.stage = Some(stage.id);
                        view.win.settings.region = stage.regions.first().map(|r| r.id);
                    }
                    let open = monitor_open(view, stage.id);
                    if ui.add(Button::selectable(open, words::MONITOR)).clicked() {
                        tell(
                            view,
                            Request::SetStageMonitor {
                                stage: stage.id,
                                open: !open,
                            },
                        );
                    }
                    if ui.button(words::REMOVE).clicked() {
                        remove = Some(stage.id);
                    }
                });
                ui.end_row();
            }
        });
    if let Some(id) = remove {
        set(view, Command::RemoveStage { id });
    }
    if ui.button(words::NEW_STAGE).clicked() {
        let names: Vec<&str> = stages.iter().map(|s| s.name.as_str()).collect();
        let name = words::free_name(words::STAGE_NAME, &names);
        let stage = Stage::new(StageId(uuid::Uuid::new_v4()), name, 1920, 1080);
        set(
            view,
            Command::AddStage {
                index: stages.len(),
                stage,
            },
        );
    }
}

fn monitor_open(view: &View<'_>, stage: StageId) -> bool {
    view.win
        .settings
        .route_displays
        .as_ref()
        .is_some_and(|(_, stages)| stages.iter().any(|s| s.stage == stage && s.monitor))
}

fn stage_row(ui: &mut Ui, view: &mut View<'_>, at: usize, stage: &Stage) {
    let id = stage.id;
    let put = |view: &mut View<'_>, property| {
        set(view, Command::SetStageProperty { id, property });
    };
    let state = &mut view.win.settings;
    let name = words::row_field(words::COL_NAME, at);
    if let Some(value) = super::text(ui, state, &name, &stage.name, 120.0) {
        put(view, StageProperty::Name { value });
    }
    let max = f64::from(MAX_STAGE_PIXELS);
    let size = [
        (words::COL_WIDTH, stage.width),
        (words::COL_HEIGHT, stage.height),
    ];
    for (i, (column, now)) in size.into_iter().enumerate() {
        let name = words::row_field(column, at);
        if let Some(value) = super::number(ui, view, &name, f64::from(now), 1.0..=max, 50.0) {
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
    }
    let name = words::row_field(words::COL_LAYER, at);
    let layer = f64::from(stage.layer);
    if let Some(value) = super::number(ui, view, &name, layer, 0.0..=1000.0, 40.0) {
        put(
            view,
            StageProperty::Layer {
                value: value as u16,
            },
        );
    }
    let mut keep = stage.keep_black;
    if ui.checkbox(&mut keep, "").changed() {
        put(view, StageProperty::KeepBlack { value: keep });
    }
}

pub fn outputs(ui: &mut Ui, view: &mut View<'_>) {
    note(ui, view, words::ROUTES_NOTE);
    let doc = view.doc;
    let routes = &doc.store.workspace().routes;
    let mut remove = None;
    Grid::new("routes")
        .num_columns(9)
        .striped(true)
        .show(ui, |ui| {
            for title in [
                words::COL_NAME,
                words::COL_WIDTH,
                words::COL_HEIGHT,
                words::COL_ROTATION,
                words::COL_SCALING,
                words::COL_WARP,
                words::REAR,
                words::COL_DISPLAY,
            ] {
                ui.label(title);
            }
            ui.end_row();
            for (at, route) in routes.iter().enumerate() {
                route_row(ui, view, at, route);
                ui.horizontal(|ui| {
                    let shown = guides_shown(view, route.id);
                    if ui.add(Button::selectable(shown, words::GUIDES)).clicked() {
                        tell(
                            view,
                            Request::SetRouteGuides {
                                routes: vec![route.id],
                                show: !shown,
                            },
                        );
                    }
                    if ui.button(words::REMOVE).clicked() {
                        remove = Some(route.id);
                    }
                });
                ui.end_row();
            }
        });
    if let Some(id) = remove {
        set(view, Command::RemoveRoute { id });
        view.win.settings.refresh();
    }
    if ui.button(words::NEW_ROUTE).clicked() {
        let names: Vec<&str> = routes.iter().map(|r| r.name.as_str()).collect();
        let name = words::free_name(words::ROUTE_NAME, &names);
        let route = OutputRoute::new(RouteId(uuid::Uuid::new_v4()), name, 1920, 1080);
        set(
            view,
            Command::AddRoute {
                index: routes.len(),
                route,
                regions: Vec::new(),
            },
        );
        view.win.settings.refresh();
    }
    if view
        .win
        .settings
        .displays
        .as_ref()
        .is_some_and(Vec::is_empty)
    {
        note(ui, view, words::NO_DISPLAYS);
    }
}

fn guides_shown(view: &View<'_>, route: RouteId) -> bool {
    view.win
        .settings
        .route_displays
        .as_ref()
        .is_some_and(|(routes, _)| routes.iter().any(|r| r.route == route && r.guides))
}

fn route_row(ui: &mut Ui, view: &mut View<'_>, at: usize, route: &OutputRoute) {
    let id = route.id;
    let put = |view: &mut View<'_>, property| {
        set(view, Command::SetRouteProperty { id, property });
    };
    let state = &mut view.win.settings;
    let name = words::row_field(words::COL_NAME, at);
    if let Some(value) = super::text(ui, state, &name, &route.name, 110.0) {
        put(view, RouteProperty::Name { value });
    }
    let max = f64::from(MAX_ROUTE_PIXELS);
    for (i, (column, now)) in [
        (words::COL_WIDTH, route.width),
        (words::COL_HEIGHT, route.height),
    ]
    .into_iter()
    .enumerate()
    {
        let name = words::row_field(column, at);
        if let Some(value) = super::number(ui, view, &name, f64::from(now), 1.0..=max, 50.0) {
            let (width, height) = if i == 0 {
                (value as u32, route.height)
            } else {
                (route.width, value as u32)
            };
            put(view, RouteProperty::Size { width, height });
        }
    }
    let mut rotation = route.rotation;
    ComboBox::from_id_salt(("rotation", at))
        .selected_text(format!("{rotation}\u{b0}"))
        .width(50.0)
        .show_ui(ui, |ui| {
            for value in [0, 90, 180, 270] {
                ui.selectable_value(&mut rotation, value, format!("{value}\u{b0}"));
            }
        });
    if rotation != route.rotation {
        put(view, RouteProperty::Rotation { value: rotation });
    }
    let mut scaling = route.scaling;
    ComboBox::from_id_salt(("scaling", at))
        .selected_text(words::scaling(scaling))
        .width(70.0)
        .show_ui(ui, |ui| {
            for value in [
                RouteScaling::Fill,
                RouteScaling::Fit,
                RouteScaling::Stretch,
                RouteScaling::Centre,
            ] {
                ui.selectable_value(&mut scaling, value, words::scaling(value));
            }
        });
    if scaling != route.scaling {
        put(view, RouteProperty::Scaling { value: scaling });
    }
    let mut warp = route.warp;
    ComboBox::from_id_salt(("warp kind", at))
        .selected_text(words::warp_kind(warp))
        .width(80.0)
        .show_ui(ui, |ui| {
            for value in [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier] {
                ui.selectable_value(&mut warp, value, words::warp_kind(value));
            }
        });
    if warp != route.warp {
        put(view, RouteProperty::WarpKind { value: warp });
    }
    let mut rear = route.rear_projection;
    if ui.checkbox(&mut rear, "").changed() {
        put(view, RouteProperty::RearProjection { value: rear });
    }
    display(ui, view, at, route);
}

/// The display the route is shown on on this computer.
fn display(ui: &mut Ui, view: &mut View<'_>, at: usize, route: &OutputRoute) {
    let displays = view.win.settings.displays.clone().unwrap_or_default();
    let now = view
        .win
        .settings
        .route_displays
        .as_ref()
        .and_then(|(routes, _)| routes.iter().find(|r| r.route == route.id))
        .and_then(|r| r.mapping.as_ref())
        .map(|m| (m.display.clone(), m.name.clone()));
    let mut chosen = now.as_ref().map(|(id, _)| id.clone());
    let shown = now
        .as_ref()
        .map_or(words::NO_DISPLAY, |(_, name)| name.as_str());
    ComboBox::from_id_salt(("display", at))
        .selected_text(shown)
        .width(150.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen, None, words::NO_DISPLAY);
            for display in &displays {
                let text = words::display(&display.name, display.width, display.height);
                ui.selectable_value(&mut chosen, Some(display.id.clone()), text);
            }
        });
    if chosen != now.map(|(id, _)| id) {
        tell(
            view,
            Request::SetRouteDisplay {
                route: route.id,
                display: chosen,
                partial: None,
            },
        );
    }
}

/// Output Devices: the displays this computer has, one a row.
pub fn devices(ui: &mut Ui, view: &mut View<'_>) {
    let Some(displays) = view.win.settings.displays.clone() else {
        ui.label(words::ASKING);
        return;
    };
    for (i, d) in displays.iter().enumerate() {
        ui.label(format!(
            "{} {} {}x{} {}",
            i + 1,
            d.name,
            d.width,
            d.height,
            d.fps
        ));
    }
}
