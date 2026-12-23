// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage editor, a window for each stage laid out as the macOS app's: its name, layer, black
//! between cues, size and mask; then two tabs over one table of its regions. Layout has the chosen
//! region's place and blends and the stage drawn with its regions, to drag and draw; Warping has
//! the region's mesh on its output route. At the foot the test grids, the guides and the canvas's
//! scale, and over them a line that says why something was refused.
//!
//! Every control works on the stage as the edits sent and not answered yet leave it, so an edit
//! made before the engine has answered the last builds on it. A drag is one undo step; one of its
//! steps is on its way at a time, and those made meanwhile are folded into the newest.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{
    self, Align, Color32, EventFilter, FontId, Id, Rect, Response, Role, Sense, Stroke, StrokeKind,
    Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::Request;
use openlab_core::stage_link::GridShade;
use openlab_core::{
    BlendGamma, Command, MAX_BLEND_GAMMA, MAX_STAGE_LAYER, MIN_BLEND_GAMMA, MediaRef, OutputRoute,
    RegionId, RegionProperty, Stage, StageId, StageProperty,
};

use super::{part, resize_stage, stage_canvas, stage_table, stage_tools, stage_warp};
use crate::client::Answer;
use crate::strings::{self, settings as words};
use crate::ui::controls::{self, Button, Segment, Size};
use crate::ui::files::Wanted;
use crate::ui::icons;
use crate::ui::theme::semibold;
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::{Do, View};

/// The window's insets, the gap between its rows, and the room its controls are laid out in: the
/// macOS app's.
const TOP: f32 = 14.0;
const SIDE: f32 = 16.0;
const BOTTOM: f32 = 10.0;
const GAP: f32 = 10.0;
const NAME_ROW: f32 = 22.0;
/// The room a line takes under the canvas for what was refused.
const MESSAGE: f32 = 14.0;
/// The region table and the chosen region's box.
const TITLES: f32 = 14.0;
const TABLE: f32 = 128.0;
pub(super) const BOX_WIDTH: f32 = 420.0;
const BOX_GAP: f32 = 12.0;
const BOX_RADIUS: f32 = 6.0;
const TAB: f32 = 130.0;
const LAYER: f32 = 56.0;
/// The canvas's scales after Fit: a stage pixel as a percent of a point.
const SCALES: [u16; 9] = [10, 25, 50, 75, 100, 150, 200, 300, 400];

/// A grid image being written: what went wrong, if anything did.
type Saving = mpsc::Receiver<Result<(), String>>;

/// One stage's editor.
pub struct Editor {
    pub stage: StageId,
    pub(super) region: Option<RegionId>,
    /// The chosen region went (an undo of its adding): it is chosen again when it comes back.
    vanished: Option<RegionId>,
    /// The region chosen before the newest was added: chosen again if the adding is refused.
    pub(super) before_added: Option<RegionId>,
    pub(super) warping: bool,
    /// Draw mode; not decided until the stage is first shown.
    pub(super) drawing: Option<bool>,
    /// Why something was refused, and what it said when this frame began.
    pub(super) message: String,
    message_before: String,
    /// The width and height typed keep the region's shape.
    pub(super) locked: bool,
    /// The canvas's scale; `None` fits it to its room.
    pub(super) scale: Option<u16>,
    /// The canvas is to be scrolled to its middle.
    pub(super) centre: bool,
    /// What is being typed in one of its fields.
    pub(super) draft: Option<(Id, String)>,
    /// The edits sent and not answered yet, oldest first.
    sent: Vec<(u64, Command)>,
    tickets: u64,
    /// The drag's step on its way, and the newest made since.
    dragging: Option<u64>,
    folded: Option<(Command, String)>,
    pub(super) gesture: Option<stage_canvas::Gesture>,
    pub(super) warp_gesture: Option<stage_warp::Gesture>,
    /// The chosen point of the region's mesh, and the region it is of.
    pub(super) point: Option<(RegionId, usize)>,
    /// The guide lines on the warping canvas, cells across and down.
    pub(super) guides: (u8, u8),
    /// The region the table was last scrolled to.
    pub(super) scrolled_to: Option<RegionId>,
    pub(super) resize: Option<resize_stage::Dialog>,
    /// An image chosen for the mask.
    mask_chosen: Option<PathBuf>,
    saving: Option<Saving>,
    /// It was closed with something typed: it is drawn once more, for that to be kept.
    closing: bool,
    /// Its canvas, once it had the keys.
    pub(super) canvas: Option<Id>,
    /// It is to be brought to the front when next drawn.
    pub(super) front: bool,
}

impl Editor {
    pub fn new(stage: StageId) -> Self {
        Self {
            stage,
            region: None,
            vanished: None,
            before_added: None,
            warping: false,
            drawing: None,
            message: String::new(),
            message_before: String::new(),
            locked: false,
            scale: None,
            centre: false,
            draft: None,
            sent: Vec::new(),
            tickets: 0,
            dragging: None,
            folded: None,
            gesture: None,
            warp_gesture: None,
            point: None,
            guides: (4, 4),
            scrolled_to: None,
            resize: None,
            mask_chosen: None,
            saving: None,
            closing: false,
            canvas: None,
            front: true,
        }
    }

    /// Says why something is refused; the model's values show again.
    pub(super) fn refuse(&mut self, why: impl Into<String>) {
        self.message = why.into();
    }

