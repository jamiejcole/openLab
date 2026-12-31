// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows of their own beside a workspace window (the settings, the status, the editors), as
//! the macOS app opens them: each at the Mac's size, never under its least, centred over the
//! window that opened it the first time and where it was left after that. As on the Mac, only a
//! list window and the inspector's take the workspace's keys (GO, the key map, the menu commands
//! and the hotkeys, [`workspace_keys`]); the settings window and the patch and stage editors
//! take the cue hotkeys only; in the others GO and the hotkeys do nothing. Esc panics
//! in every one and goes on to what it closes or ends there, Ctrl+W closes it, and the settings
//! window and its editors undo and redo the workspace's edits.
//!
//! Where the system gives no windows of their own (the headless test harness), the same window
//! is drawn inside the workspace window, over the list, as before.

use std::collections::HashMap;

use eframe::egui::{
    self, Context, Key, KeyboardShortcut, Modifiers, Pos2, Rect, Ui, Vec2, ViewportCommand,
    ViewportId, pos2, vec2,
};

use super::actions::{self, Action};
use super::keys::{self, Press};
use super::window::{Do, SCREEN_RESERVE, View};
use crate::client::{Doc, DocKey};

/// The windows a workspace window opens beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Settings,
    PatchEditor,
    StageEditor,
    /// The dialogs over the settings window and a stage editor.
    RouteEditor,
    ResizeStage,
    SettingsImport,
    Status,
    Preferences,
    MissingFiles,
    /// Choosing a file of another computer's show.
    ShowFiles,
    Overrides,
    About,
    Inspector,
    List,
    TimecodeStatus,
    TimecodeMonitor,
    TemplateChooser,
    TemplateManager,
    TemplateRename,
    /// An effect's editor.
    Effect,
    /// Edit > Format's windows, for the words typed in the workspace's.
    Fonts,
    Colours,
}

/// How a window opens: its inside the first time, the least it can be made, and whether the
/// operator can resize it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub size: Vec2,
    pub least: Vec2,
    pub resizable: bool,
    /// Kept over the other windows, as the Mac's floating panels are.
    pub floats: bool,
    /// The system gives it the keys as it opens.
    pub takes_keys: bool,
}

impl Spec {
    const fn sized(w: f32, h: f32, least_w: f32, least_h: f32) -> Self {
        Self {
            size: vec2(w, h),
            least: vec2(least_w, least_h),
            resizable: true,
            floats: false,
            takes_keys: true,
        }
    }

    const fn fixed(w: f32, h: f32) -> Self {
        Self {
            size: vec2(w, h),
            least: vec2(w, h),
            resizable: false,
            floats: false,
            takes_keys: true,
        }
    }

    /// Over the other windows, and opened without the system's keys: they stay the show's.
    const fn floating(self) -> Self {
        Self {
            floats: true,
            takes_keys: false,
            ..self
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
            Self::StageEditor => Spec::sized(900.0, 700.0, 800.0, 480.0),
            // As high as their contents, which each gives.
            Self::RouteEditor => Spec::fixed(520.0, 317.0),
            Self::ResizeStage => Spec::fixed(340.0, 350.0),
            Self::SettingsImport => Spec::fixed(420.0, 360.0),
            // It has the keys, as the Mac's floating panel does once opened.
            Self::Status => Spec {
                floats: true,
                ..Spec::sized(820.0, 480.0, 520.0, 300.0)
            },
            // The macOS window grows from 500 by 330 until its General form fits.
            Self::Preferences => Spec::sized(509.0, 626.0, 509.0, 626.0),
            Self::MissingFiles | Self::ShowFiles => Spec::sized(720.0, 440.0, 520.0, 320.0),
            Self::Overrides => Spec::fixed(404.0, 322.0),
            Self::About => Spec::fixed(320.0, 240.0),
            Self::Inspector => Spec::sized(1200.0, 348.0, 800.0, 208.0),
            Self::List => Spec::sized(760.0, 480.0, 480.0, 200.0),
            Self::TimecodeStatus => Spec::sized(520.0, 560.0, 360.0, 300.0),
            Self::TimecodeMonitor => Spec::sized(640.0, 240.0, 240.0, 100.0),
            Self::TemplateChooser | Self::TemplateManager => {
                Spec::sized(634.0, 470.0, 440.0, 320.0).floating()
            }
            Self::Fonts => Spec::sized(460.0, 280.0, 380.0, 200.0).floating(),
            Self::Colours => Spec::fixed(340.0, 366.0).floating(),
            // As high as what it says, which its caller gives.
            Self::TemplateRename => Spec::fixed(390.0, 88.0).floating(),
            // Each kind of effect gives its own.
            Self::Effect => Spec::sized(480.0, 333.0, 440.0, 313.0),
        }
    }

