// SPDX-License-Identifier: GPL-3.0-or-later

//! The Video FX tab (VID-10) of a Video or Text cue and of a Fade, as the macOS app's: built as
//! the Audio FX tab is, with the chosen effect's controls beside the list in place of a window. A
//! cue's column has its blend mode and the menu that adds an effect; a Fade's has the button that
//! takes the target's values, and its foot.

use eframe::egui::{Rect, Role, ScrollArea, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use openlab_core::{BlendMode, Cue, CueKind, CueProperty, Effect, EffectId, Medium};

use super::effects::{self as list, Act, Area, Row};
use super::{Chosen, fade_rate, levels};
use crate::store::Store;
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Button, Size};
use crate::ui::effect_window::panel;
use crate::ui::window::View;
use crate::{cues, effects};

const BETWEEN: f32 = 12.0;
/// The least the list and the controls are drawn at.
const LEAST_LIST: f32 = 110.0;
const LEAST_CONTROLS: f32 = 150.0;

/// The blend modes in menu order, those that do the same sort of thing together.
const BLENDS: [&[BlendMode]; 6] = [
    &[BlendMode::Normal],
    &[
        BlendMode::Darken,
        BlendMode::Multiply,
        BlendMode::ColorBurn,
        BlendMode::LinearBurn,
    ],
    &[
        BlendMode::Lighten,
        BlendMode::Screen,
        BlendMode::ColorDodge,
        BlendMode::Add,
    ],
    &[
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::HardLight,
        BlendMode::VividLight,
        BlendMode::LinearLight,
        BlendMode::PinLight,
        BlendMode::HardMix,
    ],
    &[
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Subtract,
        BlendMode::Divide,
    ],
    &[
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ],
];

/// Whether a Fade shows the tab: it aims at a Video or Text cue, or at none yet.
pub fn shown(store: &Store, cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Fade { .. })
        && cue.kind.target_type().is_cue()
        && fade_rate::target(store, cue).is_none_or(|t| t.kind.picture_look().is_some())
}

/// The effects of the picture a Fade aims at, with the edits not answered yet.
fn target_effects(view: &View<'_>, cue: &Cue) -> Vec<Effect> {
    fade_rate::target(&view.doc.store, cue)
        .map_or_else(Vec::new, |t| list::current(view, t, Medium::Picture))
}

/// What the tab lists: a cue's own effects, or a Fade's beside its target's, with the edits not
/// answered yet.
pub fn entries(view: &View<'_>, cue: &Cue) -> Vec<effects::FadeEffect> {
    let own = list::current(view, cue, Medium::Picture);
    if matches!(cue.kind, CueKind::Fade { .. }) {
        let target = target_effects(view, cue);
        return effects::fade_pictures(&own, &target, effects::is_relative(cue));
    }
    own.into_iter()
        .map(|entry| effects::FadeEffect {
            entry,
            stored: true,
            on_target: true,
        })
        .collect()
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let fade = matches!(cue.kind, CueKind::Fade { .. });
    let whole = ui.available_rect_before_wrap();
    let side = whole.with_max_x(whole.left() + levels::SIDE);
    let room = (whole.width() - levels::SIDE - 2.0 * BETWEEN).max(0.0);
    let controls_width = (room / 1.6)
        .max(LEAST_CONTROLS)
        .min((room - LEAST_LIST).max(0.0));
    let controls = whole.with_min_x((whole.right() - controls_width).round());
    let rows = Rect::from_min_max(
        pos2(side.right() + BETWEEN, whole.top()),
        pos2(controls.left() - BETWEEN, whole.bottom()),
    );
    let mut column = ui.new_child(UiBuilder::new().max_rect(side));
    column.set_clip_rect(side.expand(3.0).intersect(ui.clip_rect()));
    column.spacing_mut().item_spacing.y = 10.0;
    if fade {
        fade_column(&mut column, view, chosen);
    } else {
        cue_column(&mut column, view, cue);
    }
    // Drawn with what the column did.
    let entries = entries(view, cue);
    let ids: Vec<EffectId> = entries.iter().map(|e| e.entry.id).collect();
    let now = view.win.effect_windows.keep_choice(cue.id, &ids);
    let mut list_ui = ui.new_child(UiBuilder::new().max_rect(rows));
    let act = list_rows(
        &mut list_ui,
        view,
        cue,
        &entries,
        (now, fade),
        rows.height(),
    );
    match act {
        Some(Act::Choose(id)) => {
            let place = ids.iter().position(|e| *e == id).unwrap_or(0);
            view.win.effect_windows.choose(cue.id, id, place);
            ui.ctx().request_repaint();
        }
        Some(act) => list::own_edit(view, cue, Medium::Picture, act),
        None => {}
    }
    let now = view.win.effect_windows.keep_choice(cue.id, &ids);
    if let Some(entry) = entries.iter().find(|e| Some(e.entry.id) == now) {
        let target = target_effects(view, cue);
        let of = (target.iter()).find(|t| t.id == entry.entry.id && t.kind() == entry.entry.kind());
        panel::show(ui, view, controls, cue.id, entry, fade.then_some(of));
    }
    ui.advance_cursor_after_rect(whole);
}