    pub(super) fn quiet(&mut self) {
        self.message.clear();
    }

    /// Sends an edit of the stage, after a drag's step that still waits.
    pub(super) fn edit(&mut self, view: &mut View<'_>, command: Command) {
        self.flush(view, true);
        self.send(view, command, None);
    }

    pub(super) fn set(&mut self, view: &mut View<'_>, property: StageProperty) {
        let id = self.stage;
        self.edit(view, Command::SetStageProperty { id, property });
    }

    pub(super) fn set_region(
        &mut self,
        view: &mut View<'_>,
        id: RegionId,
        property: RegionProperty,
    ) {
        let stage = self.stage;
        self.edit(
            view,
            Command::SetRegionProperty {
                stage,
                id,
                property,
            },
        );
    }

    fn send(&mut self, view: &mut View<'_>, command: Command, key: Option<String>) -> u64 {
        // Something said in this frame is newer than what the edit answers and stays.
        if self.message == self.message_before {
            self.message.clear();
        }
        self.tickets += 1;
        let ticket = self.tickets;
        let stage = self.stage;
        self.sent.push((ticket, command.clone()));
        view.out.push(Do::SettingsThen(
            command,
            key,
            Box::new(move |app, key, answer| {
                let editor = app
                    .window_mut(key)
                    .and_then(|w| w.settings.editor_mut(stage));
                match editor {
                    Some(editor) => editor.answered(ticket, answer),
                    None => {
                        if let Err(failure) = answer {
                            app.notice(key, strings::failure(&failure));
                        }
                    }
                }
            }),
        ));
        ticket
    }

    fn answered(&mut self, ticket: u64, answer: Answer) {
        let at = self.sent.iter().position(|(t, _)| *t == ticket);
        let command = at.map(|at| self.sent.remove(at).1);
        if self.dragging == Some(ticket) {
            self.dragging = None;
        }
        if let Err(failure) = answer {
            self.message = strings::failure(&failure);
            if let Some(Command::AddRegion { region, .. }) = command
                && self.region == Some(region.id)
            {
                self.region = self.before_added.take();
            }
        }
    }

    /// A step of a drag: every step of one drag has the same `key`, so they are one undo step.
    pub(super) fn drag(&mut self, view: &mut View<'_>, command: Command, key: &str) {
        // The last step of the drag before it is not this one's to replace.
        if self.folded.as_ref().is_some_and(|(_, k)| k != key) {
            self.flush(view, true);
        }
        if self.dragging.is_some() {
            self.folded = Some((command, key.to_owned()));
        } else {
            self.dragging = Some(self.send(view, command, Some(key.to_owned())));
        }
    }

    /// Sends the newest step of a drag once the one before it is answered, or `now`: before
    /// another edit, or as the window closes.
    fn flush(&mut self, view: &mut View<'_>, now: bool) {
        if (now || self.dragging.is_none())
            && let Some((command, key)) = self.folded.take()
        {
            self.dragging = Some(self.send(view, command, Some(key)));
        }
    }

    /// An undo or redo was sent: the edits before it are not built on any more.
    pub fn undone(&mut self) {
        self.sent.clear();
        self.folded = None;
        self.gesture = None;
        self.warp_gesture = None;
    }

    /// Asks for something of this machine; a failure is said here.
    pub(super) fn ask(&mut self, view: &mut View<'_>, request: Request) {
        if self.message == self.message_before {
            self.message.clear();
        }
        let stage = self.stage;
        view.out.push(Do::Ask(
            request,
            Box::new(move |app, key, answer| {
                if let Err(failure) = answer
                    && let Some(window) = app.window_mut(key)
                    && let Some(editor) = window.settings.editor_mut(stage)
                {
                    editor.message = strings::failure(&failure);
                }
            }),
        ));
    }

    /// The stage as the edits on their way leave it.
    pub(super) fn projected<'s>(&self, stage: &'s Stage) -> Cow<'s, Stage> {
        let mut out = Cow::Borrowed(stage);
        for command in self
            .sent
            .iter()
            .map(|(_, c)| c)
            .chain(self.folded.iter().map(|(c, _)| c))
        {
            apply(command, &mut out);
        }
        out
    }

    /// Keeps a region chosen: the one just added, one that came back, or the first.
    fn keep_chosen(&mut self, stage: &Stage) {
        let there = |id: RegionId| stage.regions.iter().any(|r| r.id == id);
        if let Some(id) = self.region.filter(|id| !there(*id)) {
            self.vanished = Some(id);
        }
        if let Some(id) = self.vanished.filter(|id| there(*id)) {
            self.region = Some(id);
            self.vanished = None;
        }
        if !self.region.is_some_and(there) {
            self.region = stage.regions.first().map(|r| r.id);
        }
    }

    pub(super) fn choose(&mut self, region: RegionId) {
        self.region = Some(region);
        self.vanished = None;
    }

    pub(super) fn drawing(&self) -> bool {
        self.drawing == Some(true)
    }
}