    /// Ctrl+Z and Ctrl+Shift+Z there undo and redo the workspace's edits, as the Mac's settings
    /// window and its editors do. A list window and the inspector's take them with the rest of
    /// the workspace's keys.
    pub const fn undoes(self) -> bool {
        matches!(self, Self::Settings | Self::PatchEditor | Self::StageEditor)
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

    /// Where `which` opens if it is not open: a dialog is put over its window each time.
    pub(super) fn opens_at(&mut self, which: Which, pass: u64, place: Place) {
        let open = self.open.get(&which);
        if !open.is_some_and(|(_, last)| last.saturating_add(1) >= pass) {
            self.seen.insert(which, place);
        }
    }

    /// `which` is gone, not only closed: its place is not kept.
    pub(super) fn forget(&mut self, which: Which) {
        self.open.remove(&which);
        self.seen.remove(&which);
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
#[derive(Debug)]
pub struct Shown<R> {
    /// What the contents returned; `None` when the window is closed.
    pub inner: Option<R>,
    /// How often Esc was pressed while the window had the keys, its repeats not counted.
    pub escapes: usize,
    /// Undo or Redo asked for by its key, where the window [undoes](Tool::undoes).
    pub undo: Option<Action>,
    /// The window, a window of its own, had the system's keys.
    pub focused: bool,
    /// A field in it was being typed in as the pass began.
    pub typing: bool,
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
        return Shown::default();
    }
    if ctx.embed_viewports() {
        let inner = inside(ctx, owner, which, spec, title, room, open, add);
        if !*open {
            frames.closed(which);
        }
        return Shown {
            inner,
            ..Shown::default()
        };
    }
    let (owner_rect, monitor) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size));
    let pass = ctx.cumulative_pass_nr();
    let place = frames.place(which, pass, || first_place(spec, owner_rect, monitor));
    // One the operator cannot resize is as large as its contents need now.
    let size = if spec.resizable {
        place.size
    } else {
        spec.size
    };
    let mut builder = super::window_icon::builder()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size(spec.least)
        .with_resizable(spec.resizable)
        .with_minimize_button(spec.resizable)
        .with_maximize_button(spec.resizable);
    if spec.floats {
        builder = builder.with_always_on_top();
    }
    if !spec.takes_keys {
        builder = builder.with_active(false);
    }
    if let Some(corner) = place.corner {
        builder = builder.with_position(corner);
    }
    let id = viewport(owner, which);
    // The system calls a window's drawing once a pass; `add` is taken by that call.
    let mut add = Some(add);
    let undoes = which.tool.undoes();
    let (inner, escapes, undo, close, seen, focused, typing) =
        ctx.show_viewport_immediate(id, builder, |ui, _| {
            let focused = ui.input(|i| i.viewport().focused).unwrap_or(false);
            let typing = ui.ctx().text_edit_focused();
            let (escapes, undo) = own_keys(ui.ctx(), undoes);
            let (close, seen) = ui.input_mut(|i| {
                let close = i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::W))
                    || i.viewport().close_requested();
                let v = i.viewport();
                let seen = v.inner_rect.map(|inner| Place {
                    corner: v.outer_rect.map(|o| o.min),
                    size: inner.size(),
                });
                (close, seen)
            });
            let inner = add
                .take()
                .map(|add| egui::CentralPanel::default().show(ui, add).inner);
            (inner, escapes, undo, close, seen, focused, typing)
        });
    if let Some(seen) = seen.filter(|s| s.size.x > 1.0 && s.size.y > 1.0) {
        frames.seen.insert(which, seen);
    }
    if close {
        *open = false;
        frames.closed(which);
    }
    Shown {
        inner,
        escapes,
        undo,
        focused,
        typing,
    }
}

impl<R> Default for Shown<R> {
    fn default() -> Self {
        Self {
            inner: None,
            escapes: 0,
            undo: None,
            focused: false,
            typing: false,
        }
    }
}

/// The keys every window of its own takes first: how often Esc was pressed (two taps in one slow
/// pass are two, the panic and the hard stop; its repeats are none, each would be another), left
/// in the input so a pop-up it closes or a field it ends sees it too, and, where `undoes`, Undo or
/// Redo by its key, taken out, unless a field being typed in keeps it for its own text.
fn own_keys(ctx: &Context, undoes: bool) -> (usize, Option<Action>) {
    // An open menu has the keys, Esc included.
    if super::controls::menu_open(ctx) {
        return (0, None);
    }
    let typing = ctx.text_edit_focused();
    ctx.input_mut(|i| {
        let escapes = i
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
            .count();
        let mut undo = None;
        if undoes && !typing {
            i.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                match actions::of_key(*modifiers, *key, None, &[]) {
                    Some(action @ (Action::Undo | Action::Redo)) if undo.is_none() => {
                        undo = Some(action);
                        false
                    }
                    _ => true,
                }
            });
        }
        (escapes, undo)
    })
}

/// Esc pressed in a window of its own: what is being typed is dropped before the window is drawn.
/// The panic, made after it, would come too late: egui has taken the keys from the field already,
/// and a field that loses them sends what was typed.
pub fn drop_typed_on_esc(ctx: &Context, win: &mut super::window::Window) {
    if ctx.input(|i| i.key_pressed(Key::Escape)) && !super::controls::menu_open(ctx) {
        win.drop_typed();
    }
}

/// The workspace's keys pressed in a window of its own that takes them, as on the Mac a list
/// window and the inspector's do: taken as the workspace window takes its own (`list`: the
/// list's keys too). Esc is left out: [`show_in`] made it a panic already.
pub fn workspace_keys(ctx: &Context, doc: &Doc, place: keys::Place) -> Vec<Press> {
    let mut presses = keys::take(ctx, Some(doc), place);
    presses.retain(|p| *p != Press::Act(Action::Panic));
    presses
}

/// Only the cue hotkeys of the workspace's keys, and the GO key's key-up, for a window that
/// takes no others: this window has the keys, so a GO key held into it is let go of here or
/// never, and with GO waiting for its key-up the next GO would do nothing. Any other key stays
/// in the input for the window's own widgets.
fn hotkey_keys(ctx: &Context, doc: &Doc, place: keys::Place) -> Vec<Press> {
    let before = ctx.input(|i| i.events.clone());
    let presses = workspace_keys(ctx, doc, place);
    let wanted = |p: &Press| matches!(p, Press::HotkeyDown(..) | Press::KeyUp(_));
    if presses.iter().all(wanted) {
        return presses;
    }
    ctx.input_mut(|i| i.events = before);
    presses.into_iter().filter(wanted).collect()
}

