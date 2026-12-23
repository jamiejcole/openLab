// SPDX-License-Identifier: GPL-3.0-or-later

//! The controls of the picture effect chosen on the Video FX tab, as the macOS app's: its name
//! and Reset over a scrolling row for each setting. A colour's three numbers are one swatch. In a
//! Fade each number has a tick of its own instead, the colour's too, and a choice is the
//! target's, read only.

use eframe::egui::{self, Color32, Context, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use openlab_core::{
    CueId, Effect, EffectEdit, EffectId, Medium, ParamRange, ParamSpec, ParamValue,
};

use super::{
    BOX_HEIGHT, BOX_WIDTH, Editor, Open, ROW, ROW_GAP, SLIDER_HEIGHT, State, change, commit,
    specs_of,
};
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Button, Size, Tick};
use crate::ui::inspector::{effects as list, well};
use crate::ui::theme;
use crate::ui::window::View;
use crate::{cues, effects};

/// The width a setting's name has where there is room; all shrink together where there is not.
const NAME: f32 = 110.0;
const BETWEEN: f32 = 6.0;
const LEAST_SLIDER: f32 = 36.0;
/// A row's shortest name, slider and box.
const LEAST_ROW: f32 = 20.0 + LEAST_SLIDER + BOX_WIDTH + 2.0 * BETWEEN + 6.0;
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

/// After the inspector is drawn: the controls of a tab no longer shown let go of what they hold,
/// and what is typed there is taken.
pub fn settle(ctx: &Context, view: &mut View<'_>) {
    let pass = ctx.cumulative_pass_nr();
    let gone = (view.win.effect_windows.panel).take_if(|open| open.pass != pass);
    if let Some(mut open) = gone {
        commit(view, &mut open);
    }
}

/// Draws the controls of `effect` of `cue` in `area`; `target` is the target's own in a Fade.
pub fn show(
    ui: &mut Ui,
    view: &mut View<'_>,
    area: Rect,
    cue: CueId,
    now: &effects::FadeEffect,
    fade: Option<Option<&Effect>>,
) {
    let id = now.entry.id;
    let held = view.win.effect_windows.panel.take();
    let mut open = match held {
        Some(open) if open.cue == cue && open.effect == id && open.kind == now.entry.kind() => open,
        other => {
            // What is typed is the effect's it was typed for.
            if let Some(mut other) = other {
                commit(view, &mut other);
            }
            let mut open = Open::new(cue, id, Medium::Picture, 0);
            open.kind = now.entry.kind();
            // A press that is still down began elsewhere.
            open.let_go = ui.input(|i| i.pointer.any_down());
            open
        }
    };
    open.pass = ui.ctx().cumulative_pass_nr();
    let locked = view.doc.show_mode();
    if locked {
        open.draft = None;
        open.drag = None;
    }
    let down = ui.input(|i| i.pointer.any_down());
    open.let_go = down && (locked || open.let_go);
    let Some(kind) = now.entry.kind() else {
        let look = view.look;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let text = egui::RichText::new(words::NO_CONTROLS)
            .font(ctl::font(Size::Small))
            .color(look.label_dim);
        child.add(egui::Label::new(text).wrap());
        view.win.effect_windows.panel = Some(open);
        return;
    };
    let specs = specs_of(view, cue, kind, Medium::Picture);
    let ui = &mut ctl::keyed(ui, id.0);
    header(ui, view, area, (cue, now, &specs), fade.is_some(), locked);
    let mut editor = Editor {
        view,
        open: &mut open,
        kind,
        effect: now.entry.clone(),
        specs,
        locked,
    };
    let below = area.with_min_y(area.top() + HEADER + BETWEEN);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(below));
    child.set_clip_rect(below.intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .id_salt("effect-controls")
        .auto_shrink(false)
        .show(&mut child, |ui| editor.settings(ui, now, fade));
    view.win.effect_windows.panel = Some(open);
}

/// The effect's name and Reset.
fn header(
    ui: &mut Ui,
    view: &mut View<'_>,
    area: Rect,
    (cue, now, specs): (CueId, &effects::FadeEffect, &[ParamSpec]),
    fade: bool,
    locked: bool,
) {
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
    let mut job = egui::text::LayoutJob::simple_singleline(
        effects::title(&now.entry),
        theme::bold(11.0),
        look.label,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(title.width().max(0.0));
    let galley = ctl::crisp(ui).layout_job(job);
    let at = pos2(title.left(), title.center().y - galley.size().y / 2.0).round();
    ctl::crisp(ui).galley(at, galley, look.label);
    if reset.clicked() {
        // A Fade's choices are its target's, and its ticks stay.
        let values: Vec<_> = (specs.iter())
            .filter(|s| !fade || matches!(s.range, ParamRange::Number { .. }))
            .map(|s| (s.key.to_string(), s.default_value()))
            .collect();
        change(view, (cue, now.entry.id, Medium::Picture), &values, None);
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
                    let at =
                        Rect::from_min_max(pos2(columns.after_name(), row.top() + 1.0), row.max);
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
            pos2(columns.right - BOX_WIDTH, middle - BOX_HEIGHT / 2.0),
            vec2(BOX_WIDTH, BOX_HEIGHT),
        );
        let slider = Rect::from_x_y_ranges(
            columns.after_name()..=(boxed.left() - BETWEEN),
            (middle - SLIDER_HEIGHT / 2.0)..=(middle + SLIDER_HEIGHT / 2.0),
        );
        self.slider(ui, slider, &spec.key, label, limits, true);
        let flag = (fade
            .then(|| effects::out_of_range(&self.effect, spec))
            .flatten())
        .map(|used| words::uses(&effects::text(used, limits.2)));
        self.value(ui, boxed, &spec.key, label, true, flag.as_deref());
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
        if clicked {
            set_tick(self.view, self.open.cue, now, key, !on);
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
        let join = format!("effect-colour:{}:{}", self.open.cue.0, self.open.effect.0);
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
    let edit = |edit| list::edit(cue, Medium::Picture, edit);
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