/// `command` done to `stage`, where it is one the editor sends.
fn apply(command: &Command, stage: &mut Cow<'_, Stage>) {
    match command {
        Command::Transaction { commands } => {
            for command in commands {
                apply(command, stage);
            }
        }
        Command::SetStageProperty { id, property } if *id == stage.id => {
            let stage = match property {
                // Its regions change with it, which is the engine's to say.
                StageProperty::Size { .. } => return,
                _ => stage.to_mut(),
            };
            match property {
                StageProperty::Name { value } => stage.name.clone_from(value),
                StageProperty::KeepBlack { value } => stage.keep_black = *value,
                StageProperty::Layer { value } => stage.layer = *value,
                StageProperty::BlendGamma { value } => stage.blend_gamma = *value,
                StageProperty::Mask { value } => stage.mask.clone_from(value),
                StageProperty::Size { .. } => {}
            }
        }
        Command::AddRegion {
            stage: of,
            index,
            region,
        } if *of == stage.id => {
            if !stage.regions.iter().any(|r| r.id == region.id) {
                let at = (*index).min(stage.regions.len());
                stage.to_mut().regions.insert(at, region.clone());
            }
        }
        Command::RemoveRegion { stage: of, id } if *of == stage.id => {
            stage.to_mut().regions.retain(|r| r.id != *id);
        }
        Command::SetRegionProperty {
            stage: of,
            id,
            property,
        } if *of == stage.id => {
            let Some(region) = stage.to_mut().regions.iter_mut().find(|r| r.id == *id) else {
                return;
            };
            match property {
                RegionProperty::Bounds {
                    x,
                    y,
                    width,
                    height,
                    blend,
                } => {
                    (region.x, region.y) = (*x, *y);
                    (region.width, region.height) = (*width, *height);
                    if let Some(blend) = blend {
                        region.blend = *blend;
                    }
                    region.blend.clamp_to(*width, *height);
                }
                RegionProperty::Route { value } => region.route = *value,
                RegionProperty::Blend { value } => region.blend = *value,
                RegionProperty::Warp { value } => region.warp.clone_from(value),
                // The engine works the new mesh out.
                RegionProperty::MeshSplits { .. } => {}
            }
        }
        _ => {}
    }
}

/// What the editor's parts draw from.
#[derive(Clone, Copy)]
pub(super) struct Scene<'a> {
    pub stage: &'a Stage,
    pub routes: &'a [OutputRoute],
    /// The chosen region's place in the stage.
    pub chosen: Option<usize>,
    /// Each region's blend widths in force: top, left, right, bottom.
    pub widths: &'a [[u32; 4]],
    pub grids: &'a [RegionId],
    pub light: bool,
    /// The blends are off while the stage's grids show.
    pub hard: bool,
}

impl<'a> Scene<'a> {
    pub fn route(&self, id: Option<openlab_core::RouteId>) -> Option<&'a OutputRoute> {
        self.routes.iter().find(|r| Some(r.id) == id)
    }

    pub fn size(&self) -> (i64, i64) {
        (self.stage.width.into(), self.stage.height.into())
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let mut editors = std::mem::take(&mut view.win.settings.editors);
    editors.retain_mut(|editor| show(ctx, view, editor));
    view.win.settings.editors = editors;
}

/// Draws one stage's editor. False when it closed, or its stage went.
fn show(ctx: &egui::Context, view: &mut View<'_>, editor: &mut Editor) -> bool {
    let store = &view.doc.store;
    let Some(model) = store
        .workspace()
        .stages
        .iter()
        .find(|s| s.id == editor.stage)
    else {
        return false;
    };
    editor.message_before.clone_from(&editor.message);
    editor.flush(view, false);
    take_saved(ctx, editor);
    if let Some(path) = editor.mask_chosen.take() {
        let value = Some(MediaRef::new(path.to_string_lossy()));
        editor.set(view, StageProperty::Mask { value });
    }
    let title = words::stage_editor_title(&model.name);
    let which = Which::part(Tool::StageEditor, editor.stage.0.as_u128());
    let mut open = true;
    let closing = editor.closing;
    tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        // Laid out at its least size where the window is smaller for a moment (as one put away is).
        let whole = super::inside(ui);
        let least = Tool::StageEditor.spec().least;
        let whole = Rect::from_min_size(whole.min, whole.size().max(least));
        if closing || view.win.settings.end_asked == Some(true) {
            let field = ui.ctx().memory(|m| m.focused());
            if let Some(field) = field {
                ui.ctx().memory_mut(|m| m.surrender_focus(field));
            }
        }
        end_typing(ui);
        let stage = editor.projected(model).into_owned();
        editor.keep_chosen(&stage);
        // A stage with no region opens ready to draw one.
        editor.drawing.get_or_insert(stage.regions.is_empty());
        draw(ui, view, editor, &stage, whole);
        if editor.resize.is_some() {
            let behind = ui.interact(
                whole,
                ui.make_persistent_id("resize blocker"),
                Sense::click_and_drag(),
            );
            if behind.is_pointer_button_down_on() {
                resize_stage::to_front(ui.ctx(), view, editor.stage);
            }
        }
    });
    open &= !closing;
    if std::mem::take(&mut editor.front) {
        super::to_front(ctx, view.win.key.0, which);
    }
    if !open {
        // What is being typed is kept as the window goes: its field ends the typing when it is
        // drawn once more.
        if editor.draft.is_some() && !editor.closing {
            editor.closing = true;
            return true;
        }
        editor.flush(view, true);
        return false;
    }
    resize_stage::window(ctx, view, editor, model);
    true
}

