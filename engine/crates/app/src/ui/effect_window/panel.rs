// SPDX-License-Identifier: GPL-3.0-or-later

//! The controls of the Video FX tabs, as the macOS app's: of the picture effect chosen on a cue,
//! its name and Reset over a scrolling row for each setting, a colour's three numbers one swatch;
//! of a Fade, every effect it can move under its name, each number with a tick of its own, the
//! colour's too, and a choice the target's, read only.

use eframe::egui::{self, Color32, Context, Rect, ScrollArea, Sense, Ui, ViewportId, pos2, vec2};
use openlab_core::{
    CueId, Effect, EffectEdit, EffectId, Medium, ParamRange, ParamSpec, ParamValue,
};

use super::{
    BOX_HEIGHT, BOX_WIDTH, Editor, Open, ROW, ROW_GAP, SLIDER_HEIGHT, State, change, commit,
    specs_of,
};
use crate::cues;
use crate::effects::{self, Holder};
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Button, Size, Tick};
use crate::ui::inspector::{effects as list, well};
use crate::ui::theme;
use crate::ui::window::View;

/// The width a setting's name has where there is room; all shrink together where there is not.
const NAME: f32 = 110.0;
const BETWEEN: f32 = 6.0;
const LEAST_SLIDER: f32 = 36.0;
/// A row's shortest name, slider and box.
const LEAST_ROW: f32 = 20.0 + LEAST_SLIDER + BOX_WIDTH + 2.0 * BETWEEN + 6.0;
/// Over the first row and under the last in the outline.
const INSET: f32 = 5.0;
/// Between two effects of a Fade.
const SECTION: f32 = 8.0;
/// The widest a choice's menu is.
const CHOICE: f32 = 180.0;
const HEADER: f32 = 21.0;
const SWATCH: &str = "colour";

impl State {
    /// The effect whose controls `cue` shows, of those it has now: the one chosen, wherever it
    /// was moved to, or when that went the one in its place.
    pub fn keep_choice(&mut self, cue: CueId, now: &[EffectId]) -> Option<EffectId> {
        let was = self.chosen.get(&cue).copied();
        let place = was
            .and_then(|(id, _)| now.iter().position(|e| *e == id))
            .unwrap_or_else(|| was.map_or(0, |(_, i)| i).min(now.len().saturating_sub(1)));
        let id = now.get(place).copied();
        match id {
            Some(id) => self.chosen.insert(cue, (id, place)),
            None => self.chosen.remove(&cue),
        };
        id
    }

    pub fn choose(&mut self, cue: CueId, effect: EffectId, place: usize) {
        self.chosen.insert(cue, (effect, place));
    }
}

/// The effects of a cue's picture.
fn holder(cue: CueId) -> Holder {
    Holder::Cue(cue, Medium::Picture)
}

/// The app's pass: the inspector popped out is drawn inside its workspace window's, and each window
/// counts passes of its own.
fn pass_of(ctx: &Context) -> u64 {
    ctx.cumulative_pass_nr_for(ViewportId::ROOT)
}

/// After the inspector is drawn: the controls of a tab no longer shown let go of what they hold,
/// and what is typed there is taken.
pub fn settle(ctx: &Context, view: &mut View<'_>) {
    let pass = pass_of(ctx);
    let held = std::mem::take(&mut view.win.effect_windows.panel);
    let (shown, gone) = held.into_iter().partition(|open| open.pass == pass);
    view.win.effect_windows.panel = shown;
    for mut open in gone {
        commit(view, &mut open);
    }
}

/// What the controls of the effect `now` of `cue` hold: a drag, a value being typed.
fn held(ui: &Ui, view: &mut View<'_>, cue: CueId, now: &Effect, locked: bool) -> Open {
    let (id, kind) = (now.id, now.kind());
    let panel = &mut view.win.effect_windows.panel;
    let at = (panel.iter()).position(|o| (o.of, o.effect, o.kind) == (holder(cue), id, kind));
    let mut open = at.map_or_else(
        || {
            let mut open = Open::new(holder(cue), id, 0);
            open.kind = kind;
            // A press that is still down began elsewhere.
            open.let_go = ui.input(|i| i.pointer.any_down());
            open
        },
        |i| panel.swap_remove(i),
    );
    open.pass = pass_of(ui.ctx());
    if locked {
        open.draft = None;
        open.drag = None;
    }
    let down = ui.input(|i| i.pointer.any_down());
    open.let_go = down && (locked || open.let_go);
    open
}

