// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a drag's pointer is, over the app's windows. The window a drag starts in keeps the
//! system's pointer until the button comes up, also outside itself, so where the pointer is over
//! another of the app's windows is worked out from screen places: a list window takes what is
//! carried out of the workspace window, and a window of ours kept over the others covers what is
//! under it.

use eframe::egui::{Context, Event, Order, PointerButton, Pos2, Rect, Ui};

use openlab_core::CueListId;

use super::window::Window;

/// What is carried to a cue list from outside it, or up and down the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cargo {
    /// The type of a new cue, from the toolbar or the toolbox.
    Kind(&'static str),
    /// A cue list or cart, from the sidebar: a target for the cue it is let go on, or put in another
    /// place among the lists.
    List(CueListId),
}

/// It as the window it was picked up in carries it, in screen pixels (each window has its own
/// scale).
#[derive(Clone, Copy, Debug)]
pub struct Carried {
    pub what: Cargo,
    pub at: Pos2,
    /// The window it was picked up in, which is in front of the other windows but ours that float.
    pub home: Option<Rect>,
    /// Let go in this pass.
    pub released: bool,
}

/// Something carried into the window being drawn from another, in this window's points.
#[derive(Clone, Copy, Debug)]
pub struct Foreign {
    pub at: Pos2,
    pub released: bool,
}

/// The window being drawn, on the screen in pixels; `None` where the system does not say.
pub fn screen_rect(ctx: &Context) -> Option<Rect> {
    let (inner, minimized) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().minimized));
    let inner = inner.filter(|_| minimized != Some(true))?;
    let scale = ctx.pixels_per_point();
    Some(Rect::from_min_max(
        (inner.min.to_vec2() * scale).to_pos2(),
        (inner.max.to_vec2() * scale).to_pos2(),
    ))
}

fn origin(ctx: &Context) -> eframe::egui::Vec2 {
    ctx.input(|i| i.viewport().inner_rect)
        .map_or_default(|r| r.min.to_vec2())
}

pub fn to_screen(ctx: &Context, at: Pos2) -> Pos2 {
    ((at.to_vec2() + origin(ctx)) * ctx.pixels_per_point()).to_pos2()
}

pub fn from_screen(ctx: &Context, at: Pos2) -> Pos2 {
    (at.to_vec2() / ctx.pixels_per_point() - origin(ctx)).to_pos2()
}

/// The pointer of a drag over `ui`'s window: `None` where one of our other windows, drawn inside
/// it or floating over it on the screen, is in the way.
pub fn drag_at(ui: &Ui, win: &Window) -> Option<Pos2> {
    if let Some(foreign) = win.foreign {
        return Some(foreign.at);
    }
    let ctx = ui.ctx();
    let at = ctx.input(|i| i.pointer.latest_pos())?;
    if floated_over(ctx, win, at) {
        return None;
    }
    // The window's own panels are in the background layer, which is not always listed.
    let above = ctx
        .layer_id_at(at)
        .is_some_and(|layer| layer != ui.layer_id() && layer.order != Order::Background);
    (!above).then_some(at)
}

/// Whether dragged cues are copied, not moved: Alt is held, or was as the button came up.
pub fn copies(ctx: &Context) -> bool {
    ctx.input(|i| {
        let released = i.events.iter().rev().find_map(|event| match event {
            Event::PointerButton {
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
                ..
            } => Some(modifiers.alt),
            _ => None,
        });
        released.unwrap_or(i.modifiers.alt)
    })
}

/// Whether a window of ours that floats is over `at` of the window being drawn.
pub fn floated_over(ctx: &Context, win: &Window, at: Pos2) -> bool {
    let at = to_screen(ctx, at);
    win.float.iter().any(|float| float.contains(at))
}

/// What is carried out of the workspace window, where the list window being drawn in `ui` takes
/// it: over it, and neither over the window it came from, which is in front, nor over one that
/// floats.
pub fn handed(ui: &Ui, win: &Window) -> Option<(Cargo, Foreign)> {
    let carried = win.carried?;
    let ctx = ui.ctx();
    let at = from_screen(ctx, carried.at);
    let taken = if ctx.embed_viewports() {
        // Drawn inside the workspace window: the layers say which is on top.
        ctx.layer_id_at(at) == Some(ui.layer_id())
    } else {
        // A minimised window has no place on the screen and takes nothing.
        screen_rect(ctx).is_some_and(|own| own.contains(carried.at))
            && !carried.home.is_some_and(|home| home.contains(carried.at))
            && !win.float.iter().any(|float| float.contains(carried.at))
    };
    let foreign = Foreign {
        at,
        released: carried.released,
    };
    taken.then_some((carried.what, foreign))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use eframe::egui::{self, pos2, vec2};

    use super::*;

    /// A window at (100, 50) on a screen at twice the points: a point of it and its screen pixel
    /// go both ways, and another window floating over that pixel covers it.
    #[test]
    fn a_floating_window_covers_what_is_under_it_on_the_screen() {
        let ctx = Context::default();
        let mut input = egui::RawInput::default();
        let info = egui::ViewportInfo {
            inner_rect: Some(Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))),
            native_pixels_per_point: Some(2.0),
            ..Default::default()
        };
        input.viewports.insert(egui::ViewportId::ROOT, info);
        let mut win = Window::new(
            &crate::ui::tool_window::tests::doc(),
            crate::prefs::Layout::default(),
        );
        let mut done = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx();
            let at = pos2(10.0, 20.0);
            assert_eq!(to_screen(ctx, at), pos2(220.0, 140.0));
            assert_eq!(from_screen(ctx, to_screen(ctx, at)), at);
            assert!(!floated_over(ctx, &win, at));
            win.float = vec![Rect::from_min_size(pos2(200.0, 100.0), vec2(100.0, 100.0))];
            assert!(floated_over(ctx, &win, at));
            assert!(!floated_over(ctx, &win, pos2(400.0, 20.0)));
        });
        done.textures_delta.clear();
    }
}