/// A press outside the field being typed in ends the typing there and then, so what was typed is
/// sent before what the press does.
fn end_typing(ui: &Ui) {
    let Some(at) = ui.input(|i| {
        let pressed = i.pointer.any_pressed();
        pressed.then(|| i.pointer.interact_pos()).flatten()
    }) else {
        return;
    };
    let ctx = ui.ctx();
    if ctx.layer_id_at(at) != Some(ui.layer_id()) {
        return;
    }
    if let Some(id) = ctx.memory(|m| m.focused())
        && let Some(field) = ctx.read_response(id)
        && !field.rect.contains(at)
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

fn draw(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, stage: &Stage, whole: Rect) {
    let store = &view.doc.store;
    let routes = &store.workspace().routes;
    let entry = store.stages.iter().find(|e| e.stage == editor.stage);
    let grids = entry.map_or(&[][..], |e| e.grids.as_slice());
    let widths = openlab_core::blend_widths(&stage.regions, |r| {
        r.route.is_some_and(|id| routes.iter().any(|x| x.id == id))
    });
    let scene = Scene {
        stage,
        routes,
        chosen: stage
            .regions
            .iter()
            .position(|r| Some(r.id) == editor.region),
        widths: &widths,
        grids,
        light: entry.is_some_and(|e| e.grid_shade == GridShade::Light),
        hard: entry.is_some_and(|e| e.grid_blends_off) && !grids.is_empty(),
    };
    let (left, right) = (whole.left() + SIDE, whole.right() - SIDE);
    let row =
        |top: f32, height: f32| Rect::from_min_max(pos2(left, top), pos2(right, top + height));

    let mut y = whole.top() + TOP;
    name_row(ui, view, editor, stage, row(y, NAME_ROW));
    y += NAME_ROW + GAP;
    let problem = entry.and_then(|e| e.mask_problem.as_deref());
    size_row(
        ui,
        view,
        editor,
        stage,
        problem,
        row(y, Size::Small.height()),
    );
    y += Size::Small.height() + GAP;

    let tabs = [
        Segment::text(words::TAB_LAYOUT),
        Segment::text(words::TAB_WARPING),
    ];
    let mut bar = part(ui, row(y, Size::Regular.height()), whole);
    let chosen = Some(usize::from(editor.warping));
    let tab = controls::segments(
        &mut bar,
        "stage editor tabs",
        &tabs,
        chosen,
        Size::Regular,
        Some(TAB - 0.5),
    );
    if let Some(tab) = tab {
        editor.warping = tab == 1;
    }
    y += Size::Regular.height();
    rule(ui, row(y, 1.0));
    y += 1.0 + GAP;

    let boxed = Rect::from_min_size(
        pos2(right - BOX_WIDTH, y),
        vec2(BOX_WIDTH, TITLES + 2.0 + TABLE),
    );
    let table = Rect::from_min_max(pos2(left, y), pos2(boxed.left() - BOX_GAP, boxed.bottom()));
    stage_table::show(ui, view, editor, &scene, table, TITLES);
    ui.painter().rect_stroke(
        boxed.shrink(0.5),
        controls::rounded(BOX_RADIUS),
        Stroke::new(1.0, view.look.line),
        StrokeKind::Middle,
    );
    y = boxed.bottom() + GAP;
    // The foot, from the window's bottom up: its row, the rule over it and the message.
    let foot = whole.bottom() - BOTTOM - Size::Small.height();
    let line = foot - GAP - 1.0;
    let message = line - 4.0 - MESSAGE;
    if editor.warping {
        stage_warp::fields(ui, view, editor, &scene, boxed);
    } else {
        stage_table::fields(ui, view, editor, &scene, boxed);
    }
    // A press ends the typing in a field over them: what it then does under them starts from
    // where that leaves the regions.
    let fresh = editor.projected(stage).into_owned();
    let scene = Scene {
        stage: &fresh,
        ..scene
    };
    let tools = if editor.warping {
        Size::Small.height()
    } else {
        NAME_ROW
    };
    let tools = row(y, tools);
    let room = Rect::from_min_max(
        pos2(whole.left(), tools.bottom() + GAP),
        pos2(whole.right(), message),
    );
    if editor.warping {
        stage_warp::tools(ui, view, editor, &scene, tools);
        stage_warp::canvas(ui, view, editor, &scene, room);
    } else {
        stage_table::tools(ui, view, editor, &scene, tools);
        stage_canvas::show(ui, view, editor, &scene, room);
    }
    if !editor.message.is_empty() {
        let at = row(message, MESSAGE);
        let small = controls::font(Size::Small);
        let shown = words_at(
            ui,
            (at.left(), Align::Min),
            at.center().y,
            &editor.message,
            small,
            view.look.red,
            Some(at.width()),
        );
        shown.on_hover_text(&editor.message);
    }
    rule(ui, row(line, 1.0));
    foot_row(ui, view, editor, &scene, row(foot, Size::Small.height()));
}

/// The name, the layer and black between cues.
fn name_row(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, stage: &Stage, row: Rect) {
    let look = view.look;
    let small = controls::font(Size::Small);
    let cy = row.center().y;
    let name = words_at(
        ui,
        (row.left(), Align::Min),
        cy,
        words::STAGE_NAME_LABEL,
        small.clone(),
        look.label,
        None,
    );
    // From the right: the black box, the layer with its stepper, and the name takes the rest.
    let black = check_width(ui, words::KEEP_BLACK);
    let mut x = row.right() - black;
    let mut cell = part(ui, centred(x, black, Size::Small.check(), cy), row);
    let tick = super::tick_of(stage.keep_black);
    if controls::check(&mut cell, tick, words::KEEP_BLACK, Size::Small)
        .on_hover_text(words::KEEP_BLACK_TIP)
        .clicked()
    {
        let value = !stage.keep_black;
        editor.set(view, StageProperty::KeepBlack { value });
    }
    x -= 16.0 + STEPPER.x;
    let mut cell = part(ui, centred(x, STEPPER.x, STEPPER.y, cy), row);
    let step = controls::stepper_sized(&mut cell, "stage layer", words::COL_LAYER, Size::Small);
    x -= 2.0 + LAYER;
    let shown = layer_text(stage.layer);
    let mut cell = part(ui, centred(x, LAYER, Size::Small.field_height(), cy), row);
    let typed = super::field_in(
        &mut cell,
        &mut editor.draft,
        words::COL_LAYER,
        &shown,
        LAYER,
        Align::Min,
        Size::Small,
    );
    if step != 0 {
        let value = i32::from(stage.layer) + step;
        if let Ok(value) = u16::try_from(value)
            && value <= MAX_STAGE_LAYER
        {
            editor.set(view, StageProperty::Layer { value });
        }
    }
    if let Some(typed) = typed {
        match typed_layer(&typed) {
            Some(value) => editor.set(view, StageProperty::Layer { value }),
            None => editor.refuse(words::BAD_LAYER),
        }
    }
    let label = words_at(
        ui,
        (x - 8.0, Align::Max),
        cy,
        words::LAYER_LABEL,
        small,
        look.label,
        None,
    );
    label.clone().on_hover_text(words::LAYER_TIP);
    let field = Rect::from_min_max(
        pos2(name.rect.right() + 8.0, row.top()),
        pos2(label.rect.left() - 16.0, row.bottom()),
    );
    let mut cell = part(
        ui,
        centred(field.left(), field.width(), Size::Small.field_height(), cy),
        row,
    );
    let typed = super::field_in(
        &mut cell,
        &mut editor.draft,
        words::COL_NAME,
        &stage.name,
        field.width(),
        Align::Min,
        Size::Small,
    );
    if let Some(value) = typed {
        if value.trim().is_empty() {
            editor.refuse(words::BAD_STAGE_NAME);
        } else {
            editor.set(view, StageProperty::Name { value });
        }
    }
}

/// The small stepper's face.
pub(super) const STEPPER: egui::Vec2 = vec2(17.0, 22.0);

/// The layer as its field shows it: a word for the top and the bottom.
fn layer_text(layer: u16) -> String {
    match layer {
        MAX_STAGE_LAYER => words::LAYER_TOP.to_owned(),
        0 => words::LAYER_BOTTOM.to_owned(),
        _ => layer.to_string(),
    }
}

fn typed_layer(text: &str) -> Option<u16> {
    let text = text.trim();
    if text.eq_ignore_ascii_case(words::LAYER_TOP) {
        return Some(MAX_STAGE_LAYER);
    }
    if text.eq_ignore_ascii_case(words::LAYER_BOTTOM) {
        return Some(0);
    }
    text.parse().ok().filter(|n| *n <= MAX_STAGE_LAYER)
}

/// The size with the button that changes it, and the mask in its box.
fn size_row(
    ui: &mut Ui,
    view: &mut View<'_>,
    editor: &mut Editor,
    stage: &Stage,
    problem: Option<&str>,
    row: Rect,
) {
    let look = view.look;
    let small = controls::font(Size::Small);
    let cy = row.center().y;
    let label = words_at(
        ui,
        (row.left(), Align::Min),
        cy,
        words::SIZE_LABEL,
        small.clone(),
        look.label,
        None,
    );
    let size = words::pixel_size(stage.width, stage.height);
    let text = words_at(
        ui,
        (label.rect.right() + 8.0, Align::Min),
        cy,
        &size,
        small.clone(),
        look.label,
        None,
    );
    let button = Button::new(words::RESIZE).size(Size::Small);
    let w = button.fitting(ui).x;
    let at = centred(text.rect.right() + 12.0, w, row.height(), cy);
    let mut cell = part(ui, at, row);
    if button
        .show(&mut cell)
        .on_hover_text(words::RESIZE_TIP)
        .clicked()
    {
        editor.resize = Some(resize_stage::Dialog::new(stage));
    }
    let label = words_at(
        ui,
        (at.right() + 16.0, Align::Min),
        cy,
        words::MASK_LABEL,
        small.clone(),
        look.label,
        None,
    );
    let boxed = Rect::from_min_max(pos2(label.rect.right() + 8.0, row.top()), row.max);
    ui.painter().rect_stroke(
        boxed.shrink(0.5),
        controls::rounded(4.0),
        Stroke::new(1.0, look.line),
        StrokeKind::Middle,
    );
    let button = Button::new(words::MASK_CHOOSE).size(Size::Small);
    let w = button.fitting(ui).x;
    let at = centred(boxed.left() + 4.0, w, row.height(), cy);
    let mut cell = part(ui, at, row);
    if button
        .show(&mut cell)
        .on_hover_text(words::MASK_TIP)
        .clicked()
    {
        let of = editor.stage;
        view.out.push(Do::Pick(
            Wanted::StillImage,
            Box::new(move |app, key, path| {
                if let Some(editor) = app.window_mut(key).and_then(|w| w.settings.editor_mut(of)) {
                    editor.mask_chosen = Some(path);
                }
            }),
        ));
    }
    let mut end = boxed.right() - 6.0;
    if stage.mask.is_some() {
        let side = 16.0;
        end -= side;
        let mut cell = part(ui, centred(end, side, side, cy), row);
        if icons::remove(&mut cell, vec2(side, side), words::MASK_CLEAR).clicked() {
            editor.set(view, StageProperty::Mask { value: None });
        }
        end -= 8.0;
    }
    let from = at.right() + 8.0;
    let room = (end - from).max(0.0);
    let (shown, colour, tip) = match &stage.mask {
        None => (words::MASK_HINT.to_owned(), look.label_dim, words::MASK_TIP),
        Some(mask) => {
            let name = file_name(mask.as_str());
            let (text, colour) = match problem {
                Some(why) => (words::mask_problem(name, why), look.red),
                None => (name.to_owned(), look.label),
            };
            let cut = controls::middle_cut(ui.painter(), &text, room, &small);
            (cut, colour, mask.as_str())
        }
    };
    words_at(
        ui,
        (from, Align::Min),
        cy,
        &shown,
        small,
        colour,
        Some(room),
    )
    .on_hover_text(tip);
}

/// The last part of a stored path, whichever system wrote it.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The test grids and the guides at the left, the guide lines (Warping) and the scale at the right.
fn foot_row(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>, row: Rect) {
    let button = Button::new(words::GRID_SETTINGS).size(Size::Small);
    let w = button.fitting(ui).x;
    let mut cell = part(ui, Rect::from_min_size(row.min, vec2(w, row.height())), row);
    let response = button.show(&mut cell);
    egui::Popup::from_toggle_button_response(&response)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| grid_settings(ui, view, editor, scene));

    let mut x = row.left() + w + 12.0;
    // The routes the stage's regions are sent to: on when every one shows its guides.
    let store = &view.doc.store;
    let guided: Vec<_> = scene
        .routes
        .iter()
        .filter(|route| {
            scene
                .stage
                .regions
                .iter()
                .any(|r| r.route == Some(route.id))
        })
        .map(|route| route.id)
        .collect();
    let shown = guided
        .iter()
        .filter(|id| store.routes.iter().any(|e| e.route == **id && e.guides))
        .count();
    let tick = match shown {
        0 => controls::Tick::Off,
        n if n == guided.len() => controls::Tick::On,
        _ => controls::Tick::Mixed,
    };
    let w = check_width(ui, words::GUIDES_OF_STAGE);
    let mut cell = part(ui, centred(x, w, Size::Small.check(), row.center().y), row);
    if guided.is_empty() {
        cell.disable();
    }
    if controls::check(&mut cell, tick, words::GUIDES_OF_STAGE, Size::Small)
        .on_hover_text(words::GUIDES_OF_STAGE_TIP)
        .clicked()
    {
        let show = tick != controls::Tick::On;
        editor.ask(
            view,
            Request::SetRouteGuides {
                routes: guided,
                show,
            },
        );
    }

    let shown = editor
        .scale
        .map_or(words::SCALE_FIT.to_owned(), words::percent);
    let w = controls::popup_width(ui, &SCALES.map(words::percent), Size::Small);
    x = row.right() - w;
    let mut cell = part(
        ui,
        Rect::from_min_size(pos2(x, row.top()), vec2(w, row.height())),
        row,
    );
    let (response, picked) =
        controls::popup(&mut cell, &shown, Some(w), Size::Small, false, |ui| {
            let fit = controls::menu_choice(ui, editor.scale.is_none(), words::SCALE_FIT)
                .clicked()
                .then_some(None);
            SCALES.iter().fold(fit, |picked, p| {
                let on = controls::menu_choice(ui, editor.scale == Some(*p), words::percent(*p))
                    .clicked();
                picked.or(on.then_some(Some(*p)))
            })
        });
    name_popup(&response, words::SCALE, &shown);
    if let Some(scale) = picked.flatten() {
        editor.scale = scale;
        editor.centre = scale.is_some();
    }
    if editor.warping {
        stage_warp::guide_lines(ui, view, editor, scene, row, x - 12.0);
    }
}