/// The settings of the effect `now` of `cue`, a row each, in a column of `ui`. `fade`: it is a
/// Fade's, beside the target's own where the target has it.
fn rows(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: CueId,
    now: &effects::FadeEffect,
    fade: Option<Option<&Effect>>,
) {
    let locked = view.doc.edit_locked();
    let mut open = held(ui, view, cue, &now.entry, locked);
    if let Some(kind) = now.entry.kind() {
        let specs = specs_of(view, holder(cue), kind);
        // Known by the effect's id, not by how many were drawn before it.
        let known = ui.scope_id().with(("effect", now.entry.id.0));
        let room = ui.available_rect_before_wrap();
        let mut inner = ui.new_child(egui::UiBuilder::new().scope_id(known).max_rect(room));
        Editor {
            view,
            open: &mut open,
            kind,
            effect: now.entry.clone(),
            specs,
            locked,
        }
        .settings(&mut inner, now, fade);
        ui.advance_cursor_after_rect(inner.min_rect());
    }
    view.win.effect_windows.panel.push(open);
}

/// The outlined part of `area` whose rows scroll; `of`: whose they are, as each keeps its place.
fn framed(
    ui: &mut Ui,
    view: &mut View<'_>,
    area: Rect,
    of: (CueId, Option<EffectId>),
    add: impl FnOnce(&mut Ui, &mut View<'_>),
) {
    list::outline(ui, area, view.look.line);
    let inside = area.shrink2(vec2(10.0, 1.0)).with_max_x(area.right() - 1.0);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inside));
    child.set_clip_rect(area.shrink(1.0).intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .id_salt(("effect-controls", of))
        .auto_shrink(false)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            ui.add_space(INSET);
            add(ui, view);
            ui.add_space(INSET);
        });
}

/// Draws the controls of the effect chosen on `cue` in `area`: its name and Reset over them.
pub fn show(ui: &mut Ui, view: &mut View<'_>, area: Rect, cue: CueId, now: &effects::FadeEffect) {
    let Some(kind) = now.entry.kind() else {
        rows(ui, view, cue, now, None);
        let look = view.look;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let text = egui::RichText::new(words::NO_CONTROLS)
            .font(ctl::font(Size::Small))
            .color(look.label_dim);
        child.add(egui::Label::new(text).wrap());
        return;
    };
    let specs = specs_of(view, holder(cue), kind);
    header(ui, view, area, (cue, now, &specs));
    let below = area.with_min_y(area.top() + HEADER + BETWEEN);
    let of = (cue, Some(now.entry.id));
    framed(ui, view, below, of, |ui, view| {
        rows(ui, view, cue, now, None);
    });
}

/// Draws every effect a Fade can move in `area`, one under the other in the target's order, so
/// that all it changes is seen at once: each its name, what is wrong with it, and its settings.
/// The effect to be taken off the Fade, one its target lacks.
pub fn show_fade(
    ui: &mut Ui,
    view: &mut View<'_>,
    area: Rect,
    cue: CueId,
    entries: &[effects::FadeEffect],
    target: &[Effect],
) -> Option<EffectId> {
    if entries.is_empty() {
        let said = ui.interact(area, ui.scope_id().with("no effects"), Sense::hover());
        let look = view.look;
        list::outline(ui, area, look.line);
        list::say_empty(ui, area, &said, words::NO_PICTURES_TO_FADE, look.label_dim);
        return None;
    }
    let mut taken = None;
    framed(ui, view, area, (cue, None), |ui, view| {
        for (i, now) in entries.iter().enumerate() {
            if i > 0 {
                ui.add_space(SECTION);
            }
            if heading(ui, view, now) {
                taken = Some(now.entry.id);
            }
            let of = (target.iter()).find(|t| t.id == now.entry.id && t.kind() == now.entry.kind());
            rows(ui, view, cue, now, Some(of));
        }
    });
    taken
}

/// What is wrong with an effect of a Fade; a number out of range is told under it.
fn trouble(now: &effects::FadeEffect) -> Option<&'static str> {
    if !now.on_target {
        return Some(words::GONE);
    }
    if now.entry.kind().is_none() {
        return Some(words::MISSING);
    }
    (!now.entry.on && now.entry.ticked().next().is_some()).then_some(words::SWITCHED_OFF)
}

