// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows of their own beside a workspace window (the settings, the status, the editors), as
//! the macOS app opens them: each at the Mac's size, never under its least, centred over the
//! window that opened it the first time and where it was left after that. The window keeps the
//! keys from the workspace window, as a window in front does on the Mac: GO and the hotkeys do
//! nothing there, Esc still panics, Ctrl+W closes it.
//!
//! Where the system gives no windows of their own (the headless test harness), the same window
//! is drawn inside the workspace window, over the list, as before.

use std::collections::HashMap;

use eframe::egui::{
    self, Context, Key, KeyboardShortcut, Modifiers, Pos2, Rect, Ui, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId, pos2, vec2,
};

use super::actions::Action;
use super::window::{Do, SCREEN_RESERVE, View};

/// The windows a workspace window opens beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Settings,
    PatchEditor,
    StageEditor,
    SettingsImport,
    Status,
    Preferences,
    MissingFiles,
    Overrides,
    CopyMedia,
    PreshowCheck,
    About,
    Inspector,
    List,
}

/// How a window opens: its inside the first time, the least it can be made, and whether the
/// operator can resize it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub size: Vec2,
    pub least: Vec2,
    pub resizable: bool,
}

impl Spec {
    const fn sized(w: f32, h: f32, least_w: f32, least_h: f32) -> Self {
        Self {
            size: vec2(w, h),
            least: vec2(least_w, least_h),
            resizable: true,
        }
    }

    const fn fixed(w: f32, h: f32) -> Self {
        Self {
            size: vec2(w, h),
            least: vec2(w, h),
            resizable: false,
        }
    }
}

impl Tool {
    /// The macOS app's size for the window, its least and whether it resizes. The inspector's
    /// window is the least workspace window's width and the least docked inspector with its
    /// 28-point footer at least; it opens three quarters as wide as the workspace window (800 to
    /// 1200) and as high as the docked inspector and its footer, which its caller gives instead.
    pub const fn spec(self) -> Spec {
        match self {
            Self::Settings => Spec::sized(900.0, 710.0, 808.0, 710.0),
            Self::PatchEditor => Spec::sized(640.0, 540.0, 520.0, 460.0),
            Self::StageEditor => Spec::sized(900.0, 700.0, 700.0, 480.0),
            Self::SettingsImport => Spec::fixed(420.0, 360.0),
            Self::Status => Spec::sized(820.0, 480.0, 520.0, 300.0),
            Self::Preferences => Spec::sized(500.0, 330.0, 500.0, 330.0),
            Self::MissingFiles => Spec::sized(720.0, 440.0, 520.0, 320.0),
            Self::Overrides => Spec::fixed(320.0, 220.0),
            Self::CopyMedia => Spec::fixed(420.0, 200.0),
            Self::PreshowCheck => Spec::sized(520.0, 400.0, 400.0, 300.0),
            Self::About => Spec::fixed(320.0, 240.0),
            Self::Inspector => Spec::sized(1200.0, 348.0, 800.0, 208.0),
            Self::List => Spec::sized(760.0, 480.0, 480.0, 200.0),
        }
    }
}

/// One window: the tool, and which of them where there can be several (a patch, a stage or a
/// list's id; 0 where there is one).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Which {
    pub tool: Tool,
    pub part: u128,
}

impl Which {
    pub const fn of(tool: Tool) -> Self {
        Self { tool, part: 0 }
    }

    pub const fn part(tool: Tool, part: u128) -> Self {
        Self { tool, part }
    }
}

/// A window's place on the screen: its outer top-left corner and its inside, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub corner: Option<Pos2>,
    pub size: Vec2,
}

/// Where a workspace window's tool windows are, so each opens again where it was left.
#[derive(Debug, Default)]
pub struct Frames {
    /// Where each window was last seen.
    seen: HashMap<Which, Place>,
    /// The place each open window was opened at, and the pass it was last drawn in: the system
    /// is told only once, so a window the operator moves is not put back.
    open: HashMap<Which, (Place, u64)>,
}

impl Frames {
    /// Where `which` was last seen, if it has been open.
    pub fn seen(&self, which: Which) -> Option<Place> {
        self.seen.get(&which).copied()
    }

    /// The place a window opens at in this pass: where it was opened, while it stays open;
    /// else where it was last seen; else `first`.
    fn place(&mut self, which: Which, pass: u64, first: impl FnOnce() -> Place) -> Place {
        let place = match self.open.get(&which) {
            Some((place, last)) if last.saturating_add(1) >= pass => *place,
            _ => self.seen.get(&which).copied().unwrap_or_else(first),
        };
        self.open.insert(which, (place, pass));
        place
    }

    fn closed(&mut self, which: Which) {
        self.open.remove(&which);
    }
}