/// The Grid Settings pop-over: the grids' shade, the blends under them, every grid shown or
/// hidden, and the grid saved as an image.
fn grid_settings(ui: &mut Ui, view: &mut View<'_>, editor: &mut Editor, scene: &Scene<'_>) {
    let look = view.look;
    let stage = editor.stage;
    let store = &view.doc.store;
    let entry = store.stages.iter().find(|e| e.stage == stage);
    let blends = !entry.is_some_and(|e| e.grid_blends_off);
    let pair = [words::GRID_SHOW_ALL, words::GRID_HIDE_ALL];
    let each = pair
        .iter()
        .map(|t| Button::new(t).fitting(ui).x)
        .fold(0.0, f32::max);
    let wide = 2.0 * each + 8.0;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(wide);
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            let title = words::grid_settings_for(&scene.stage.name);
            ui.vertical_centered(|ui| {
                let title = egui::RichText::new(title)
                    .font(semibold(13.0))
                    .color(look.label);
                ui.add(egui::Label::new(title).truncate().selectable(false));
            });
            let regular = controls::font(Size::Regular);
            let shades = [
                Segment::text(words::GRID_DARK),
                Segment::text(words::GRID_LIGHT),
            ];
            let widths: f32 = shades
                .iter()
                .map(|s| controls::segment_fit(ui, s, Size::Regular))
                .sum();
            let label_w = controls::text_width(ui, words::GRID_SHADE, Size::Regular).ceil();
            let (row, _) = ui.allocate_exact_size(vec2(wide, 24.0), Sense::hover());
            let x = row.center().x - (label_w + 8.0 + widths + 1.0) / 2.0;
            words_at(
                ui,
                (x, Align::Min),
                row.center().y,
                words::GRID_SHADE,
                regular.clone(),
                look.label,
                None,
            );
            let at = Rect::from_min_max(pos2(x + label_w + 8.0, row.top()), row.max);
            let mut cell = part(ui, at, row);
            let chosen = Some(usize::from(scene.light));
            let picked = controls::segments(
                &mut cell,
                "grid shade",
                &shades,
                chosen,
                Size::Regular,
                None,
            );
            if let Some(i) = picked {
                let shade = if i == 1 {
                    GridShade::Light
                } else {
                    GridShade::Dark
                };
                editor.ask(view, Request::SetGridShade { stage, shade });
            }
            let label_w = controls::text_width(ui, words::BLEND, Size::Regular).ceil();
            let (row, _) = ui.allocate_exact_size(vec2(wide, SWITCH.y), Sense::hover());
            let x = row.center().x - (label_w + 8.0 + SWITCH.x) / 2.0;
            words_at(
                ui,
                (x, Align::Min),
                row.center().y,
                words::BLEND,
                regular,
                look.label,
                None,
            );
            let at = Rect::from_min_size(pos2(x + label_w + 8.0, row.top()), SWITCH);
            if switch(ui, at, blends, words::GRID_BLENDS)
                .on_hover_text(words::GRID_BLENDS_TIP)
                .clicked()
            {
                editor.ask(
                    view,
                    Request::SetGridBlends {
                        stage,
                        blends: !blends,
                    },
                );
            }
            let regions: Vec<RegionId> = scene.stage.regions.iter().map(|r| r.id).collect();
            ui.horizontal(|ui| {
                for (text, show) in pair.into_iter().zip([true, false]) {
                    let clicked = ui
                        .add_enabled_ui(!regions.is_empty(), |ui| {
                            Button::new(text).width(each).show(ui).clicked()
                        })
                        .inner;
                    if clicked {
                        editor.ask(
                            view,
                            Request::SetRegionGrids {
                                stage,
                                regions: regions.clone(),
                                show,
                            },
                        );
                    }
                }
            });
            if Button::new(words::GRID_SAVE).width(wide).show(ui).clicked() {
                save_grid(view, editor, scene);
                ui.close();
            }
        });
}

