// SPDX-License-Identifier: GPL-3.0-or-later

//! The Video FX tab (VID-10) of a Video or Text cue and of a Fade, as the macOS app's: a narrow
//! column and beside it the controls. A cue's column has its blend mode, the menu that adds an
//! effect and the effects under it, the controls being the chosen one's; a Fade's has the button
//! that takes the target's values, its rate and its foot, the controls every effect it can move.

use eframe::egui::{Role, ScrollArea, Ui, UiBuilder, WidgetInfo};
use openlab_core::{BlendMode, Cue, CueKind, CueProperty, Effect, EffectId, Medium};

use super::effects::{self as list, Act, AddMenu, Area, Row, Shape};
use super::{Chosen, fade_rate, levels};
use crate::cues;
use crate::effects::{self, Holder};
use crate::store::Store;
use crate::strings::effects as words;
use crate::ui::controls::{self as ctl, Button, Size};
use crate::ui::effect_window::panel;
use crate::ui::window::View;

/// Between the narrow column, a sixth of the tab, and the controls.
const BETWEEN: f32 = 12.0;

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
        && !fade_rate::on_list(store, cue)
        && fade_rate::target(store, cue).is_none_or(|t| t.kind.picture_look().is_some())
}

fn holder(cue: &Cue) -> Holder {
    Holder::Cue(cue.id, Medium::Picture)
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
    let side = whole.with_max_x(whole.left() + (whole.width() / 6.0).max(levels::SIDE).round());
    let controls = whole.with_min_x((side.right() + BETWEEN).min(whole.right()));
    let mut column = ui.new_child(UiBuilder::new().max_rect(side));
    column.set_clip_rect(side.expand(3.0).intersect(ui.clip_rect()));
    column.spacing_mut().item_spacing.y = 10.0;
    if fade {
        fade_column(&mut column, view, chosen);
        // Drawn with what the column did.
        let (entries, target) = (entries(view, cue), target_effects(view, cue));
        let gone = panel::show_fade(ui, view, controls, cue.id, &entries, &target);
        if let Some(id) = gone {
            list::carry_out(view, holder(cue), Act::Remove(id));
        }
    } else {
        cue_column(&mut column, view, cue);
        let entries = entries(view, cue);
        let ids: Vec<EffectId> = entries.iter().map(|e| e.entry.id).collect();
        let now = view.win.effect_windows.keep_choice(cue.id, &ids);
        if let Some(entry) = entries.iter().find(|e| Some(e.entry.id) == now) {
            panel::show(ui, view, controls, cue.id, entry);
        }
    }
    ui.advance_cursor_after_rect(whole);
}

/// The blend mode and the add menu, over the cue's effects down to the tab's foot.
fn cue_column(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let locked = view.doc.edit_locked();
    let width = ui.max_rect().width();
    ui.add_enabled_ui(!locked, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let look = view.look;
            let font = ctl::font(Size::Small);
            let label = ctl::label(ui, words::BLEND, font, ctl::ink(&look, !locked), None);
            blend_menu(ui, view, cue, width - label.rect.width() - 6.0);
        });
    });
    let count = list::current(view, cue, Medium::Picture).len();
    let menu = AddMenu {
        tip: Some(words::PICTURE_HELP),
        ..AddMenu::new(width)
    };
    if let Some(id) = list::add_menu(ui, view, holder(cue), count, &menu) {
        view.win.effect_windows.choose(cue.id, id, count);
    }
    let own = list::current(view, cue, Medium::Picture);
    let ids: Vec<EffectId> = own.iter().map(|e| e.id).collect();
    let rows: Vec<Row<'_>> = own.iter().map(|e| Row::of(e, None)).collect();
    let height = (ui.max_rect().bottom() - ui.cursor().top()).max(0.0);
    let area = Area {
        locked,
        reorder: true,
        chooses: true,
        chosen: view.win.effect_windows.keep_choice(cue.id, &ids),
        reveal: list::take_reveal(view, &rows),
        ..Area::new(Shape::Rows, words::NONE, height)
    };
    match list::rows_area(ui, view, &rows, &area) {
        Some(Act::Choose(id)) => {
            let place = ids.iter().position(|e| *e == id).unwrap_or(0);
            view.win.effect_windows.choose(cue.id, id, place);
            ui.ctx().request_repaint();
        }
        Some(act) => list::carry_out(view, holder(cue), act),
        None => {}
    }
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

/// The button that takes the target's values and the rate the Fade moves, and at the foot the stop
/// tick and Preview.
fn fade_column(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let whole = ui.max_rect();
    let target = target_effects(view, cue);
    let any = target.iter().any(|e| e.kind().is_some());
    let button = ui
        .add_enabled_ui(!view.doc.edit_locked() && any, |ui| {
            Button::new(words::TAKE)
                .size(Size::Small)
                .width(whole.width())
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
    fade_rate::rate_row(ui, view, chosen);
    fade_rate::foot(ui, view, chosen, whole.bottom(), whole.width());
}