/// The name of an effect of a Fade over its settings. True: it is to be taken off the Fade.
fn heading(ui: &mut Ui, view: &View<'_>, now: &effects::FadeEffect) -> bool {
    let look = view.look;
    let (line, said) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER), Sense::hover());
    let title = effects::title(&now.entry);
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, &title));
    let side = 16.0;
    let mut end = line.right() - 6.0;
    let mut taken = false;
    if !now.on_target {
        let at = Rect::from_center_size(pos2(end - side / 2.0, line.center().y), vec2(side, side));
        end = at.left() - 8.0;
        taken = ctl::keyed(ui, now.entry.id.0)
            .add_enabled_ui(!view.doc.edit_locked(), |ui| {
                let button = Button::icon("field-clear", words::REMOVE)
                    .size(Size::Small)
                    .bezel(ctl::Bezel::Borderless)
                    .width(side)
                    .height(side)
                    .tint(look.label_dim);
                let response = ui.put(at, |ui: &mut Ui| button.show(ui));
                let enabled = ui.is_enabled();
                response.widget_info(|| {
                    let name = words::row_remove(&title);
                    egui::WidgetInfo::labeled(egui::Role::Button, enabled, name)
                });
                response.on_hover_text(words::REMOVE).clicked()
            })
            .inner;
    }
    let mut room = (end - line.left()).max(0.0);
    let trouble = trouble(now).map(|t| ctl::truncated(ui, t, Size::Small, room, look.caution));
    if let Some(words) = &trouble {
        room = (room - words.size().x - 8.0).max(0.0);
    }
    let name = bold(ui, &title, room, look.label);
    let top = |g: &egui::Galley| line.center().y - g.size().y / 2.0;
    let (at, cut) = (pos2(line.left(), top(&name)).round(), name.elided);
    let after = at.x + name.size().x + 8.0;
    ctl::crisp(ui).galley(at, name, look.label);
    if let Some(words) = trouble {
        let at = pos2(after, top(&words)).round();
        ctl::crisp(ui).galley(at, words, look.caution);
    }
    if cut {
        said.on_hover_text(&title);
    }
    taken
}

fn bold(ui: &Ui, text: &str, room: f32, ink: Color32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), theme::bold(11.0), ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(0.0));
    ctl::crisp(ui).layout_job(job)
}

/// The effect's name and Reset.
fn header(
    ui: &mut Ui,
    view: &mut View<'_>,
    area: Rect,
    (cue, now, specs): (CueId, &effects::FadeEffect, &[ParamSpec]),
) {
    let locked = view.doc.edit_locked();
    let line = Rect::from_min_size(area.min, vec2(area.width(), HEADER));
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(line)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let reset = right
        .add_enabled_ui(!locked, |ui| {
            let response = Button::new(words::RESET).size(Size::Small).show(ui);
            let (enabled, title) = (ui.is_enabled(), effects::title(&now.entry));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled, words::reset(&title))
            });
            response
        })
        .inner
        .on_hover_text(words::RESET_TIP);
    let title = Rect::from_min_max(line.min, pos2(reset.rect.left() - 8.0, line.bottom()));
    let look = view.look;
    let galley = bold(ui, &effects::title(&now.entry), title.width(), look.label);
    let at = pos2(title.left(), title.center().y - galley.size().y / 2.0).round();
    ctl::crisp(ui).galley(at, galley, look.label);
    if reset.clicked() {
        let values: Vec<_> = (specs.iter())
            .map(|s| (s.key.to_string(), s.default_value()))
            .collect();
        change(view, holder(cue), now.entry.id, &values, None);
    }
}

/// Where the parts of a row stand.
#[derive(Clone, Copy)]
struct Columns {
    left: f32,
    name: f32,
    right: f32,
}

impl Columns {
    fn of(content: Rect) -> Self {
        let width = content.width();
        let name = NAME.min(width - LEAST_SLIDER - BOX_WIDTH - 2.0 * BETWEEN);
        Self {
            left: content.left(),
            name: name.max(20.0),
            right: content.right(),
        }
    }
    fn after_name(self) -> f32 {
        self.left + self.name + BETWEEN
    }
}