/// `NSSwitch`'s frame, and a switch in it.
const SWITCH: egui::Vec2 = vec2(38.0, 22.0);

fn switch(ui: &mut Ui, rect: Rect, on: bool, name: &str) -> Response {
    let response = ui.interact(rect, ui.make_persistent_id(name), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
    let look = crate::ui::theme::Look::from(ui);
    let radius = rect.height() / 2.0;
    let fill = if on {
        look.accent
    } else {
        controls::tone(&look, 0.17)
    };
    ui.painter()
        .rect_filled(rect, controls::rounded(radius), fill);
    let x = if on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), radius - 1.5, Color32::WHITE);
    response
}

/// Asks where the stage's grid goes as an image, and writes it off this thread: a large stage's
/// takes a while.
fn save_grid(view: &mut View<'_>, editor: &Editor, scene: &Scene<'_>) {
    let of = editor.stage;
    let (width, height, light) = (scene.stage.width, scene.stage.height, scene.light);
    let name = words::grid_file(&scene.stage.name);
    view.out.push(Do::Pick(
        Wanted::Png { name },
        Box::new(move |app, key, path| {
            let Some(editor) = app.window_mut(key).and_then(|w| w.settings.editor_mut(of)) else {
                return;
            };
            let (send, receive) = mpsc::channel();
            let work = move || {
                let _ = send.send(write_grid(&path, width, height, light));
            };
            // A thread that could not be started drops the sender, which is said as a failure.
            let _ = std::thread::Builder::new()
                .name("grid image".into())
                .spawn(work);
            editor.saving = Some(receive);
        }),
    ));
}

