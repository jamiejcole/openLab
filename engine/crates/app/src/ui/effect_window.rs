// SPDX-License-Identifier: GPL-3.0-or-later

//! The effect windows, as the macOS app's: one for an effect of a cue or of an output of a patch,
//! with a graph of what it does over its settings. A window follows its cue or patch and closes
//! with it. It has the workspace's keys as the inspector's window has, and no field has the caret
//! until one is clicked. The controls of a picture's effect (VID-10) are the same ones, in the
//! inspector's Video FX tab ([`panel`]).

mod graphs;
pub mod panel;

use std::collections::HashMap;

use eframe::egui::{self, Align2, Context, Id, Rect, Sense, Ui, pos2, vec2};
use openlab_core::{
    CueId, CueKind, Effect, EffectEdit, EffectId, EffectKind, Medium, ParamRange, ParamSpec,
    ParamValue, PatchPlace, Unit,
};

use super::controls::{self as ctl, Size, Tick};
use super::inspector::{effects as list, fade_rate, video_fx};
use super::tool_window::{self, Place, Spec, Tool, Which};
use super::window::{Do, View};
use crate::cues;
use crate::effects::{self, Holder, Pairing};
use crate::strings::{self, effects as words};

/// How many open windows step away from each other before they start over.
const STEPS: usize = 8;
const STEP: f32 = 26.0;

/// The open effect windows of a workspace window.
#[derive(Debug, Default)]
pub struct State {
    open: Vec<Open>,
    /// What the Video FX tab holds of each effect whose controls it shows.
    panel: Vec<Open>,
    /// The effect just added, until its row is brought into view.
    pub added: Option<EffectId>,
    /// The picture's effect chosen on each cue, and its place, which another takes when it goes.
    chosen: HashMap<CueId, (EffectId, usize)>,
    /// Esc: the field being typed in lets go of the keys.
    unfocus: bool,
}

#[derive(Debug)]
struct Open {
    /// Whose effect it is, and in which of a cue's lists.
    of: Holder,
    effect: EffectId,
    /// The pass the tab last drew it in.
    pass: u64,
    /// What it was when the window first drew it; a window closes when that changes.
    kind: Option<EffectKind>,
    step: usize,
    /// Asked for again while open: bring it to the front.
    front: bool,
    /// The parameter being typed and its text, not yet taken.
    draft: Option<(String, String)>,
    /// Why the last value typed was not taken.
    message: Option<String>,
    /// The drag of a slider, a value box or an equaliser handle: one undo step.
    drag: Option<Drag>,
    /// Show Mode came on while a press was held: it moves nothing until it is let go.
    let_go: bool,
}

#[derive(Clone, Debug)]
struct Drag {
    join: String,
    /// What the drag started from: a slider knob's grip, a value box's place on its range.
    start: f32,
    /// The equaliser's filter whose handle is held, and where on the handle.
    handle: Option<(&'static str, egui::Vec2)>,
    /// Where the pointer was when the drag last moved something.
    last: Option<egui::Pos2>,
}

impl Drag {
    /// Whether the pointer moved since. One held still changes nothing: an undo of what the drag
    /// did stays until it moves again.
    fn moved(&mut self, pointer: egui::Pos2) -> bool {
        self.last.replace(pointer) != Some(pointer)
    }
}

impl Open {
    fn new(of: Holder, effect: EffectId, step: usize) -> Self {
        Self {
            of,
            effect,
            pass: 0,
            kind: None,
            step,
            front: false,
            draft: None,
            message: None,
            drag: None,
            let_go: false,
        }
    }

    /// The drag under way, when the pointer moved since it last changed something.
    fn moved(&mut self, pointer: egui::Pos2) -> Option<Drag> {
        let drag = self.drag.as_mut()?;
        drag.moved(pointer).then(|| drag.clone())
    }
}

impl State {
    /// The open windows, the one opened last at the end.
    pub fn windows(&self) -> Vec<Which> {
        self.open.iter().map(|o| which(o.of, o.effect)).collect()
    }

    /// The size one of the open windows is made at.
    pub fn size_of(&self, window: Which) -> Option<egui::Vec2> {
        let open = self.open.iter().find(|o| which(o.of, o.effect) == window)?;
        Some(spec(open.kind?).size)
    }