impl Editor<'_, '_> {
    fn settings(&mut self, ui: &mut Ui, now: &effects::FadeEffect, fade: Option<Option<&Effect>>) {
        // A window of its own can be made smaller than a row.
        if ui.available_width() < LEAST_ROW {
            return;
        }
        ui.spacing_mut().item_spacing.y = ROW_GAP;
        let specs = self.specs.clone();
        let swatch: Vec<&ParamSpec> = (specs.iter())
            .filter(|s| fade.is_none() && s.group.as_deref() == Some(SWATCH))
            .collect();
        let mut drawn = false;
        for spec in &specs {
            let coloured = swatch.iter().any(|s| s.key == spec.key);
            if coloured && std::mem::replace(&mut drawn, true) {
                continue;
            }
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            let row = row.with_max_x(row.right() - 6.0).translate(vec2(0.0, 1.0));
            let columns = Columns::of(row);
            if coloured {
                self.colour(ui, row, columns, &swatch);
                continue;
            }
            let label = words::param(self.kind, &spec.key);
            match &spec.range {
                ParamRange::Number { .. } => {
                    self.number_row(ui, row, columns, (spec, &label), now, fade.is_some());
                }
                ParamRange::Choice { .. } => {
                    self.name(ui, row, columns, &label);
                    // A Fade leaves its target's choices alone.
                    let of = fade.flatten().unwrap_or(&self.effect);
                    let value = effects::number(of, &spec.key);
                    let wide = columns.after_name() + CHOICE;
                    let at =
                        Rect::from_min_max(pos2(columns.after_name(), row.top() + 1.0), row.max)
                            .with_max_x(row.right().min(wide));
                    self.choice(ui, at, &spec.key, value, fade.is_none());
                }
                ParamRange::Switch { .. } => {
                    let at = row.with_min_x(columns.after_name());
                    self.switch(ui, at, &spec.key, &label);
                }
            }
        }
    }

    /// A setting's name, cut where there is no room for it.
    fn name(&self, ui: &Ui, row: Rect, columns: Columns, words: &str) {
        self.name_from(ui, row, columns, 0.0, words);
    }

    fn name_from(&self, ui: &Ui, row: Rect, columns: Columns, indent: f32, words: &str) {
        let look = self.view.look;
        let ink = ctl::ink(&look, !self.locked);
        let galley = ctl::truncated(ui, words, Size::Small, columns.name - indent, ink);
        let at = pos2(
            columns.left + indent,
            row.center().y - galley.size().y / 2.0,
        );
        let cut = galley.elided;
        ctl::crisp(ui).galley(at.round(), galley, ink);
        if cut {
            let over = row.with_max_x(columns.left + columns.name);
            ui.interact(over, ui.scope_id().with(("name", words)), Sense::hover())
                .on_hover_text(words);
        }
    }

    fn number_row(
        &mut self,
        ui: &mut Ui,
        row: Rect,
        columns: Columns,
        (spec, label): (&ParamSpec, &str),
        now: &effects::FadeEffect,
        fade: bool,
    ) {
        let Some(limits) = effects::limits(&spec.range) else {
            return;
        };
        let unit = words::unit(limits.2);
        let title = if unit.is_empty() {
            label.to_owned()
        } else {
            format!("{label} ({unit})")
        };
        let mut indent = 0.0;
        if fade {
            indent = Size::Small.mark() + 5.0;
            self.tick(ui, row, columns, (&spec.key, label), now);
        }
        self.name_from(ui, row, columns, indent, &title);
        let middle = row.center().y;
        let boxed = Rect::from_min_size(
            pos2(columns.after_name(), middle - BOX_HEIGHT / 2.0),
            vec2(BOX_WIDTH, BOX_HEIGHT),
        );
        let slider = Rect::from_x_y_ranges(
            (boxed.right() + BETWEEN)..=columns.right,
            (middle - SLIDER_HEIGHT / 2.0)..=(middle + SLIDER_HEIGHT / 2.0),
        );
        self.slider(ui, slider, &spec.key, label, limits, true);
        let flag = (fade
            .then(|| effects::out_of_range(&self.effect, spec))
            .flatten())
        .map(|used| words::uses(&effects::text(used, limits.2)));
        let ticked = fade && now.entry.ticked().any(|key| key == spec.key);
        self.value(ui, boxed, &spec.key, label, true, ticked);
        if let Some(flag) = flag {
            let look = self.view.look;
            let text = egui::RichText::new(flag)
                .font(ctl::font(Size::Small))
                .color(look.caution);
            ui.add(egui::Label::new(text).wrap());
        }
    }