/// The blend mode and the add menu, and what the order means where there is room to say it.
fn cue_column(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let locked = view.doc.show_mode();
    ui.add_enabled_ui(!locked, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let look = view.look;
            let font = ctl::font(Size::Small);
            let label = ctl::label(ui, words::BLEND, font, ctl::ink(&look, !locked), None);
            let width = levels::SIDE - label.rect.width() - 6.0;
            blend_menu(ui, view, cue, width);
        });
    });
    let count = list::current(view, cue, Medium::Picture).len();
    let added = list::add_menu(ui, view, cue, Medium::Picture, count, levels::SIDE);
    if let Some(id) = added {
        view.win.effect_windows.choose(cue.id, id, count);
    }
    list::help(ui, view, words::PICTURE_HELP);
}

fn blend_menu(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, width: f32) {
    let now = (cue.kind.picture_look()).map_or(BlendMode::Normal, |look| look.blend_mode);
    let shown = words::blend(now);
    let mut picked = None;
    let (response, _) = ctl::popup(ui, shown, Some(width), Size::Small, false, |ui| {
        // Longer than the least window is high.
        let most = ui.ctx().content_rect().height() - 40.0;
        ScrollArea::vertical().max_height(most).show(ui, |ui| {
            for (i, group) in BLENDS.iter().enumerate() {
                if i > 0 {
                    ctl::menu_separator(ui);
                }
                for &mode in *group {
                    if ctl::menu_choice(ui, mode == now, words::blend(mode)).clicked() {
                        picked = Some(mode);
                    }
                }
            }
        });
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, words::BLEND);
        info.current_text_value = Some(shown.to_owned());
        info
    });
    response.on_hover_text(words::BLEND_TIP);
    if let Some(value) = picked.filter(|mode| *mode != now) {
        view.edit(cues::set(cue.id, CueProperty::BlendMode { value }));
    }
}

/// The button that takes the target's values, and at the foot the stop tick, how the values are
/// read and Preview.
fn fade_column(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let whole = ui.max_rect();
    let target = target_effects(view, cue);
    let any = target.iter().any(|e| e.kind().is_some());
    let button = ui
        .add_enabled_ui(!view.doc.show_mode() && any, |ui| {
            Button::new(words::TAKE)
                .size(Size::Small)
                .width(levels::SIDE)
                .show(ui)
        })
        .inner;
    if button.on_hover_text(words::TAKE_PICTURES_TIP).clicked() {
        let own = list::current(view, cue, Medium::Picture);
        let taken = effects::pictures_from_target(&own, &target, effects::is_relative(cue));
        if taken != own {
            view.edit(cues::set(
                cue.id,
                CueProperty::Effects {
                    list: Medium::Picture,
                    value: taken.into(),
                },
            ));
        }
    }
    let high = Size::Small.mark() + 10.0 + Size::Small.height();
    let foot = whole.with_min_y((whole.bottom() - high).max(ui.min_rect().bottom() + 6.0));
    let mut foot = ui.new_child(UiBuilder::new().max_rect(foot));
    foot.spacing_mut().item_spacing = vec2(6.0, 10.0);
    let half = (levels::SIDE - 6.0) / 2.0;
    levels::foot(&mut foot, view, chosen, (half, half), 6.0);
}

/// What is wrong with an effect of a Fade.
fn trouble(view: &View<'_>, cue: &Cue, e: &effects::FadeEffect) -> Option<&'static str> {
    if !e.on_target {
        return Some(words::GONE);
    }
    let Some(kind) = e.entry.kind() else {
        return Some(words::MISSING);
    };
    if !e.entry.on && e.entry.ticked().next().is_some() {
        return Some(words::SWITCHED_OFF);
    }
    (crate::ui::effect_window::specs_of(view, cue.id, kind, Medium::Picture).iter())
        .any(|spec| effects::out_of_range(&e.entry, spec).is_some())
        .then_some(words::OUT_OF_RANGE)
}

fn list_rows(
    ui: &mut Ui,
    view: &View<'_>,
    cue: &Cue,
    entries: &[effects::FadeEffect],
    (chosen, fade): (Option<EffectId>, bool),
    height: f32,
) -> Option<Act> {
    let rows: Vec<Row<'_>> = (entries.iter())
        .map(|e| {
            if !fade {
                return Row::own(&e.entry);
            }
            Row {
                has_tick: false,
                can_remove: !e.on_target,
                trouble: trouble(view, cue, e),
                ..Row::own(&e.entry)
            }
        })
        .collect();
    let area = Area {
        locked: view.doc.show_mode(),
        reorder: !fade,
        empty: if fade {
            words::NO_PICTURES_TO_FADE
        } else {
            words::NONE
        },
        height,
        chooses: true,
        chosen,
    };
    list::rows_area(ui, view, &rows, &area)
}