    /// What is typed is dropped.
    pub fn drop_typed(&mut self) {
        for open in self.open.iter_mut().chain(&mut self.panel) {
            open.draft = None;
        }
        self.unfocus = true;
    }
}

fn which(of: Holder, effect: EffectId) -> Which {
    let holder = match of {
        Holder::Cue(id, _) => id.0.as_u128(),
        // Two outputs of one patch may hold effects of one id.
        Holder::Output(id, at) => {
            let side = match at {
                PatchPlace::Output { .. } => 1,
                PatchPlace::DeviceOutput { .. } => 2,
            };
            id.0.as_u128() ^ (((effects::number_of(at) as u128) << 2 | side) << 64)
        }
    };
    Which::part(Tool::Effect, holder ^ effect.0.as_u128().rotate_left(1))
}

/// Opens the window of `effect` of `of`, or brings the one open to the front.
pub fn open(view: &mut View<'_>, of: Holder, effect: EffectId) {
    let windows = &mut view.win.effect_windows.open;
    if let Some(open) = windows
        .iter_mut()
        .find(|o| o.of == of && o.effect == effect)
    {
        open.front = true;
        return;
    }
    let step = windows.len() % STEPS;
    windows.push(Open::new(of, effect, step));
}

/// The effect a window shows, as it will be once every edit sent is made.
struct Shown {
    effect: Effect,
    /// A Fade's effect it holds no entry for yet: an edit adds it.
    stored: bool,
    fade: bool,
    /// How many effects its holder has.
    count: usize,
    /// It is on the second output of a pair, which goes through this output's effects instead.
    unused: Option<usize>,
    /// Nothing can be changed: in Show Mode, or while it is unused.
    locked: bool,
}

fn shown(view: &View<'_>, of: Holder, effect: EffectId) -> Option<Shown> {
    let locked = view.doc.edit_locked();
    let cue = match of {
        Holder::Cue(id, _) => view.doc.store.cue(id)?,
        Holder::Output(id, at) => {
            let patches = &view.doc.store.workspace().patches;
            let patch = patches.iter().find(|p| p.id == id)?;
            let patch = view.win.sent.patch(view.out, patch);
            let own = effects::chain(&patch, at)?.effects;
            let second = effects::pairing(&patch, at, usize::MAX) == Pairing::Second;
            return Some(Shown {
                effect: own.iter().find(|e| e.id == effect)?.clone(),
                stored: true,
                fade: false,
                count: own.len(),
                unused: second.then(|| effects::number_of(at)),
                locked: locked || second,
            });
        }
    };
    let medium = of.medium();
    let own = list::current(view, cue, medium);
    let count = own.len();
    if matches!(cue.kind, CueKind::Fade { .. }) {
        // A picture's entry the target lost stays to be unticked.
        let (entries, lost) = match medium {
            Medium::Sound => (fade_rate::entries(view, cue), false),
            Medium::Picture => (video_fx::entries(view, cue), true),
        };
        let entry =
            (entries.into_iter()).find(|e| e.entry.id == effect && (lost || e.on_target))?;
        return Some(Shown {
            effect: entry.entry,
            stored: entry.stored,
            fade: true,
            count,
            unused: None,
            locked,
        });
    }
    Some(Shown {
        effect: own.into_iter().find(|e| e.id == effect)?,
        stored: true,
        fade: false,
        count,
        unused: None,
        locked,
    })
}

/// Whose effect a window shows, as its title says.
fn holder_title(view: &View<'_>, of: Holder) -> Option<String> {
    let store = &view.doc.store;
    match of {
        Holder::Cue(id, _) => Some(cues::title(store, store.cue(id)?)),
        Holder::Output(id, at) => {
            let patch = store.workspace().patches.iter().find(|p| p.id == id)?;
            let sent = view.win.sent.patch(view.out, patch);
            let output = if effects::chain(&sent, at)?.channels == 2 {
                words::pair(at)
            } else {
                words::place(at)
            };
            let name = if patch.name.is_empty() {
                strings::problems::UNTITLED_PATCH
            } else {
                &patch.name
            };
            Some(words::output_title(name, &output))
        }
    }
}

/// The settings of an effect of `kind` as `of` has them: a relative Fade's of a picture are
/// amounts.
pub fn specs_of(view: &View<'_>, of: Holder, kind: EffectKind) -> Vec<ParamSpec> {
    let store = &view.doc.store;
    let specs = (store.effects.as_ref())
        .and_then(|c| effects::specs(c, kind))
        .unwrap_or_default();
    let relative = of.medium() == Medium::Picture
        && (of.cue().and_then(|id| store.cue(id)))
            .is_some_and(|c| effects::is_relative(&view.win.sent.cue(view.out, c)));
    if relative {
        effects::amounts(specs)
    } else {
        specs.to_vec()
    }
}

/// Sends the values of `values` that differ from the effect's, as one undo step.
fn change(
    view: &mut View<'_>,
    of: Holder,
    effect: EffectId,
    values: &[(String, ParamValue)],
    join: Option<String>,
) {
    let Some(now) = shown(view, of, effect) else {
        return;
    };
    let changed: Vec<_> = values
        .iter()
        .filter(|(key, value)| now.effect.param(key) != Some(*value))
        .collect();
    if changed.is_empty() || now.locked {
        return;
    }
    let command = if now.stored {
        cues::all(
            changed
                .into_iter()
                .map(|(param, value)| {
                    of.edit(EffectEdit::SetParam {
                        id: effect,
                        param: param.clone(),
                        value: *value,
                    })
                })
                .collect(),
        )
    } else {
        let added = changed.into_iter().fold(now.effect, |e, (key, value)| {
            effects::with_param(&e, key, *value)
        });
        Some(of.edit(EffectEdit::Add {
            index: now.count,
            effect: added,
        }))
    };
    if let Some(command) = command {
        view.out.push(Do::Edit(command, join));
    }
}

fn set_on(view: &mut View<'_>, of: Holder, effect: EffectId, value: bool) {
    let Some(now) = shown(view, of, effect) else {
        return;
    };
    let edit = if now.stored {
        EffectEdit::SetOn { id: effect, value }
    } else {
        let mut added = now.effect;
        added.on = value;
        EffectEdit::Add {
            index: now.count,
            effect: added,
        }
    };
    view.edit(of.edit(edit));
}

/// Takes what is typed in `open`'s window, saying why when it cannot be. A refusal its
/// window alone shows is given back, for where that window is not seen or is about to go.
fn commit(view: &mut View<'_>, open: &mut Open) -> Option<String> {
    let (key, text) = open.draft.take()?;
    let now = shown(view, open.of, open.effect)?;
    let (min, max, unit, kind) = now.effect.kind().and_then(|kind| {
        let specs = specs_of(view, open.of, kind);
        let spec = specs.iter().find(|s| s.key == key.as_str())?;
        let (min, max, unit) = effects::limits(&spec.range)?;
        Some((min, max, unit, kind))
    })?;
    let was = effects::number(&now.effect, &key);
    if text == effects::text(was, unit) || now.locked {
        return None;
    }
    let Some(value) = effects::typed(&text, unit) else {
        let why = words::not_a_number(&words::param(kind, &key));
        if open.of.medium() == Medium::Picture {
            view.out.push(Do::Refuse(why));
            return None;
        }
        view.win.refusals += 1;
        open.message = Some(why.clone());
        return Some(why);
    };
    open.message = None;
    let value = ParamValue::Number(value.clamp(min, max));
    change(view, open.of, open.effect, &[(key, value)], None);
    None
}

/// Takes what is typed in every window, before something that must have it. The footer says a
/// refusal too: it holds that thing back, and the effect's window may go before it is read.
pub fn commit_now(view: &mut View<'_>) {
    let mut windows = std::mem::take(&mut view.win.effect_windows.open);
    for open in &mut windows {
        let why = commit(view, open);
        view.out.extend(why.map(Do::Say));
    }
    view.win.effect_windows.open = windows;
    let mut held = std::mem::take(&mut view.win.effect_windows.panel);
    for open in &mut held {
        let why = commit(view, open);
        view.out.extend(why.map(Do::Say));
    }
    view.win.effect_windows.panel = held;
}

/// The size of each kind's window, as the macOS app's, and the least it can be made.
fn spec(kind: EffectKind) -> Spec {
    let (size, least) = match kind {
        EffectKind::Eq => (vec2(870.0, 450.0), vec2(830.0, 430.0)),
        EffectKind::Compressor => (vec2(731.0, 276.0), vec2(691.0, 276.0)),
        EffectKind::Delay => (vec2(480.0, 333.0), vec2(440.0, 313.0)),
        // A picture's effect has no window; it would have the reverb's.
        _ => (vec2(490.0, 391.0), vec2(450.0, 371.0)),
    };
    Spec {
        size,
        least,
        resizable: true,
        floats: false,
        takes_keys: true,
    }
}

/// Draws every open effect window.
pub fn windows(ctx: &Context, view: &mut View<'_>) {
    panel::settle(ctx, view);
    let mut windows = std::mem::take(&mut view.win.effect_windows.open);
    if std::mem::take(&mut view.win.effect_windows.unfocus) {
        ctx.memory_mut(egui::Memory::stop_text_input);
    }
    windows.retain_mut(|open| {
        let which = which(open.of, open.effect);
        let now = shown(view, open.of, open.effect);
        // A window closes with its cue or patch and its effect.
        let Some((kind, spec_of)) = now
            .as_ref()
            .and_then(|s| s.effect.kind())
            .filter(|kind| open.kind.is_none_or(|k| k == *kind))
            .map(|kind| (kind, spec(kind)))
        else {
            view.win.tools.forget(which);
            return false;
        };
        let new = open.kind.replace(kind).is_none();
        let locked = now.as_ref().is_some_and(|s| s.locked);
        if locked {
            open.draft = None;
            open.drag = None;
        }
        let Some(holder) = holder_title(view, open.of) else {
            return false;
        };
        let title = words::window_title(&holder, words::kind(kind));
        if new {
            place(ctx, view, which, spec_of, open.step);
        }
        if std::mem::take(&mut open.front) {
            tool_window::front(ctx, view.win.key.0, which);
        }
        let mut stays = true;
        tool_window::show_as(ctx, view, which, spec_of, &title, &mut stays, |ui, view| {
            // This window's own pointer: another window's knows nothing of a press held here.
            let held = ui.input(|i| i.pointer.any_down());
            open.let_go = held && (locked || open.let_go);
            contents(ui, view, open, kind);
        });
        if !stays {
            // What is typed is taken as the window closes, which cannot say a refusal any more.
            let why = commit(view, open);
            view.out.extend(why.map(Do::Say));
        }
        stays
    });
    // Windows opened while these were drawn are kept.
    windows.append(&mut view.win.effect_windows.open);
    view.win.effect_windows.open = windows;
}

/// Over the upper right of the workspace window, each a step from the last.
fn place(ctx: &Context, view: &mut View<'_>, which: Which, spec: Spec, step: usize) {
    let Some(owner) = ctx.input(|i| i.viewport().outer_rect) else {
        return;
    };
    let step = step as f32 * STEP;
    let corner = pos2(
        (owner.center().x - spec.size.x / 2.0 + step).round(),
        (owner.top() + 60.0 + step).round(),
    );
    let pass = ctx.cumulative_pass_nr();
    view.win.tools.opens_at(
        which,
        pass,
        Place {
            corner: Some(corner),
            size: spec.size,
        },
    );
}

/// What one window draws with.
struct Editor<'a, 'v> {
    view: &'a mut View<'v>,
    open: &'a mut Open,
    kind: EffectKind,
    effect: Effect,
    specs: Vec<ParamSpec>,
    locked: bool,
}

const MARGIN: f32 = 14.0;
const TOP: f32 = 10.0;
const SPACING: f32 = 10.0;

fn contents(ui: &mut Ui, view: &mut View<'_>, open: &mut Open, kind: EffectKind) {
    let Some(now) = shown(view, open.of, open.effect) else {
        return;
    };
    let locked = now.locked;
    let specs = specs_of(view, open.of, kind);
    let look = view.look;
    let whole = super::status::whole(ui).intersect(ui.clip_rect());
    ui.painter().rect_filled(whole, 0.0, look.window);
    let inner = Rect::from_min_max(
        pos2(whole.left() + MARGIN, whole.top() + TOP),
        pos2(whole.right() - MARGIN, whole.bottom() - MARGIN),
    );
    // The top bar: why a value was not taken or nothing can be set, and the effect's tick.
    let bar = Rect::from_min_size(inner.min, vec2(inner.width(), Size::Regular.mark()));
    let title = if now.fade {
        words::WINDOW_FADES
    } else {
        words::WINDOW_ON
    };
    let mut top = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bar)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let on = now.effect.on;
    let tick = top
        .add_enabled_ui(!locked, |ui| {
            let tick = if on { Tick::On } else { Tick::Off };
            ctl::check(ui, tick, title, Size::Regular)
        })
        .inner;
    if tick.clicked() {
        set_on(view, open.of, open.effect, !on);
    }
    let unused = now.unused.map(words::own_unused);
    if let Some(message) = open.message.as_ref().or(unused.as_ref()) {
        top.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ctl::label(
                ui,
                message,
                ctl::font(Size::Small),
                look.caution,
                Some(ui.available_width()),
            );
        });
    }
    let body = Rect::from_min_max(pos2(inner.left(), bar.bottom() + SPACING), inner.max);
    let mut editor = Editor {
        view,
        open,
        kind,
        effect: now.effect,
        specs,
        locked,
    };
    match kind {
        EffectKind::Eq => editor.equaliser(ui, body),
        EffectKind::Compressor => editor.compressor(ui, body),
        _ => editor.over_time(ui, body),
    }
    ui.allocate_rect(ui.max_rect(), Sense::hover());
}