    /// Whether the Fade moves the number `key`.
    fn tick(
        &mut self,
        ui: &mut Ui,
        row: Rect,
        columns: Columns,
        (key, label): (&str, &str),
        now: &effects::FadeEffect,
    ) {
        let on = now.entry.ticked().any(|k| k == key);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row.with_max_x(columns.left + columns.name))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let clicked = child
            .add_enabled_ui(!self.locked, |ui| {
                let mark = if on { Tick::On } else { Tick::Off };
                let response = ctl::check(ui, mark, "", Size::Small);
                let enabled = ui.is_enabled();
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::CheckBox,
                        enabled,
                        on,
                        words::fades(label),
                    )
                });
                response.clicked()
            })
            .inner;
        if clicked && let Some(cue) = self.open.of.cue() {
            set_tick(self.view, cue, now, key, !on);
        }
    }

    fn colour(&mut self, ui: &mut Ui, row: Rect, columns: Columns, parts: &[&ParamSpec]) {
        self.name(ui, row, columns, words::COLOUR);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut now = [0_u8; 3];
        for (slot, spec) in now.iter_mut().zip(parts) {
            *slot = channel(self.number(&spec.key));
        }
        let [r, g, b] = now;
        // A tint has its own colour while it is sepia.
        let live = effects::number(&self.effect, "mode") != 0.0;
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row.with_min_x(columns.after_name()))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let picked = child
            .add_enabled_ui(live && !self.locked, |ui| {
                well(ui, Color32::from_rgb(r, g, b), words::COLOUR)
            })
            .inner;
        let Some(picked) = picked.filter(|_| live && !self.locked) else {
            return;
        };
        // Only what was changed: the others keep what they have, finer than the picker's.
        let values: Vec<_> = (parts.iter().zip(now))
            .zip([picked.r(), picked.g(), picked.b()])
            .filter(|((_, was), to)| was != to)
            .map(|((spec, _), to)| {
                let value = (f64::from(to) / 255.0 * 1000.0).round() / 1000.0;
                (spec.key.to_string(), ParamValue::Number(value))
            })
            .collect();
        // As a Text cue's colours: the steps of the picker are one undo step.
        let cue = self
            .open
            .of
            .cue()
            .map_or_else(String::new, |c| c.0.to_string());
        let join = format!("effect-colour:{cue}:{}", self.open.effect.0);
        self.change(&values, Some(join));
    }
}