/// Where a window of inside `spec` first opens beside the window at `owner` (its outer frame)
/// on a monitor of `monitor` points: centred across it and a quarter of the room below its top,
/// as AppKit centres a window on its screen, made smaller to fit the monitor but never under
/// its least. No corner when the owner is not known: the system places it.
pub fn first_place(spec: Spec, owner: Option<Rect>, monitor: Option<Vec2>) -> Place {
    let room = monitor
        .filter(|m| m.is_finite() && m.x > 1.0 && m.y > 1.0)
        .map(|m| m - SCREEN_RESERVE);
    let size = room.map_or(spec.size, |r| spec.size.min(r).max(spec.least));
    let corner = owner.filter(|o| o.is_finite()).map(|o| {
        // The title bar the system adds, which the Mac counts in the frame it centres.
        let frame_h = size.y + TITLE_BAR;
        let x = o.center().x - size.x / 2.0;
        let y = o.top() + ((o.height() - frame_h) / 4.0).max(0.0);
        pos2(x.round(), y.round())
    });
    Place { corner, size }
}

/// A title bar's usual height on Windows, in points.
const TITLE_BAR: f32 = 31.0;

/// What a window did in this pass besides what it drew.
#[derive(Debug, Default)]
pub struct Shown<R> {
    /// What the contents returned; `None` when the window is closed.
    pub inner: Option<R>,
    /// Esc was pressed while the window had the keys.
    pub escape: bool,
}

/// Draws `which` as a window of its own while `open`, titled `title`, with `add` drawing its
/// inside. `open` goes false when the operator closes it. `owner` is the workspace window's
/// viewport and `room` its part under the GO area, where the window is drawn when the system
/// gives no windows of their own. `spec` is usually `which.tool.spec()`.
#[allow(clippy::too_many_arguments)]
pub fn show_in<R>(
    ctx: &Context,
    frames: &mut Frames,
    owner: u64,
    which: Which,
    spec: Spec,
    title: &str,
    room: Rect,
    open: &mut bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Shown<R> {
    if !*open {
        frames.closed(which);
        return Shown {
            inner: None,
            escape: false,
        };
    }
    if ctx.embed_viewports() {
        let inner = inside(ctx, owner, which, spec, title, room, open, add);
        if !*open {
            frames.closed(which);
        }
        return Shown {
            inner,
            escape: false,
        };
    }
    let (owner_rect, monitor) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size));
    let pass = ctx.cumulative_pass_nr();
    let place = frames.place(which, pass, || first_place(spec, owner_rect, monitor));
    let mut builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(place.size)
        .with_min_inner_size(spec.least)
        .with_resizable(spec.resizable)
        .with_minimize_button(spec.resizable)
        .with_maximize_button(spec.resizable);
    if let Some(corner) = place.corner {
        builder = builder.with_position(corner);
    }
    let id = viewport(owner, which);
    // The system calls a window's drawing once a pass; `add` is taken by that call.
    let mut add = Some(add);
    let (inner, escape, close, seen) = ctx.show_viewport_immediate(id, builder, |ui, _| {
        let (escape, close, seen) = ui.input_mut(|i| {
            let escape = i.consume_key(Modifiers::NONE, Key::Escape);
            let close = i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::W))
                || i.viewport().close_requested();
            let v = i.viewport();
            let seen = v.inner_rect.map(|inner| Place {
                corner: v.outer_rect.map(|o| o.min),
                size: inner.size(),
            });
            (escape, close, seen)
        });
        let inner = add
            .take()
            .map(|add| egui::CentralPanel::default().show(ui, add).inner);
        (inner, escape, close, seen)
    });
    if let Some(seen) = seen.filter(|s| s.size.x > 1.0 && s.size.y > 1.0) {
        frames.seen.insert(which, seen);
    }
    if close {
        *open = false;
        frames.closed(which);
    }
    Shown { inner, escape }
}

/// [`show_in`] for a workspace window: its frames, viewport and room are the view's, and Esc
/// in the window panics as it does everywhere.
pub fn show<R>(
    ctx: &Context,
    view: &mut View<'_>,
    which: Which,
    title: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui, &mut View<'_>) -> R,
) -> Option<R> {
    let mut frames = std::mem::take(&mut view.win.tools);
    let owner = view.win.key.0;
    let room = view.win.below_go;
    let shown = show_in(
        ctx,
        &mut frames,
        owner,
        which,
        which.tool.spec(),
        title,
        room,
        open,
        |ui| add(ui, view),
    );
    view.win.tools = frames;
    if shown.escape {
        view.out.push(Do::Act(Action::Panic));
    }
    shown.inner
}