/// Which of a workspace's windows had the system's keys, and what was being typed there: what a
/// key pressed in a window that never has them (the Timecode Status window and its monitor, the
/// Mac's non-key panels) does, since on the Mac the key goes to the key window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    /// The workspace window; `list`: no inspector field has its keys, so the list's work.
    Main {
        typing: bool,
        list: bool,
    },
    /// The list window of this id.
    List {
        id: u64,
        typing: bool,
    },
    Inspector {
        typing: bool,
    },
    /// The settings window: the cue hotkeys, or any key while the Keyboard page waits for one.
    Settings {
        typing: bool,
    },
    /// The patch or stage editor: the cue hotkeys.
    Editor {
        typing: bool,
    },
    /// A window where GO and the hotkeys do nothing (the status, missing files, overrides,
    /// preferences and about windows).
    Keyless,
}

/// What a workspace is doing now that its windows' keys depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Doing {
    /// A question waits over the workspace window.
    pub question: bool,
    /// That question is a sheet that takes the keys itself.
    pub sheet: bool,
    /// The inspector waits for a cue's hotkey.
    pub recording: bool,
    /// The settings window's Keyboard page waits for a command's key.
    pub capture: bool,
}

impl Front {
    /// The window for a tool window of a workspace that is in front.
    fn of(which: Which, typing: bool) -> Self {
        match which.tool {
            Tool::List => Self::List {
                id: u64::try_from(which.part).unwrap_or(0),
                typing,
            },
            // An effect's window has the keys as the inspector's has.
            Tool::Inspector | Tool::Effect => Self::Inspector { typing },
            Tool::Settings => Self::Settings { typing },
            Tool::PatchEditor | Tool::StageEditor | Tool::RouteEditor | Tool::ResizeStage => {
                Self::Editor { typing }
            }
            _ => Self::Keyless,
        }
    }

    /// How the window takes the workspace's keys while the workspace is `doing` that: as all of
    /// them in this place, as the cue hotkeys only in it, or not at all.
    pub fn place(self, doing: Doing) -> Option<(keys::Place, bool)> {
        let place = |typing, list, sheet, recording| keys::Place {
            typing,
            list,
            clipboard: list,
            question: doing.question,
            sheet,
            recording,
            page_takes_new: false,
        };
        Some(match self {
            Self::Main { typing, list } => (
                keys::Place {
                    clipboard: !doing.question,
                    ..place(
                        typing,
                        list && !doing.question,
                        doing.sheet,
                        doing.recording || doing.capture,
                    )
                },
                false,
            ),
            Self::List { typing, .. } => (place(typing, true, false, false), false),
            Self::Inspector { typing } => (
                keys::Place {
                    clipboard: !doing.question,
                    ..place(typing, false, false, doing.recording)
                },
                false,
            ),
            Self::Settings { .. } if doing.capture => (
                keys::Place {
                    question: false,
                    ..place(false, false, false, true)
                },
                false,
            ),
            Self::Settings { typing } | Self::Editor { typing } => {
                (place(typing, false, false, false), true)
            }
            Self::Keyless => return None,
        })
    }
}

/// The workspaces' windows that had the system's keys, one for each workspace, the one most
/// recently in front last.
#[derive(Debug, Default)]
pub struct Fronts(Vec<(DocKey, Front)>);

impl Fronts {
    /// `front` of `doc` had the system's keys in this pass.
    pub fn note(&mut self, doc: DocKey, front: Front) {
        self.0.retain(|(d, _)| *d != doc);
        self.0.push((doc, front));
    }

    /// The window the keys are with: the one most recently in front of the workspaces still
    /// `open` (a closed one gives them to the window in front before it, as the system does), or
    /// the `first` workspace's window while none has been in front.
    pub fn now(
        &mut self,
        open: impl Fn(DocKey) -> bool,
        first: Option<DocKey>,
    ) -> Option<(DocKey, Front)> {
        self.0.retain(|(d, _)| open(*d));
        self.0.last().copied().or_else(|| {
            first.map(|d| {
                (
                    d,
                    Front::Main {
                        typing: false,
                        list: true,
                    },
                )
            })
        })
    }
}

/// The workspace's keys pressed in a window of its own, taken as `front` takes them while the
/// workspace is `doing` that. Esc is left out: [`show_in`] made it a panic already.
pub fn keys_as(ctx: &Context, doc: &Doc, front: Front, doing: Doing) -> Vec<Press> {
    match front.place(doing) {
        Some((place, false)) => workspace_keys(ctx, doc, place),
        Some((place, true)) => hotkey_keys(ctx, doc, place),
        None => Vec::new(),
    }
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
    show_as(ctx, view, which, which.tool.spec(), title, open, add)
}

/// [`show`] for a dialog, as large as its contents need: centred over the window `over`, this far
/// under its top, each time it opens.
#[allow(clippy::too_many_arguments)]
pub fn show_over<R>(
    ctx: &Context,
    view: &mut View<'_>,
    which: Which,
    size: Vec2,
    (over, drop): (Which, f32),
    title: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui, &mut View<'_>) -> R,
) -> Option<R> {
    if let Some(Place {
        corner: Some(corner),
        size: over,
    }) = view.win.tools.seen(over)
    {
        let x = corner.x + (over.x - size.x) / 2.0;
        let corner = Some(pos2(x.round(), corner.y + drop));
        let place = Place { corner, size };
        let pass = ctx.cumulative_pass_nr();
        view.win.tools.opens_at(which, pass, place);
    }
    let spec = Spec {
        size,
        least: size,
        resizable: false,
        floats: false,
        takes_keys: true,
    };
    show_as(ctx, view, which, spec, title, open, add)
}

