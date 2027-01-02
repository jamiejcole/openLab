// SPDX-License-Identifier: GPL-3.0-or-later

//! The sidebar, as the macOS app's: the workspace's transport buttons, then two tabs, the cue
//! lists (each opening to show its cues) or the cues that are playing.

pub mod active;
mod lists;
pub mod scrub;

use eframe::egui::{Color32, Rect, Role, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use openlab_core::protocol::WireCueState;

use super::actions::Action;
use super::controls::{self, Segment, Size, State};
use super::remote_strip;
use super::theme::Look;
use super::window::{SidebarTab, View};
use crate::store::Store;
use crate::strings;

/// The room round the sidebar's column and between its parts.
const MARGIN: f32 = 10.0;
const GAP: f32 = 8.0;
/// The transport buttons: their height, the room between them and their pictures' side.
const STRIP: f32 = 44.0;
const STRIP_GAP: f32 = 6.0;
const STRIP_ICON: f32 = 20.0;
/// The tabs' height.
const TABS: f32 = 24.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let whole = ui.max_rect();
    // The panel keeps the width it was given, not the width of what is drawn in it.
    ui.set_min_size(whole.size());
    // The split's line between the list and the sidebar.
    ui.painter().vline(
        whole.left() + 0.5,
        whole.y_range(),
        Stroke::new(1.0, divider(&look)),
    );
    let area = whole.shrink(MARGIN);
    let strip_rect = Rect::from_min_size(area.min, vec2(area.width(), STRIP));
    strip(ui, view, strip_rect);

    let active = active::cues(&view.doc.store);
    let all = &view.doc.store.workspace().cue_lists;
    let carts = all.iter().filter(|l| l.is_cart()).count();
    let lists = all.len() - carts;
    let tabs = Rect::from_min_size(
        pos2(area.left(), strip_rect.bottom() + GAP),
        vec2(area.width(), TABS),
    );
    let chosen = match view.win.sidebar_tab {
        SidebarTab::Lists => 0,
        SidebarTab::Active => 1,
    };
    let names = [
        strings::lists_tab(lists, carts),
        strings::active_count_tab(active.len()),
    ];
    let picked = ui
        .scope_builder(UiBuilder::new().max_rect(tabs), |ui| {
            controls::segments_filling(
                ui,
                "sidebar-tabs",
                &[Segment::text(&names[0]), Segment::text(&names[1])],
                Some(chosen),
                Size::Regular,
                tabs.width(),
            )
        })
        .inner;
    match picked {
        Some(0) => view.win.sidebar_tab = SidebarTab::Lists,
        Some(1) => view.win.sidebar_tab = SidebarTab::Active,
        _ => {}
    }
    let body = Rect::from_min_max(pos2(area.left(), tabs.bottom() + GAP), area.max);
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        remote_strip::as_last_seen(ui, view, |ui, view| match view.win.sidebar_tab {
            SidebarTab::Lists => lists::show(ui, view, body),
            SidebarTab::Active => active::show(ui, view, body, &active),
        });
    });
}

/// The line between the sidebar and what is beside it: AppKit's thin split divider.
fn divider(look: &Look) -> Color32 {
    if look.dark {
        Color32::BLACK
    } else {
        Color32::from_gray(209)
    }
}

/// Whether any cue is playing, waiting or fading (Pause All has something to pause), and whether
/// any is held (Resume All has something to resume).
fn playing_and_held(store: &Store) -> (bool, bool) {
    let mut playing = false;
    let mut held = false;
    for (_, run) in store.active() {
        match run.state {
            WireCueState::Running
            | WireCueState::Fading
            | WireCueState::PreWaiting
            | WireCueState::PostWaiting => playing = true,
            WireCueState::Paused => held = true,
            _ => {}
        }
    }
    (playing, held)
}

/// Reset All, Pause All, Resume All and Panic All as four big buttons. Pause is yellow while a
/// cue plays and Resume green while one is held; with nothing to pause or resume each is greyed.
fn strip(ui: &mut Ui, view: &mut View<'_>, rect: Rect) {
    let look = view.look;
    let (playing, held) = playing_and_held(&view.doc.store);
    // Panic is on for the shows of this computer whatever another's allows.
    let runs = view.doc.control_refusal().is_none();
    let width = ((rect.width() - 3.0 * STRIP_GAP) / 4.0).floor();
    let on_plate = Color32::from_gray(30);
    let buttons: [(Action, Option<&'static str>, bool, Option<Color32>); 4] = [
        (Action::ResetAll, Some("transport-reset"), runs, None),
        (
            Action::PauseAll,
            Some("transport-pause"),
            playing && runs,
            (playing && runs).then_some(look.caution),
        ),
        (
            Action::ResumeAll,
            Some("transport-resume"),
            held && runs,
            (held && runs).then_some(look.green),
        ),
        (Action::Panic, None, true, None),
    ];
    for (i, (action, drawing, enabled, plate)) in buttons.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let x = rect.left() + i as f32 * (width + STRIP_GAP);
        let at = Rect::from_min_size(pos2(x, rect.top()), vec2(width, STRIP));
        let name = if action == Action::Panic {
            strings::PANIC_ALL
        } else {
            strings::action(action)
        };
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(at, ui.scope_id().with(("transport", i)), sense);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
        let state = if enabled {
            State::of(ui, &response)
        } else {
            State::Disabled
        };
        // A coloured button is its colour, with no bezel; else AppKit's square bezel.
        let fill = match plate {
            Some(plate) if state == State::Pressed => plate.gamma_multiply(0.8),
            Some(plate) => plate,
            None => controls::face(&look, state),
        };
        ui.painter().rect_filled(at.shrink(1.0), 6.0, fill);
        let colour = match (plate, enabled) {
            (Some(_), true) => on_plate,
            (_, true) => look.label,
            (_, false) => look.faint,
        };
        let picture = Rect::from_center_size(at.center(), vec2(STRIP_ICON, STRIP_ICON));
        match drawing {
            Some(drawing) => {
                super::svg::paint(ui.painter(), picture, drawing, colour);
            }
            None => panic_picture(ui, picture, colour),
        }
        if response.clicked() {
            view.act(action);
        }
        response.on_hover_text(name);
    }
}

/// Panic All's picture: a square with its lower left half filled, as the Mac draws it.
fn panic_picture(ui: &Ui, rect: Rect, colour: Color32) {
    let painter = ui.painter();
    let frame = rect.shrink(2.0);
    painter.rect_stroke(
        frame,
        2.0,
        Stroke::new(1.5, colour),
        eframe::egui::StrokeKind::Middle,
    );
    painter.add(eframe::egui::Shape::convex_polygon(
        vec![frame.left_top(), frame.left_bottom(), frame.right_bottom()],
        colour,
        Stroke::NONE,
    ));
}