/// Brings `which` to the front, as choosing an open window's command does on the Mac.
pub fn front(ctx: &Context, owner: u64, which: Which) {
    if !ctx.embed_viewports() {
        ctx.send_viewport_cmd_to(viewport(owner, which), ViewportCommand::Focus);
    }
}

fn viewport(owner: u64, which: Which) -> ViewportId {
    ViewportId::from_hash_of(("tool window", owner, which))
}

/// The window drawn inside the workspace window, over the list, kept off the GO area.
#[allow(clippy::too_many_arguments)]
fn inside<R>(
    ctx: &Context,
    owner: u64,
    which: Which,
    spec: Spec,
    title: &str,
    room: Rect,
    open: &mut bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let size = if room.is_positive() {
        spec.size.min(room.size())
    } else {
        spec.size
    };
    let mut window = egui::Window::new(title)
        .id(egui::Id::unique(("tool window", owner, which)))
        .open(open)
        .collapsible(false)
        .resizable(spec.resizable)
        .default_size(size);
    if room.is_positive() {
        window = window
            .default_pos(room.min + (room.size() - size).max(Vec2::ZERO) / 2.0)
            .constrain_to(room);
    }
    window.show(ctx, add).and_then(|r| r.inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first time, a window is centred across the window that opened it, a quarter of the
    /// spare height below its top, as AppKit centres one; on a small monitor it is made smaller,
    /// never under its least; with no owner known the system places it.
    #[test]
    fn a_window_first_opens_centred_over_its_owner_and_fits_its_monitor() {
        let owner = Rect::from_min_size(pos2(100.0, 50.0), vec2(1200.0, 900.0));
        let spec = Tool::Status.spec();
        let place = first_place(spec, Some(owner), Some(vec2(1920.0, 1080.0)));
        assert_eq!(place.size, vec2(820.0, 480.0));
        let corner = place.corner.unwrap();
        assert_eq!(corner.x, 100.0 + (1200.0 - 820.0) / 2.0);
        assert_eq!(corner.y, (50.0 + (900.0 - 480.0 - TITLE_BAR) / 4.0).round());

        let small = first_place(
            Tool::Settings.spec(),
            Some(owner),
            Some(vec2(1024.0, 768.0)),
        );
        assert_eq!(
            small.size,
            vec2(900.0, 710.0)
                .min(vec2(1024.0, 768.0) - SCREEN_RESERVE)
                .max(vec2(808.0, 710.0))
        );
        assert!(small.size.y >= 710.0, "never under its least");

        let nowhere = first_place(spec, None, None);
        assert_eq!(
            nowhere,
            Place {
                corner: None,
                size: spec.size
            }
        );
    }

    /// A window opens where it was opened while it stays open (a move by the operator is not
    /// undone), and once closed opens again where it was last seen.
    #[test]
    fn a_window_reopens_where_it_was_left() {
        let mut frames = Frames::default();
        let which = Which::of(Tool::Settings);
        let first = Place {
            corner: Some(pos2(10.0, 20.0)),
            size: vec2(900.0, 710.0),
        };
        assert_eq!(frames.place(which, 1, || first), first);
        let moved = Place {
            corner: Some(pos2(300.0, 200.0)),
            size: vec2(1000.0, 760.0),
        };
        frames.seen.insert(which, moved);
        assert_eq!(frames.place(which, 2, || first), first, "kept while open");
        frames.closed(which);
        assert_eq!(frames.place(which, 3, || first), moved, "where it was left");
        // A pass without it is a close too (its drawer returned early).
        assert_eq!(frames.place(which, 9, || first), moved);
        assert_eq!(frames.seen(which), Some(moved));
        // Another patch's editor is a window of its own.
        let other = Which::part(Tool::PatchEditor, 7);
        assert_eq!(frames.place(other, 9, || first), first);
    }

    /// Every window is the macOS app's size and never opens under its least.
    #[test]
    fn sizes_are_the_macs() {
        assert_eq!(Tool::Settings.spec().size, vec2(900.0, 710.0));
        assert_eq!(Tool::Settings.spec().least, vec2(808.0, 710.0));
        assert_eq!(Tool::Status.spec().least, vec2(520.0, 300.0));
        assert!(!Tool::About.spec().resizable);
        for tool in [
            Tool::Settings,
            Tool::PatchEditor,
            Tool::StageEditor,
            Tool::SettingsImport,
            Tool::Status,
            Tool::Preferences,
            Tool::MissingFiles,
            Tool::Overrides,
            Tool::CopyMedia,
            Tool::PreshowCheck,
            Tool::About,
            Tool::Inspector,
            Tool::List,
        ] {
            let spec = tool.spec();
            assert!(
                spec.size.x >= spec.least.x && spec.size.y >= spec.least.y,
                "{tool:?}"
            );
        }
    }
}