const ROW: f32 = 23.0;
const ROW_GAP: f32 = 6.0;
const COLUMN_GAP: f32 = 8.0;
const BOX_WIDTH: f32 = 62.0;
const BOX_HEIGHT: f32 = 22.0;
const TRACK_INSET: f32 = 6.0;
const KNOB: f32 = 14.0;
const SLIDER_HEIGHT: f32 = 18.0;

/// The height `rows` rows take.
fn rows_height(rows: usize) -> f32 {
    (rows as f32 * (ROW + ROW_GAP) - ROW_GAP).max(0.0)
}

impl Editor<'_, '_> {
    fn number(&self, key: &str) -> f64 {
        effects::number(&self.effect, key)
    }

    fn range(&self, key: &str) -> Option<(f64, f64, Unit)> {
        let spec = self.specs.iter().find(|s| s.key == key)?;
        effects::limits(&spec.range)
    }

    fn change(&mut self, values: &[(String, ParamValue)], join: Option<String>) {
        self.open.message = None;
        change(self.view, self.open.of, self.open.effect, values, join);
        for (key, value) in values {
            self.effect = effects::with_param(&self.effect, key, *value);
        }
    }

    fn join(&self) -> String {
        format!("effect:{}:{}", self.open.effect.0, uuid::Uuid::new_v4())
    }