pub(super) fn show_as<R>(
    ctx: &Context,
    view: &mut View<'_>,
    which: Which,
    spec: Spec,
    title: &str,
    open: &mut bool,
    add: impl FnOnce(&mut Ui, &mut View<'_>) -> R,
) -> Option<R> {
    let mut frames = std::mem::take(&mut view.win.tools);
    let owner = view.win.key.0;
    let room = view.win.below_go;
    // The Keyboard page waits for a key to give a command: in a window of its own, the key comes
    // to this window.
    // The settings window and the editors (plain panic-key windows on the Mac) pass the cue
    // hotkeys only: GO and the transport keys do nothing there.
    let hotkeys_only = matches!(
        which.tool,
        Tool::Settings
            | Tool::PatchEditor
            | Tool::StageEditor
            | Tool::RouteEditor
            | Tool::ResizeStage
    );
    let capturing = which.tool == Tool::Settings && view.win.settings.capture.is_some();
    let sheet = which.tool == Tool::Settings && view.win.settings.import.is_some();
    let shown = show_in(
        ctx,
        &mut frames,
        owner,
        which,
        spec,
        title,
        room,
        open,
        |ui| {
            if !ui.ctx().embed_viewports() {
                let focused = ui.input(|i| i.viewport().focused).unwrap_or(false);
                let front = Front::of(which, ui.ctx().text_edit_focused());
                drop_typed_on_esc(ui.ctx(), view.win);
                if focused {
                    view.win.front = Some(front);
                }
                if which.tool == Tool::Effect {
                    view.win.tool_has_keys |= focused;
                    let doing = Doing {
                        question: view.win.asking,
                        recording: view.win.inspector.recording.is_some(),
                        ..Doing::default()
                    };
                    let presses = keys_as(ui.ctx(), view.doc, front, doing);
                    view.out.extend(presses.into_iter().map(Do::Press));
                }
                if hotkeys_only {
                    view.win.tool_has_keys |= focused && !capturing;
                    // Under the Import sheet the settings window has none, as the Mac's.
                    let doing = Doing {
                        question: view.win.asking || sheet,
                        capture: capturing,
                        ..Doing::default()
                    };
                    let presses = keys_as(ui.ctx(), view.doc, front, doing);
                    view.out.extend(presses.into_iter().map(Do::Press));
                }
            }
            add(ui, view)
        },
    );
    view.win.tools = frames;
    // The panic Esc is everywhere: it also ends a capture and the typing in the window.
    for _ in 0..shown.escapes {
        view.out.push(Do::Press(Press::Act(Action::Panic)));
    }
    if let Some(action) = shown.undo.filter(|_| !sheet) {
        view.out.push(Do::Act(action));
    }
    shown.inner
}

/// Brings `which` to the front, as choosing an open window's command does on the Mac.
pub fn front(ctx: &Context, owner: u64, which: Which) {
    if !ctx.embed_viewports() {
        ctx.send_viewport_cmd_to(viewport(owner, which), ViewportCommand::Focus);
    }
}

pub(super) fn viewport(owner: u64, which: Which) -> ViewportId {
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
    // The size egui gives a window has its title bar in it: one that cannot be resized is that
    // much higher, for its inside to have all it asks for.
    let id = egui::Id::unique(("tool window", owner, which));
    let bar = id.with("bar");
    let bar_height: f32 = ctx.data(|d| d.get_temp(bar)).unwrap_or_default();
    let mut window = egui::Window::new(title)
        .id(id)
        .open(open)
        .collapsible(false)
        .default_size(size);
    window = if spec.resizable {
        window.resizable(true)
    } else {
        window.fixed_size(size + egui::vec2(0.0, bar_height))
    };
    if room.is_positive() {
        window = window
            .default_pos(room.min + (room.size() - size).max(Vec2::ZERO) / 2.0)
            .constrain_to(room);
    }
    let shown = window.show(ctx, |ui| {
        let top = ui.max_rect().top() - ui.style().spacing.window_margin.topf();
        (top, add(ui))
    })?;
    let (top, inner) = shown.inner?;
    let height = (top - shown.response.rect.top()).max(0.0);
    ctx.data_mut(|d| d.insert_temp(bar, height));
    Some(inner)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod tests {
    use super::*;
    use egui::{Event, RawInput};
    use openlab_core::protocol::{DocumentState, Snapshot};
    use openlab_core::{CueListId, NetworkPatchId, PatchId, Position, Workspace, WorkspaceId};

    pub(crate) fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Runs one pass with `events` and gives what `inside` returned and the events left.
    fn pass<R>(events: Vec<Event>, inside: impl FnOnce(&Context) -> R) -> (R, Vec<Event>) {
        let ctx = Context::default();
        let mut inside = Some(inside);
        let mut out = None;
        let mut left = Vec::new();
        let input = RawInput {
            events,
            ..RawInput::default()
        };
        let mut done = ctx.run_ui(input, |ui| {
            if let Some(inside) = inside.take() {
                out = Some(inside(ui.ctx()));
                left = ui.input(|i| i.events.clone());
            }
        });
        done.textures_delta.clear();
        (out.unwrap(), left)
    }

    /// Draws `draw` in one pass of a workspace window whose windows are windows of their own
    /// (with no system here to give them, egui draws each inside, but the code takes the path of
    /// a window of its own and reads the keys of the window it is in), with `events` in the input
    /// and the window in front. What it asked for, and the window.
    pub(crate) fn drawn(
        events: Vec<Event>,
        set: impl FnOnce(&mut super::super::window::Window),
        draw: impl FnOnce(&mut Ui, &mut View<'_>),
    ) -> (Vec<Do>, super::super::window::Window) {
        let mut draw = Some(draw);
        drawn_frames(vec![events], set, |ui, view| {
            if let Some(draw) = draw.take() {
                draw(ui, view);
            }
        })
    }

    /// [`drawn`] over several passes of one context, a pass for each item of `frames`: a key
    /// held across them is down to egui as it is to the system.
    pub(crate) fn drawn_frames(
        frames: Vec<Vec<Event>>,
        set: impl FnOnce(&mut super::super::window::Window),
        draw: impl FnMut(&mut Ui, &mut View<'_>),
    ) -> (Vec<Do>, super::super::window::Window) {
        drawn_on(&doc(), frames, set, draw)
    }

    /// [`drawn_frames`] of the workspace `doc`.
    pub(crate) fn drawn_on(
        doc: &Doc,
        frames: Vec<Vec<Event>>,
        set: impl FnOnce(&mut super::super::window::Window),
        mut draw: impl FnMut(&mut Ui, &mut View<'_>),
    ) -> (Vec<Do>, super::super::window::Window) {
        let mut win = super::super::window::Window::new(doc, crate::prefs::Layout::default());
        set(&mut win);
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let mut out = Vec::new();
        for events in frames {
            let mut input = RawInput {
                events,
                ..RawInput::default()
            };
            input.viewports.insert(
                ViewportId::ROOT,
                egui::ViewportInfo {
                    focused: Some(true),
                    ..Default::default()
                },
            );
            let mut drawn = false;
            let mut done = ctx.run_ui(input, |ui| {
                // One draw a pass, as the system gives one.
                if !std::mem::replace(&mut drawn, true) {
                    let mut view = View {
                        doc,
                        win: &mut win,
                        out: &mut out,
                        look: super::super::theme::Look::of(false),
                        bound: true,
                        recent: &[],
                        copied: None,
                        connect: true,
                        desktops: (false, false),
                        answered: true,
                        now: 0.0,
                    };
                    draw(ui, &mut view);
                }
            });
            done.textures_delta.clear();
        }
        (out, win)
    }

    /// [`drawn_on`] with the windows drawn as eframe draws them: each runs passes of its own, takes
    /// the events of `frames`, and is in front.
    pub(crate) fn drawn_apart(
        doc: &Doc,
        frames: Vec<Vec<Event>>,
        set: impl FnOnce(&mut super::super::window::Window),
        mut draw: impl FnMut(&mut Ui, &mut View<'_>),
    ) -> (Vec<Do>, super::super::window::Window) {
        use std::cell::RefCell;
        use std::rc::Rc;
        let now: Rc<RefCell<Vec<Event>>> = Rc::default();
        let events = Rc::clone(&now);
        // The renderer is this test's thread's alone.
        Context::set_immediate_viewport_renderer(move |ctx, mut child| {
            let mut input = RawInput {
                viewport_id: child.ids.this,
                events: std::mem::take(&mut *events.borrow_mut()),
                ..RawInput::default()
            };
            let front = egui::ViewportInfo {
                focused: Some(true),
                parent: Some(child.ids.parent),
                ..Default::default()
            };
            input.viewports.insert(child.ids.this, front);
            let mut done = ctx.run_ui(input, |ui| (child.viewport_ui_cb)(ui));
            done.textures_delta.clear();
        });
        let passes = vec![Vec::new(); frames.len()];
        let mut frames = frames.into_iter();
        drawn_on(doc, passes, set, |ui, view| {
            *now.borrow_mut() = frames.next().unwrap_or_default();
            draw(ui, view);
        })
    }

    /// A workspace whose one cue plays on F5.
    pub(crate) fn doc() -> Doc {
        doc_of("memo")
    }

    /// [`doc`] whose cue is of type `kind`.
    pub(crate) fn doc_of(kind: &str) -> Doc {
        let id = uuid::Uuid::from_u128;
        let list = CueListId(id(2));
        let mut workspace = Workspace::new_empty(
            WorkspaceId(id(1)),
            list,
            PatchId(id(3)),
            NetworkPatchId(id(4)),
        );
        // A pair beyond the first, so the patch editor has boxes with no device here.
        workspace.patches[0].crosspoints = vec![openlab_core::PatchCrosspoint {
            output: 0,
            device_output: 1,
            db: -6.0,
        }];
        let mut cue = crate::cues::new_cue(kind, &workspace, None).unwrap();
        cue.triggers.hotkey = keys::hotkey(Key::F5, Modifiers::NONE);
        cue.triggers.hotkey_enabled = true;
        let at = Position {
            list,
            parent: None,
            index: 0,
        };
        workspace
            .apply(openlab_core::Command::AddCue {
                at,
                cue,
                auto_number: false,
            })
            .unwrap();
        Doc::unattached(crate::store::Store::new(Snapshot {
            revision: 1,
            runtime_seq: 0,
            document: DocumentState::default(),
            workspace,
            cue_states: Vec::new(),
            problems: Vec::new(),
            group_warnings: Vec::new(),
            playheads: Vec::new(),
            active_list: None,
            previewing: Vec::new(),
            previews_fading: Vec::new(),
            played: Vec::new(),
            playlist_next: Vec::new(),
            warnings: Vec::new(),
            media_durations: Vec::new(),
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        }))
    }

    /// The edits and refusals asked for: what typing that is kept ends in.
    pub(crate) fn edits(out: &[Do]) -> usize {
        let sends = |d: &&Do| {
            matches!(
                d,
                Do::Edit(..)
                    | Do::Notes(..)
                    | Do::Settings(_)
                    | Do::SettingsThen(..)
                    | Do::CartGrid(..)
                    | Do::Refuse(_)
            )
        };
        out.iter().filter(sends).count()
    }

    pub(crate) fn panics(out: &[Do]) -> usize {
        let panic = |d: &&Do| matches!(d, Do::Press(Press::Act(Action::Panic)));
        out.iter().filter(panic).count()
    }

    /// A press and its release at the window's corner, where there is no field.
    pub(crate) fn click_elsewhere() -> Vec<Event> {
        let pos = pos2(2.0, 2.0);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(pos), button(true), button(false)]
    }

    /// Types a 7 in each field Tab reaches in a window of its own, a window anew for each, and
    /// ends the typing with `end`: what was asked for from each field that took it.
    pub(crate) fn typed_in_each(
        doc: &Doc,
        end: &[Event],
        set: impl Fn(&mut super::super::window::Window),
        draw: impl Fn(&mut Ui, &mut View<'_>),
    ) -> Vec<Vec<Do>> {
        let mut stops = Vec::new();
        let tabs = vec![vec![key(Key::Tab, Modifiers::NONE)]; 80];
        drawn_on(doc, tabs, &set, |ui, view| {
            draw(ui, view);
            let on = ui.memory(|m| m.focused());
            stops.extend(on.filter(|id| !stops.contains(id)));
        });
        let mut fields = Vec::new();
        for stop in stops {
            let frames = vec![
                Vec::new(),
                Vec::new(),
                vec![Event::Text("7".to_owned())],
                end.to_vec(),
                Vec::new(),
                Vec::new(),
            ];
            let (mut at, mut typed) = (0, false);
            let (out, _) = drawn_on(doc, frames, &set, |ui, view| {
                at += 1;
                if at == 2 {
                    ui.memory_mut(|m| m.request_focus(stop));
                }
                draw(ui, view);
                if at == 3 {
                    typed = view.win.settings.typing() || view.win.inspector.is_typing();
                }
            });
            if typed {
                fields.push(out);
            }
        }
        fields
    }

    fn place(list: bool, typing: bool) -> keys::Place {
        keys::Place {
            typing,
            list,
            clipboard: list,
            question: false,
            sheet: false,
            recording: false,
            page_takes_new: false,
        }
    }

    /// The inspector's window (no list keys) takes GO, the hotkeys and the menu commands, as the
    /// workspace window does, and leaves Esc in the input for the field or pop-up it ends: the
    /// window's own Esc made the panic already, so it is not made twice.
    #[test]
    fn a_window_with_the_workspaces_keys_takes_go_and_the_hotkeys_and_leaves_esc() {
        let doc = doc();
        let events = vec![
            key(Key::Space, Modifiers::NONE),
            key(Key::F5, Modifiers::NONE),
            key(Key::Z, Modifiers::COMMAND),
            key(Key::Escape, Modifiers::NONE),
            key(Key::Delete, Modifiers::NONE),
        ];
        let (presses, left) = pass(events, |ctx| workspace_keys(ctx, &doc, place(false, false)));
        assert_eq!(
            presses,
            vec![
                Press::GoKey(Key::Space),
                Press::HotkeyDown(Key::F5, keys::hotkey(Key::F5, Modifiers::NONE).unwrap()),
                Press::Act(Action::Undo),
            ]
        );
        assert_eq!(
            left,
            vec![
                key(Key::Escape, Modifiers::NONE),
                key(Key::Delete, Modifiers::NONE),
            ],
            "Esc goes on, and Delete is the inspector's"
        );
        // While a field is typed in, Space is its own; GO by key is not taken.
        let events = vec![key(Key::Space, Modifiers::NONE)];
        let (presses, _) = pass(events, |ctx| workspace_keys(ctx, &doc, place(false, true)));
        assert!(presses.is_empty());
        // A list window takes the list's keys too.
        let events = vec![key(Key::Delete, Modifiers::NONE)];
        let (presses, _) = pass(events, |ctx| workspace_keys(ctx, &doc, place(true, false)));
        assert_eq!(presses, vec![Press::Act(Action::Delete)]);
    }

    /// A list window in front takes the workspace's keys and says it has them, so a hotkey held
    /// there is not let go of before its key comes up.
    #[test]
    fn a_list_window_in_front_has_the_keys_for_held_hotkeys() {
        let (out, win) = drawn(
            vec![key(Key::Space, Modifiers::NONE)],
            |w| {
                let list = w.list;
                w.open_list_window(list);
            },
            |ui, view| super::super::list_window::windows(ui.ctx(), view),
        );
        assert!(win.tool_has_keys);
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::PressIn(_, Press::GoKey(_)))),
            "GO in the list window"
        );
    }

    /// Each window of a workspace that is in front says so, with what it takes the keys for: the
    /// windows where GO and the hotkeys do nothing are noted too, so a key pressed in the
    /// Timecode Status window after one of them was in front does nothing, as on the Mac.
    #[test]
    fn a_workspace_window_in_front_is_noted_with_how_it_takes_the_keys() {
        use super::super::{about, missing_files, settings, show_tools, status};
        type Draw = fn(&Context, &mut View<'_>);
        type Set = fn(&mut super::super::window::Window);
        let keyless: [(&str, Set, Draw); 4] = [
            ("status", |w| w.warnings_open = true, status::window),
            (
                "missing files",
                |w| w.settings.missing = Some(missing_files::State::default()),
                missing_files::window,
            ),
            (
                "overrides",
                |w| w.settings.overrides_open = true,
                show_tools::windows,
            ),
            ("about", |w| w.about_open = true, about::window),
        ];
        for (name, set, draw) in keyless {
            let (_, win) = drawn(Vec::new(), set, |ui, view| draw(ui.ctx(), view));
            assert_eq!(win.front, Some(Front::Keyless), "{name}");
        }
        let (_, win) = drawn(
            Vec::new(),
            |w| w.settings_open = true,
            |ui, view| settings::window(ui.ctx(), view),
        );
        assert_eq!(win.front, Some(Front::Settings { typing: false }));
        let (_, win) = drawn(
            Vec::new(),
            |w| {
                let list = w.list;
                w.open_list_window(list);
            },
            |ui, view| super::super::list_window::windows(ui.ctx(), view),
        );
        let id = win.list_windows.first().map(|l| l.id).unwrap();
        assert_eq!(win.front, Some(Front::List { id, typing: false }));
    }

    const MAIN: Front = Front::Main {
        typing: false,
        list: true,
    };

    /// Workspace B's window was in front, then one of A's that takes no keys: the keys are with
    /// A's, not B's.
    #[test]
    fn the_keys_are_with_the_window_most_recently_in_front() {
        let (a, b) = (DocKey(1), DocKey(2));
        let mut fronts = Fronts::default();
        fronts.note(b, MAIN);
        fronts.note(a, Front::Keyless);
        assert_eq!(fronts.now(|_| true, Some(a)), Some((a, Front::Keyless)));
        // Before any window has been in front: the first workspace's.
        assert_eq!(Fronts::default().now(|_| true, Some(a)), Some((a, MAIN)));
        assert_eq!(Fronts::default().now(|_| true, None), None);
    }

    /// Workspaces A, C and B were in front in that order and B closes: the keys go to C, the one
    /// in front before it, not to A, the first opened.
    #[test]
    fn a_closed_workspace_gives_the_keys_to_the_one_in_front_before_it() {
        let (a, b, c) = (DocKey(1), DocKey(2), DocKey(3));
        let mut fronts = Fronts::default();
        fronts.note(a, MAIN);
        fronts.note(c, Front::Inspector { typing: false });
        fronts.note(b, MAIN);
        assert_eq!(
            fronts.now(|k| k != b, Some(a)),
            Some((c, Front::Inspector { typing: false }))
        );
        // Every one closed: none.
        assert_eq!(fronts.now(|_| false, None), None);
    }

    fn settings_in_front(events: Vec<Event>) -> (Vec<Do>, super::super::window::Window) {
        drawn(
            events,
            |w| w.settings_open = true,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        )
    }

    fn release(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    /// A cue's hotkey pressed with the settings window in front fires its cue, and the window
    /// says it has the keys so the hotkey is not let go of while held.
    #[test]
    fn a_hotkey_pressed_in_the_settings_window_fires_and_stays_down_until_released() {
        let f5 = keys::hotkey(Key::F5, Modifiers::NONE).unwrap();
        let (out, win) = settings_in_front(vec![key(Key::F5, Modifiers::NONE)]);
        assert!(win.tool_has_keys);
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::Press(Press::HotkeyDown(_, h)) if *h == f5)),
            "hotkey down"
        );
        let (out, _) = settings_in_front(vec![release(Key::F5)]);
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::Press(Press::KeyUp(Key::F5)))),
            "hotkey up"
        );
    }

    /// GO and the other workspace keys do nothing in the settings window, as on the Mac.
    #[test]
    fn go_in_the_settings_window_does_nothing() {
        let (out, _) = settings_in_front(vec![
            key(Key::Space, Modifiers::NONE),
            key(Key::Z, Modifiers::COMMAND),
        ]);
        assert!(
            !out.iter().any(|d| matches!(d, Do::Press(Press::GoKey(_)))),
            "pressed"
        );
    }

    /// The GO key pressed in the workspace window and let go with the settings window in front
    /// is let go of there: with GO waiting for its key-up, the next GO would otherwise do nothing.
    #[test]
    fn a_go_key_let_go_in_the_settings_window_is_let_go() {
        let (out, win) = settings_in_front(vec![release(Key::Space)]);
        assert!(
            win.tool_has_keys,
            "the window has the keys, so nothing else lets go"
        );
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::Press(Press::KeyUp(Key::Space))))
        );
    }

    /// A hotkey typed into a field of the settings window is the field's.
    #[test]
    fn a_hotkey_typed_into_a_settings_field_does_not_fire() {
        let (out, _) = drawn(
            vec![key(Key::F5, Modifiers::NONE)],
            |w| w.settings_open = true,
            |ui, view| {
                // A field in focus, as the frame before had it.
                let id = egui::Id::unique("typed");
                ui.ctx().memory_mut(|m| m.request_focus(id));
                let mut text = String::new();
                ui.add(egui::TextEdit::singleline(&mut text).id(id));
                super::super::settings::window(ui.ctx(), view);
            },
        );
        assert!(
            !out.iter()
                .any(|d| matches!(d, Do::Press(Press::HotkeyDown(..)))),
            "pressed"
        );
    }

    /// A tool window that does not have the workspace's keys (here the status window) leaves Esc
    /// in its input after the panic, for a pop-up it closes or a field it ends.
    #[test]
    fn esc_in_a_tool_window_panics_and_goes_on() {
        let mut frames = Frames::default();
        let mut open = true;
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let input = RawInput {
            events: vec![key(Key::Escape, Modifiers::NONE)],
            ..RawInput::default()
        };
        let mut seen = None;
        let mut done = ctx.run_ui(input, |ui| {
            let which = Which::of(Tool::Status);
            let room = Rect::NOTHING;
            let shown = show_in(
                ui.ctx(),
                &mut frames,
                1,
                which,
                which.tool.spec(),
                "s",
                room,
                &mut open,
                |ui| ui.input(|i| i.key_pressed(Key::Escape)),
            );
            seen = Some((shown.escapes, shown.inner));
        });
        done.textures_delta.clear();
        assert_eq!(seen, Some((1, Some(true))));
    }

    /// The Keyboard page's capture takes the next key pressed in the settings window, and Esc
    /// there is the whole panic, which ends the capture.
    #[test]
    fn the_settings_window_takes_the_key_a_capture_waits_for() {
        let capture = |w: &mut super::super::window::Window| {
            w.settings_open = true;
            w.settings.capture = Some(openlab_core::TransportKey::PauseAll);
        };
        let (out, _) = drawn(vec![key(Key::F6, Modifiers::NONE)], capture, |ui, view| {
            super::super::settings::window(ui.ctx(), view)
        });
        let f6 = keys::hotkey(Key::F6, Modifiers::NONE);
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::Press(Press::Record(h)) if *h == f6))
        );
        let (out, _) = drawn(
            vec![key(Key::Escape, Modifiers::NONE)],
            capture,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        );
        let panics = out
            .iter()
            .filter(|d| matches!(d, Do::Press(Press::Act(Action::Panic))))
            .count();
        assert_eq!(panics, 1, "one panic, which ends the capture");
    }

    /// Esc held in a window of its own is one panic, as in the workspace window: the key's
    /// repeats would each be another, and a second panic during the first's fade stops every cue
    /// at once.
    #[test]
    fn esc_held_in_a_window_of_its_own_is_one_panic() {
        let esc = |repeat: bool| Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        };
        // Down, then the system's repeats, a pass each.
        let held = vec![
            vec![esc(false)],
            vec![esc(true)],
            vec![esc(true)],
            vec![esc(true)],
        ];
        let (out, _) = drawn_frames(
            held,
            |w| w.settings_open = true,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        );
        let panics = out
            .iter()
            .filter(|d| matches!(d, Do::Press(Press::Act(Action::Panic))))
            .count();
        assert_eq!(panics, 1);
    }

    /// Two taps of Esc that fall in one slow pass of a window of its own are two panics, as in the
    /// workspace window: the second is the hard stop.
    #[test]
    fn two_esc_taps_in_one_pass_of_a_window_of_its_own_are_two_panics() {
        let esc = |pressed: bool| Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (out, _) = drawn(
            vec![esc(true), esc(false), esc(true), esc(false)],
            |w| w.settings_open = true,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        );
        let panics = out
            .iter()
            .filter(|d| matches!(d, Do::Press(Press::Act(Action::Panic))))
            .count();
        assert_eq!(panics, 2);
    }

    /// Esc in a field of the settings window, a window of its own, panics and drops what was
    /// typed, on every page; Return and a click elsewhere keep it.
    #[test]
    fn esc_in_a_settings_field_panics_and_sends_nothing_typed() {
        use super::super::settings::{self, Page};
        let doc = doc();
        let mut kept = 0;
        for page in Page::ALL {
            let set = |w: &mut super::super::window::Window| {
                w.settings_open = true;
                w.settings_page = page;
            };
            let draw = |ui: &mut Ui, view: &mut View<'_>| settings::window(ui.ctx(), view);
            let esc = [key(Key::Escape, Modifiers::NONE)];
            for (at, out) in typed_in_each(&doc, &esc, set, draw).iter().enumerate() {
                assert_eq!((edits(out), panics(out)), (0, 1), "{page:?}, field {at}");
            }
            for end in [vec![key(Key::Enter, Modifiers::NONE)], click_elsewhere()] {
                let fields = typed_in_each(&doc, &end, set, draw);
                kept += fields.iter().filter(|out| edits(out) > 0).count();
            }
        }
        assert!(kept >= 10, "{kept} fields kept what was typed");
    }

    /// The same of a cell of a list window.
    #[test]
    fn esc_in_a_cell_of_a_list_window_panics_and_sends_nothing_typed() {
        use super::super::window::CellEdit;
        let doc = doc();
        let list = doc.store.workspace().cue_lists[0].clone();
        let typed = |end: Key| {
            let frames = vec![
                Vec::new(),
                Vec::new(),
                vec![Event::Text("7".to_owned())],
                vec![key(end, Modifiers::NONE)],
                Vec::new(),
            ];
            let open = |w: &mut super::super::window::Window| {
                w.open_list_window(list.id);
                w.editing = Some(CellEdit {
                    cue: list.cues[0].id,
                    field: crate::cues::Field::Name,
                    shown: String::new(),
                    text: String::new(),
                    new: true,
                });
                let mut windows = std::mem::take(&mut w.list_windows);
                windows[0].trade(w);
                w.list_windows = windows;
            };
            drawn_on(&doc, frames, open, |ui, view| {
                super::super::list_window::windows(ui.ctx(), view)
            })
            .0
        };
        let out = typed(Key::Escape);
        assert_eq!((edits(&out), panics(&out)), (0, 1));
        assert_eq!(edits(&typed(Key::Enter)), 1);
    }

    /// The settings window and its editors undo and redo the workspace's edits by their keys.
    #[test]
    fn ctrl_z_in_the_settings_window_undoes() {
        let (out, _) = drawn(
            vec![key(Key::Z, Modifiers::COMMAND)],
            |w| w.settings_open = true,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        );
        assert!(out.iter().any(|d| matches!(d, Do::Act(Action::Undo))));
        let (out, _) = drawn(
            vec![key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT)],
            |w| w.settings_open = true,
            |ui, view| super::super::settings::window(ui.ctx(), view),
        );
        assert!(out.iter().any(|d| matches!(d, Do::Act(Action::Redo))));
    }

    /// Every window of its own sees Esc and leaves it for a pop-up or field there; the settings
    /// window and its editors take Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y as Undo and Redo, others not.
    #[test]
    fn esc_goes_on_and_the_settings_windows_take_undo() {
        let undo_keys = || {
            vec![
                key(Key::Escape, Modifiers::NONE),
                key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT),
            ]
        };
        let ((escapes, undo), left) = pass(undo_keys(), |ctx| own_keys(ctx, true));
        assert_eq!(escapes, 1);
        assert_eq!(undo, Some(Action::Redo));
        assert_eq!(left, vec![key(Key::Escape, Modifiers::NONE)]);
        let ((_, undo), _) = pass(vec![key(Key::Z, Modifiers::COMMAND)], |ctx| {
            own_keys(ctx, true)
        });
        assert_eq!(undo, Some(Action::Undo));
        let ((escapes, undo), left) = pass(undo_keys(), |ctx| own_keys(ctx, false));
        assert_eq!(escapes, 1);
        assert_eq!(undo, None);
        assert_eq!(left, undo_keys());
        assert!(Tool::Settings.undoes() && Tool::PatchEditor.undoes());
        assert!(Tool::StageEditor.undoes());
        assert!(!Tool::Status.undoes() && !Tool::Inspector.undoes() && !Tool::List.undoes());
    }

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