/// Ticks or clears one number of the Fade `cue`. A tick also switches on an entry that is off,
/// which would move nothing, and adds the one the Fade lacks.
fn set_tick(view: &mut View<'_>, cue: CueId, now: &effects::FadeEffect, key: &str, on: bool) {
    let Some(cue) = view.doc.store.cue(cue) else {
        return;
    };
    let id = now.entry.id;
    let edit = |edit| holder(cue.id).edit(edit);
    let command = if now.stored {
        let mut edits = Vec::new();
        if on && !now.entry.on {
            edits.push(edit(EffectEdit::SetOn { id, value: true }));
        }
        edits.push(edit(EffectEdit::SetFade {
            id,
            param: key.to_owned(),
            value: on,
        }));
        cues::all(edits)
    } else {
        let index = list::current(view, cue, Medium::Picture).len();
        let effect = effects::with_tick(&now.entry, key, on);
        Some(edit(EffectEdit::Add { index, effect }))
    };
    if let Some(command) = command {
        view.edit(command);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::client::Doc;
    use crate::ui::inspector::{self, Tab};
    use crate::ui::tool_window::tests::{doc_of, drawn_apart, key};
    use crate::ui::tool_window::{Tool, Which, viewport};
    use crate::ui::window::{Do, Window};
    use egui::{Event, Key, Modifiers, Pos2};
    use openlab_core::protocol::{ServerMessage, Upsert};
    use openlab_core::{Command, CueProperty, EffectCatalogue, EffectKind};

    /// A workspace whose one cue is a Text cue with the colour effect.
    fn coloured() -> Doc {
        let mut doc = doc_of("text");
        doc.store.effects = Some(EffectCatalogue::new());
        let list = &doc.store.workspace().cue_lists[0];
        let (list, mut cue) = (list.id, list.cues[0].clone());
        let effect = Effect::new(EffectId(uuid::Uuid::from_u128(9)), EffectKind::Colour);
        *effects::list_mut(&mut cue.kind, Medium::Picture).unwrap() = vec![effect].into();
        doc.store.apply(ServerMessage::ModelChanged {
            revision: 2,
            upserts: vec![Upsert::Cue {
                list,
                parent: None,
                index: 0,
                cue: Box::new(cue),
            }],
            deletes: Vec::new(),
        });
        doc
    }

    /// The Video FX tab in the inspector's own window, popped out after its workspace window has
    /// drawn a few passes, so that the two count theirs apart, and then `events`: what was asked
    /// for by each pass, and the places in that window of what takes drags.
    fn popped(events: Vec<Vec<Event>>) -> (Vec<Do>, Vec<usize>, Vec<Rect>) {
        let doc = coloured();
        let cue = doc.store.workspace().cue_lists[0].cues[0].id;
        let mut frames = vec![Vec::new(); 6];
        frames.extend(events);
        let (mut pass, mut asked, mut places) = (0, Vec::new(), Vec::new());
        let set = |w: &mut Window| {
            w.layout.inspector = true;
            w.selection.set(cue);
            w.inspector.open_for("text", Tab::VideoFx);
        };
        let (out, _) = drawn_apart(&doc, frames, set, |ui, view| {
            view.win.inspector.popped = pass >= 3;
            pass += 1;
            inspector::window(ui.ctx(), view);
            super::super::windows(ui.ctx(), view);
            asked.push(view.out.len());
            let window = viewport(view.win.key.0, Which::of(Tool::Inspector));
            places = ui.ctx().viewport_for(window, |v| {
                let all = v.prev_pass.widgets.layers().flat_map(|(_, w)| w);
                all.filter(|w| w.sense.senses_drag())
                    .map(|w| w.rect)
                    .collect()
            });
        });
        (out, asked, places)
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    /// The number each edit sets, with the setting's name.
    fn set_to(out: &[Do]) -> Vec<(String, f64)> {
        let sets = |d: &Do| match d {
            Do::Edit(
                Command::SetCueProperty {
                    property:
                        CueProperty::EditEffects {
                            edit:
                                EffectEdit::SetParam {
                                    param,
                                    value: ParamValue::Number(value),
                                    ..
                                },
                            ..
                        },
                    ..
                },
                _,
            ) => Some((param.to_string(), *value)),
            _ => None,
        };
        out.iter().filter_map(sets).collect()
    }

    /// A slider dragged in the inspector's own window sends each step of the drag as it is made,
    /// as one undo step.
    #[test]
    fn a_slider_dragged_in_the_inspectors_own_window_sends_every_step() {
        let (_, _, places) = popped(Vec::new());
        let slider = places
            .iter()
            .find(|r| r.height() == SLIDER_HEIGHT && r.width() > 36.0)
            .expect("the first slider, brightness");
        let at = |step: u8| slider.center() + vec2(slider.width() / 20.0 * f32::from(step), 0.0);
        let mut events = vec![vec![Event::PointerMoved(at(0))], vec![button(at(0), true)]];
        events.extend((1..=7).map(|step| vec![Event::PointerMoved(at(step))]));
        events.push(vec![button(at(7), false)]);
        events.push(Vec::new());
        let (out, ..) = popped(events);
        let sent = set_to(&out);
        assert_eq!(sent.len(), 7, "{sent:?}");
        assert!(sent.iter().all(|(key, _)| key == "brightness"), "{sent:?}");
        assert!(sent.windows(2).all(|w| w[0].1 < w[1].1), "{sent:?}");
        let joins: Vec<_> = (out.iter())
            .filter_map(|d| match d {
                Do::Edit(_, join) => join.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(joins.len(), 7);
        assert!(joins.windows(2).all(|w| w[0] == w[1]), "one undo step");
    }

    /// A value typed in the inspector's own window is sent once, whole, at Return.
    #[test]
    fn a_value_typed_in_the_inspectors_own_window_is_sent_once_at_return() {
        let (_, _, places) = popped(Vec::new());
        let boxed = |r: &&Rect| (r.width(), r.height()) == (BOX_WIDTH, BOX_HEIGHT);
        let mut boxes: Vec<_> = places.iter().filter(boxed).collect();
        boxes.sort_by(|a, b| a.top().total_cmp(&b.top()));
        let contrast = boxes.get(1).expect("the second box").center();
        let mut events = vec![
            vec![Event::PointerMoved(contrast)],
            vec![button(contrast, true)],
            vec![button(contrast, false)],
            Vec::new(),
        ];
        events.extend(["2", ".", "7"].map(|t| vec![Event::Text(t.to_owned())]));
        let typed = 6 + events.len();
        events.push(vec![key(Key::Enter, Modifiers::NONE)]);
        events.push(Vec::new());
        let (out, asked, _) = popped(events);
        assert_eq!(asked[typed - 1], 0, "nothing while it is typed");
        assert_eq!(set_to(&out), [("contrast".to_owned(), 2.7)]);
    }
}