    fn compressor(&mut self, ui: &mut Ui, body: Rect) {
        let side = 220.0;
        let graph = Rect::from_min_size(
            pos2(body.left(), body.center().y - side / 2.0),
            vec2(side, side),
        );
        graphs::compressor(ui, graph, &self.effect, self.kind, self.locked);
        let rows = Rect::from_min_max(pos2(graph.right() + MARGIN, body.top()), body.max);
        self.rows(ui, rows);
    }

    /// The delay and the reverb: the graph over the rows, taking the height they leave.
    fn over_time(&mut self, ui: &mut Ui, body: Rect) {
        let height = rows_height(self.specs.len());
        let graph = Rect::from_min_max(
            body.min,
            pos2(
                body.right(),
                (body.bottom() - height - MARGIN).max(body.top() + 110.0),
            ),
        );
        if self.kind == EffectKind::Delay {
            graphs::delay(ui, graph, &self.effect, self.kind, self.locked);
        } else {
            graphs::reverb(ui, graph, &self.effect, self.kind, self.locked);
        }
        let rows = Rect::from_min_max(pos2(body.left(), graph.bottom() + MARGIN), body.max);
        self.rows(ui, rows);
    }

    /// A row for each parameter: its name, the least, a slider, the most, a box and the unit.
    fn rows(&mut self, ui: &mut Ui, area: Rect) {
        let specs = self.specs.clone();
        let font = ctl::font(Size::Small);
        let width = |ui: &Ui, text: &str| {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
                    .ceil()
            })
        };
        let (mut name, mut least, mut most, mut unit_width) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        for spec in &specs {
            if let Some((min, max, unit)) = effects::limits(&spec.range) {
                name = name.max(width(ui, &words::param(self.kind, &spec.key)));
                least = least.max(width(ui, &effects::text(min, unit)));
                most = most.max(width(ui, &effects::text(max, unit)));
                unit_width = unit_width.max(width(ui, words::unit(unit)));
            }
        }
        let slider_left = area.left() + name + least + 2.0 * COLUMN_GAP;
        let slider_right = area.right() - most - BOX_WIDTH - unit_width - 3.0 * COLUMN_GAP;
        for (i, spec) in specs.iter().enumerate() {
            let top = area.top() + i as f32 * (ROW + ROW_GAP);
            let middle = top + ROW / 2.0;
            let slider = Rect::from_x_y_ranges(
                slider_left..=slider_right.max(slider_left + 20.0),
                (middle - SLIDER_HEIGHT / 2.0)..=(middle + SLIDER_HEIGHT / 2.0),
            );
            let label = words::param(self.kind, &spec.key);
            if matches!(spec.range, ParamRange::Switch { .. }) {
                let at = Rect::from_min_max(pos2(slider_left, top), pos2(area.right(), top + ROW));
                self.switch(ui, at, &spec.key, &label);
                continue;
            }
            let Some((min, max, unit)) = effects::limits(&spec.range) else {
                continue;
            };
            // The limiter's ceiling does nothing while the limiter is off.
            let live = !(self.kind == EffectKind::Compressor
                && spec.key == "ceiling"
                && !effects::ticked(&self.effect, "limiter_on"));
            let look = self.view.look;
            let dim = if live { look.label_dim } else { look.faint };
            let text = |at: egui::Pos2, align: Align2, words: &str, colour| {
                ctl::crisp(ui).text(at.round(), align, words, font.clone(), colour);
            };
            text(
                pos2(area.left() + name, middle),
                Align2::RIGHT_CENTER,
                &label,
                ctl::ink(&look, live),
            );
            text(
                pos2(slider_left - COLUMN_GAP, middle),
                Align2::RIGHT_CENTER,
                &effects::text(min, unit),
                dim,
            );
            text(
                pos2(slider.right() + COLUMN_GAP, middle),
                Align2::LEFT_CENTER,
                &effects::text(max, unit),
                dim,
            );
            let boxed = Rect::from_min_size(
                pos2(
                    area.right() - unit_width - COLUMN_GAP - BOX_WIDTH,
                    middle - BOX_HEIGHT / 2.0,
                ),
                vec2(BOX_WIDTH, BOX_HEIGHT),
            );
            text(
                pos2(boxed.right() + COLUMN_GAP, middle),
                Align2::LEFT_CENTER,
                words::unit(unit),
                dim,
            );
            self.slider(ui, slider, &spec.key, &label, (min, max, unit), live);
            self.value(ui, boxed, &spec.key, &label, live, false);
        }
    }

    fn switch(&mut self, ui: &mut Ui, at: Rect, key: &str, label: &str) {
        let on = effects::ticked(&self.effect, key);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(at)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let clicked = child
            .add_enabled_ui(!self.locked, |ui| {
                let tick = if on { Tick::On } else { Tick::Off };
                ctl::check(ui, tick, label, Size::Small).clicked()
            })
            .inner;
        if clicked {
            self.change(&[(key.to_owned(), ParamValue::Switch(!on))], None);
        }
    }

    fn slider(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        key: &str,
        label: &str,
        (min, max, unit): (f64, f64, Unit),
        live: bool,
    ) {
        let enabled = live && !self.locked;
        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let id = ui.scope_id().with(("slider", key));
        let response = ui.interact(rect, id, sense);
        let value = self.number(key);
        let name = words::slider(label);
        response.widget_info(|| egui::WidgetInfo::slider(enabled, value, &name));
        let (from, to) = (rect.left() + KNOB / 2.0, rect.right() - KNOB / 2.0);
        let span = (to - from).max(1.0);
        #[allow(clippy::cast_possible_truncation)]
        let knob = from + span * effects::position(min, max, value) as f32;
        let pressed = enabled && response.is_pointer_button_down_on();
        let pointer = response.interact_pointer_pos();
        if let Some(pointer) = pointer.filter(|_| pressed) {
            // A press on the knob keeps its grip; one beside it brings the knob there.
            if self.open.drag.is_none() && !self.open.let_go {
                let grip = pointer.x - knob;
                let on_knob = grip.abs() <= KNOB / 2.0;
                self.open.drag = Some(Drag {
                    join: self.join(),
                    start: if on_knob { grip } else { 0.0 },
                    handle: None,
                    last: on_knob.then_some(pointer),
                });
            }
            if let Some(drag) = self.open.moved(pointer) {
                let at = f64::from((pointer.x - drag.start - from) / span);
                let to = effects::value_at(min, max, unit, at);
                let value = [(key.to_owned(), ParamValue::Number(to))];
                self.change(&value, Some(drag.join));
            }
        } else if response.drag_stopped() || response.clicked() {
            self.open.drag = None;
        }
        if !ui.is_rect_visible(rect) {
            return;
        }
        let look = self.view.look;
        let painter = ctl::crisp(ui);
        let track = Rect::from_x_y_ranges(
            (rect.left() + TRACK_INSET)..=(rect.right() - TRACK_INSET),
            (rect.center().y - 2.0)..=(rect.center().y + 2.0),
        );
        let now = self.number(key);
        #[allow(clippy::cast_possible_truncation)]
        let knob = from + span * effects::position(min, max, now) as f32;
        painter.rect_filled(track, 2.0, look.line);
        painter.rect_filled(
            track.with_max_x(knob.max(track.left())),
            2.0,
            // A slider that takes nothing fills in grey, as AppKit's.
            if enabled {
                look.accent
            } else {
                egui::Color32::from_gray(if look.dark { 110 } else { 170 })
            },
        );
        painter.circle_filled(
            pos2(knob, rect.center().y),
            KNOB / 2.0,
            egui::Color32::from_gray(if enabled { 230 } else { 130 }),
        );
        // A light ground needs an edge round the pale knob.
        if !look.dark {
            painter.circle_stroke(
                pos2(knob, rect.center().y),
                KNOB / 2.0,
                egui::Stroke::new(0.5, egui::Color32::from_gray(128)),
            );
        }
    }

    /// A value's box: typed in after a click, or dragged up and down.
    /// `ticked`: a Fade moves it, so its box is coloured.
    fn value(&mut self, ui: &mut Ui, rect: Rect, key: &str, label: &str, live: bool, ticked: bool) {
        let Some((min, max, unit)) = self.range(key) else {
            return;
        };
        let look = self.view.look;
        let enabled = !self.locked;
        let stored = effects::text(self.number(key), unit);
        let mut text = match &self.open.draft {
            Some((draft, text)) if draft == key => text.clone(),
            _ => stored,
        };
        let id = ui.scope_id().with(("value", key));
        let focused = ui.memory(|m| m.has_focus(id));
        ctl::field_bezel(ui.painter(), rect, Size::Small, focused, &look);
        if ticked {
            ui.painter()
                .rect_filled(rect.shrink(1.0), Size::Small.radius(), super::theme::TICKED);
        }
        let row = ui.fonts_mut(|f| f.row_height(&ctl::font(Size::Small)));
        let inner = Rect::from_min_size(
            pos2(rect.left() + 6.0, rect.center().y - row / 2.0),
            vec2(rect.width() - 12.0, row),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.spacing_mut().interact_size.y = row;
        let edit = egui::TextEdit::singleline(&mut text)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(ctl::font(Size::Small))
            .text_color(if ticked {
                egui::Color32::WHITE
            } else {
                ctl::ink(&look, enabled && live)
            })
            .margin(egui::Vec2::ZERO)
            .desired_width(inner.width())
            .align(Align2::RIGHT_TOP);
        let response = child
            .add_enabled_ui(enabled && live, |ui| ui.add_sized(inner.size(), edit))
            .inner
            .with_new_rect(rect);
        let enabled = enabled && live;
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::TextInput, enabled, label);
            info.current_text_value = Some(text.clone());
            info
        });
        super::typing::own_area(ui.ctx(), id, rect);
        if response.gained_focus() {
            super::cue_list::select_all(ui.ctx(), id);
        }
        if response.changed() {
            self.open.draft = Some((key.to_owned(), text.clone()));
        }
        if response.lost_focus() && self.open.draft.as_ref().is_some_and(|(d, _)| d == key) {
            commit(self.view, self.open);
        }
        if enabled && !response.has_focus() {
            self.scrub(ui, rect, id, key, (min, max, unit));
        }
    }

    /// A press on a box not typed in: a click types, a drag up or down moves the value.
    fn scrub(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        field: Id,
        key: &str,
        (min, max, unit): (f64, f64, Unit),
    ) {
        let over = ui.interact(rect, field.with("drag"), Sense::click_and_drag());
        let value = self.number(key);
        if over.clicked() {
            ui.memory_mut(|m| m.request_focus(field));
            super::cue_list::select_all(ui.ctx(), field);
        }
        if over.drag_started() {
            #[allow(clippy::cast_possible_truncation)]
            let start = effects::position(min, max, value) as f32;
            self.open.drag = Some(Drag {
                join: self.join(),
                start,
                handle: None,
                last: ui.input(|i| i.pointer.press_origin()),
            });
        }
        if let (true, Some(pointer), Some(origin)) = (
            over.dragged(),
            over.interact_pointer_pos(),
            ui.input(|i| i.pointer.press_origin()),
        ) && let Some(drag) = self.open.moved(pointer)
        {
            let at = f64::from(drag.start + (origin.y - pointer.y) / 220.0);
            let to = effects::value_at(min, max, unit, at);
            let value = [(key.to_owned(), ParamValue::Number(to))];
            self.change(&value, Some(drag.join));
        }
        if over.drag_stopped() {
            self.open.drag = None;
        }
        over.on_hover_text(words::VALUE_TIP);
    }

    fn equaliser(&mut self, ui: &mut Ui, body: Rect) {
        const COLUMN: f32 = 84.0;
        const BETWEEN: f32 = 6.0;
        let look = self.view.look;
        let font = ctl::font(Size::Small);
        // Below the graph: a tick row, three value rows and the output's row.
        let table = rows_height(5);
        let graph = Rect::from_min_max(
            body.min,
            pos2(
                body.right(),
                (body.bottom() - table - MARGIN).max(body.top() + 220.0),
            ),
        );
        self.handles(ui, graph);
        let top = graph.bottom() + MARGIN;
        let row_top = |row: usize| top + row as f32 * (ROW + ROW_GAP);
        let titles = [words::ROW_FREQ, words::ROW_GAIN, words::ROW_WIDTH];
        let title_width = titles
            .iter()
            .map(|t| {
                ui.fonts_mut(|f| {
                    f.layout_no_wrap((*t).to_owned(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                        .ceil()
                })
            })
            .fold(0.0, f32::max);
        let left = body.left() + title_width + BETWEEN;
        for (i, title) in titles.iter().enumerate() {
            ctl::crisp(ui).text(
                pos2(left - BETWEEN, row_top(i + 1) + ROW / 2.0).round(),
                Align2::RIGHT_CENTER,
                title,
                font.clone(),
                look.label,
            );
        }
        for (i, name) in effects::FILTERS.iter().enumerate() {
            let x = left + i as f32 * (COLUMN + BETWEEN);
            let on = effects::ticked(&self.effect, &format!("{name}.on"));
            let at = Rect::from_min_size(pos2(x, row_top(0)), vec2(COLUMN, ROW));
            let title = words::filter(name).0;
            self.switch(ui, at, &format!("{name}.on"), title);
            for (row, part) in ["freq", "gain", "q"].iter().enumerate() {
                let key = format!("{name}.{part}");
                let cell = Rect::from_min_size(
                    pos2(x, row_top(row + 1) + (ROW - BOX_HEIGHT) / 2.0),
                    vec2(63.0, BOX_HEIGHT),
                );
                if self.range(&key).is_some() {
                    let label = words::param(self.kind, &key);
                    self.filter_value(ui, cell, &key, &label, on);
                } else if *part == "gain" {
                    // A cut has no gain: its slope stands there.
                    let at = cell.with_max_x(x + COLUMN);
                    let slope = format!("{name}.slope");
                    self.choice(ui, at, &slope, self.number(&slope), true);
                }
            }
        }
        // The output's level.
        let row = Rect::from_min_size(pos2(body.left(), row_top(4)), vec2(body.width(), ROW));
        if let Some((min, max, unit)) = self.range("output") {
            let label = words::param(self.kind, "output");
            let text = |x: f32, words: &str, colour| {
                ctl::crisp(ui)
                    .text(
                        pos2(x, row.center().y).round(),
                        Align2::LEFT_CENTER,
                        words,
                        font.clone(),
                        colour,
                    )
                    .right()
            };
            let after = text(row.left(), &label, look.label) + 8.0;
            let after = text(after, &effects::text(min, unit), look.label_dim) + 8.0;
            let unit_left = row.right() - 14.0;
            let boxed = Rect::from_min_size(
                pos2(unit_left - 8.0 - 90.0, row.center().y - BOX_HEIGHT / 2.0),
                vec2(90.0, BOX_HEIGHT),
            );
            let most = effects::text(max, unit);
            let most_left = boxed.left() - 8.0 - 24.0;
            text(most_left, &most, look.label_dim);
            text(unit_left, words::unit(unit), look.label_dim);
            let slider = Rect::from_x_y_ranges(
                after..=(most_left - 8.0),
                (row.center().y - SLIDER_HEIGHT / 2.0)..=(row.center().y + SLIDER_HEIGHT / 2.0),
            );
            self.slider(ui, slider, "output", &label, (min, max, unit), true);
            self.value(ui, boxed, "output", &label, true, false);
        }
    }

    /// An equaliser column's box: faint while its filter is off, and still to be typed in.
    fn filter_value(&mut self, ui: &mut Ui, cell: Rect, key: &str, label: &str, on: bool) {
        self.value(ui, cell, key, label, true, false);
        if !on {
            let wash = self.view.look.window.gamma_multiply(0.55);
            ui.painter().rect_filled(cell.shrink(1.0), 4.0, wash);
        }
    }

    fn choice(&mut self, ui: &mut Ui, at: Rect, key: &str, now: f64, live: bool) {
        let Some(ParamRange::Choice { values, unit, .. }) = self
            .specs
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.range.clone())
        else {
            return;
        };
        let kind = self.kind;
        let said = |v: f64| {
            words::choice(kind, key, v).map_or_else(
                || format!("{} {}", effects::text(v, unit), words::unit(unit)),
                str::to_owned,
            )
        };
        let mut picked = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
        child.add_enabled_ui(live && !self.locked, |ui| {
            let shown = said(now);
            let width = Some(at.width());
            let (response, _) = ctl::popup(ui, &shown, width, Size::Small, false, |ui| {
                for &value in values.iter() {
                    if ctl::menu_choice(ui, value == now, said(value)).clicked() {
                        picked = Some(value);
                    }
                }
            });
            let enabled = ui.is_enabled();
            let name = words::param(kind, key);
            response.widget_info(|| {
                let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, &name);
                info.current_text_value = Some(shown.clone());
                info
            });
            if !live {
                response.on_disabled_hover_text(words::CHOICE_IS_TARGETS);
            }
        });
        if let Some(value) = picked {
            self.change(&[(key.to_owned(), ParamValue::Number(value))], None);
        }
    }

    /// The equaliser's curve, with a handle for each filter to drag.
    fn handles(&mut self, ui: &mut Ui, rect: Rect) {
        let enabled = !self.locked;
        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, ui.scope_id().with("equaliser"), sense);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Image, enabled, words::graph(EffectKind::Eq))
        });
        let down = enabled && response.is_pointer_button_down_on();
        if down
            && self.open.drag.is_none()
            && !self.open.let_go
            && let Some(at) = ui.input(|i| i.pointer.press_origin())
            && let Some(filter) = graphs::hit(rect, &self.effect, at)
        {
            let grip = at - graphs::handle(rect, &self.effect, filter);
            self.open.drag = Some(Drag {
                join: self.join(),
                start: 0.0,
                handle: Some((filter, grip)),
                last: Some(at),
            });
        }
        if let (true, Some(pointer)) = (down, response.interact_pointer_pos())
            && let Some(drag) = self.open.moved(pointer)
            && let Some((filter, grip)) = drag.handle
        {
            let at = pointer - grip;
            let mut values = Vec::new();
            if let Some((min, max, unit)) = self.range(&format!("{filter}.freq")) {
                let freq = effects::freq_at(f64::from((at.x - rect.left()) / rect.width()));
                let freq = effects::rounded(freq, unit).clamp(min, max);
                values.push((format!("{filter}.freq"), ParamValue::Number(freq)));
            }
            if let Some((min, max, unit)) = self.range(&format!("{filter}.gain")) {
                let db = effects::rounded(graphs::db_at(rect, at.y), unit).clamp(min, max);
                values.push((format!("{filter}.gain"), ParamValue::Number(db)));
            }
            values.push((format!("{filter}.on"), ParamValue::Switch(true)));
            self.change(&values, Some(drag.join));
        }
        let held = self.open.drag.as_ref().and_then(|d| d.handle);
        if held.is_some() && !down {
            self.open.drag = None;
        }
        graphs::equaliser(
            ui,
            rect,
            &self.effect,
            held.map(|(filter, _)| filter),
            self.locked,
        );
    }
}