/// Writes the grid beside its place and then into it, so a write that fails leaves no half file.
fn write_grid(path: &Path, width: u32, height: u32, light: bool) -> Result<(), String> {
    let bytes = stage_tools::grid_png(width, height, light)
        .ok_or_else(|| words::GRID_TOO_BIG.to_owned())?;
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    let part = PathBuf::from(name);
    let written = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path));
    written.map_err(|why| {
        let _ = std::fs::remove_file(&part);
        words::grid_not_saved(&why.to_string())
    })
}

/// What became of a grid image being written.
fn take_saved(ctx: &egui::Context, editor: &mut Editor) {
    let Some(saving) = &editor.saving else {
        return;
    };
    match saving.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        Ok(Ok(())) => editor.message.clear(),
        Ok(Err(why)) => editor.message = why,
        Err(mpsc::TryRecvError::Disconnected) => editor.message = words::grid_not_saved(""),
    }
    editor.message_before.clone_from(&editor.message);
    editor.saving = None;
}

// What the parts share

/// The rect `width` by `height` from `x`, centred on the line `cy`.
pub(super) fn centred(x: f32, width: f32, height: f32, cy: f32) -> Rect {
    Rect::from_min_size(
        pos2(x, (cy - height / 2.0).round()),
        vec2(width.max(0.0), height),
    )
}

/// One line of words, centred on the line `cy`, from, up to or centred on `x` as its alignment
/// says, and cut at its end where it is wider than `width`.
#[allow(clippy::too_many_arguments)]
pub(super) fn words_at(
    ui: &mut Ui,
    (x, align): (f32, Align),
    cy: f32,
    text: &str,
    font: FontId,
    colour: Color32,
    width: Option<f32>,
) -> Response {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
    if let Some(width) = width {
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    }
    let galley = ui.painter().layout_job(job);
    let size = vec2(galley.size().x.ceil(), galley.size().y);
    let left = match align {
        Align::Min => x,
        Align::Center => (x - size.x / 2.0).round(),
        Align::Max => x - size.x,
    };
    let rect = Rect::from_min_size(pos2(left, cy - size.y / 2.0), size);
    #[allow(clippy::cast_possible_truncation)]
    let id = ui.make_persistent_id(("words", x as i32, cy as i32));
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().galley(rect.min, galley, colour);
    response
}

/// Names a pop-up by what it is for, with what it shows as its value.
pub(super) fn name_popup(response: &Response, name: &str, shown: &str) {
    let enabled = response.enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, name);
        info.current_text_value = Some(shown.to_owned());
        info
    });
}

/// A small check box's width with its title.
pub(super) fn check_width(ui: &Ui, text: &str) -> f32 {
    Size::Small.mark() + 4.0 + controls::text_width(ui, text, Size::Small).ceil()
}

/// A one-point rule across `row`.
pub(super) fn rule(ui: &Ui, row: Rect) {
    let look = crate::ui::theme::Look::from(ui);
    ui.painter().rect_filled(row, 0, look.line);
}

/// Gives a canvas the arrow keys while it has the keyboard focus, which a press on it gives it.
pub(super) fn take_keys(ui: &Ui, editor: &mut Editor, response: &Response) -> bool {
    if ui.input(|i| i.pointer.any_pressed()) && response.contains_pointer() {
        response.request_focus();
    }
    if !response.has_focus() {
        return false;
    }
    editor.canvas = Some(response.id);
    let filter = EventFilter {
        tab: false,
        horizontal_arrows: true,
        vertical_arrows: true,
        escape: false,
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
    true
}

/// The arrows and letters a canvas is worked with, taken out of the input before the window it is
/// drawn inside takes them for the list.
pub fn take_canvas_keys(ctx: &egui::Context) -> Vec<egui::Event> {
    use egui::Key;
    let own = |event: &egui::Event| match event {
        egui::Event::Text(_) => true,
        egui::Event::Key { key, modifiers, .. } => {
            !modifiers.command
                && matches!(
                    key,
                    Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::W
                        | Key::A
                        | Key::S
                        | Key::D
                )
        }
        _ => false,
    };
    ctx.input_mut(|i| {
        let (own, rest) = std::mem::take(&mut i.events).into_iter().partition(own);
        i.events = rest;
        own
    })
}

/// The arrow keys pressed, their repeats too, as steps across and down, ten long with Shift.
pub(super) fn arrows(ui: &Ui) -> Vec<(i64, i64, egui::Modifiers)> {
    ui.input(|i| {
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
                let step = if modifiers.shift { 10 } else { 1 };
                let (dx, dy) = match key {
                    egui::Key::ArrowLeft => (-step, 0),
                    egui::Key::ArrowRight => (step, 0),
                    egui::Key::ArrowUp => (0, -step),
                    egui::Key::ArrowDown => (0, step),
                    _ => return None,
                };
                Some((dx, dy, *modifiers))
            })
            .collect()
    })
}

/// A blend gamma as typed, where it is one a stage may have.
pub(super) fn typed_gamma(text: &str) -> Option<BlendGamma> {
    let value: f64 = text.trim().parse().ok()?;
    (MIN_BLEND_GAMMA..=MAX_BLEND_GAMMA)
        .contains(&value)
        .then_some(BlendGamma(value))
}

/// A corner's coordinate: a whole number as such, else one decimal.
pub(super) fn coordinate(value: f64) -> String {
    let value = (value * 10.0).round() / 10.0;
    if value.fract() == 0.0 {
        // No "-0".
        format!("{:.0}", value + 0.0)
    } else {
        format!("{value:.1}")
    }
}

/// A number of pixels as typed, from a centre.
pub(super) fn typed_coordinate(text: &str) -> Option<f64> {
    let value: f64 = text.trim().parse().ok()?;
    (value.is_finite() && value.abs() <= 100_000.0).then_some(value)
}
