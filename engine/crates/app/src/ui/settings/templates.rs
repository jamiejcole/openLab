// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue Templates: what a new cue of each type starts with. A type without a template of its own
//! starts as openLab makes it; customising one makes its template from that, and the fields here
//! edit it. Cues already made are not changed.

use eframe::egui::{
    Align, Color32, FontId, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{Command, ContinueMode, Cue, CueColor, CueKind, CueProperty};

use super::{Form, set, tick_of};
use crate::cues;
use crate::strings::{self, settings as words};
use crate::styled::Words;
use crate::times;
use crate::ui::actions;
use crate::ui::controls::{self, Button, Size, Tab};
use crate::ui::icons::{self, Icon};
use crate::ui::inspector::{self, Tab as InspectorTab};
use crate::ui::theme;
use crate::ui::window::View;

/// The page's measures: the gap between its parts, the list's height and rows, the reset row's
/// gap, and the editor under them: its label column, fields and row step, its middle and right
/// columns, and the room under the notes.
const GAP: f32 = 8.0;
/// Six whole rows inside the list's one-point border, as the Mac's; the list scrolls to the rest.
const LIST_HEIGHT: f32 = 6.0 * ROW + 2.0;
const ROW: f32 = 22.0;
const ROW_INSET: f32 = 10.0;
const TABS_X: f32 = 4.0;
const LABEL_RIGHT: f32 = 68.0;
const FIELD_X: f32 = 74.0;
const FIELD_WIDTH: f32 = 80.0;
const STEP: f32 = 32.0;
const CONTINUE_WIDTH: f32 = 124.0;
const MIDDLE_X: f32 = 206.0;
const NAME_X: f32 = 230.0;
const RIGHT_WIDTH: f32 = 118.0;
const RIGHT_GAP: f32 = 8.0;
const SWATCH_WIDTH: f32 = 40.0;
const NOTES_LEAST: f32 = 48.0;
const UNDER_NOTES: f32 = 29.0;
const TABS_GAP: f32 = 13.0;
const LAST_TICK: f32 = 6.5;
const TICK_STEP: f32 = 18.25;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let workspace = view.doc.store.workspace();
    let kinds = actions::toolbox(&workspace.settings.toolbox_order);
    let chosen = view.win.settings.template.unwrap_or("group");
    let stored = workspace.settings.cue_templates.contains_key(chosen);
    let page = ui.max_rect();
    let width = ui.available_width();
    let mut form = Form::new(ui);

    let font = controls::font(Size::Regular);
    let h = form.words(
        ui,
        0.0,
        width,
        words::TEMPLATES_NOTE,
        font.clone(),
        look.label,
    );
    form.y += h + GAP;

    // Every type, one to a row, in a bordered list.
    let top = page.top() + form.y;
    let list = Rect::from_min_size(pos2(page.left(), top), vec2(width, LIST_HEIGHT));
    super::list_border(ui, list);
    let mut inner = super::part(ui, list.shrink(1.0), list.shrink(1.0));
    ScrollArea::vertical()
        .id_salt("template kinds")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let left = ui.max_rect().left();
            let right = ui.max_rect().right();
            let mut y = ui.max_rect().top();
            for (at, kind) in kinds.iter().enumerate() {
                let rect = Rect::from_min_max(pos2(left, y), pos2(right, y + ROW));
                let response = ui.allocate_rect(rect, Sense::click());
                let picked = *kind == chosen;
                let name = strings::kind(kind);
                response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, picked, name));
                let fill = if picked {
                    look.accent
                } else if at % 2 == 1 {
                    controls::tone(&look, 0.03)
                } else {
                    Color32::TRANSPARENT
                };
                ui.painter().rect_filled(rect, 0, fill);
                let colour = if picked { Color32::WHITE } else { look.label };
                let text =
                    Rect::from_min_max(pos2(left + ROW_INSET, y), pos2(right - 6.0, y + ROW));
                let mut cell = super::part(ui, text, ui.clip_rect());
                cell.add_space((ROW - Size::Regular.line()) / 2.0);
                controls::label(
                    &mut cell,
                    name,
                    font.clone(),
                    colour,
                    Some(text.width().max(0.0)),
                );
                if response.clicked() {
                    // What is typed is the type's shown until now: its field, drawn after this,
                    // gives it up. A press has ended the typing, a screen reader's click has not.
                    ui.memory_mut(eframe::egui::Memory::stop_text_input);
                    view.win.settings.template = Some(kind);
                }
                y += ROW;
            }
            ui.allocate_rect(
                Rect::from_min_max(pos2(left, top), pos2(right, y)),
                Sense::hover(),
            );
        });
    form.y += LIST_HEIGHT + GAP;

    // Reset Template, and why it was refused.
    let reset = Button::new(words::TEMPLATE_RESET);
    let reset_size = reset.fitting(ui);
    let mut cell = form.cell(ui, 0.0, reset_size.x, reset_size.y);
    let can_reset = stored && !view.doc.show_mode();
    let clicked = cell.add_enabled_ui(can_reset, |ui| reset.show(ui)).inner;
    if clicked.on_hover_text(words::TEMPLATE_RESET_TIP).clicked() {
        set(
            view,
            Command::SetCueTemplate {
                kind: chosen.to_owned(),
                template: None,
            },
        );
    }
    form.y += reset_size.y + TABS_GAP;

    // The editor, under its tabs: Basics, Triggers, and a Group's Mode, as the inspector shows
    // the type's template on the Mac.
    let mut shown = vec![InspectorTab::Basics, InspectorTab::Triggers];
    if chosen == "group" {
        shown.push(InspectorTab::Mode);
    }
    let at = shown
        .iter()
        .position(|t| *t == view.win.settings.template_tab);
    let at = at.unwrap_or(0);
    let mut cell = form.cell(ui, TABS_X, width - TABS_X, controls::TAB_HEIGHT);
    let tabs: Vec<Tab<'_>> = shown
        .iter()
        .map(|t| Tab {
            title: strings::tab(*t),
            marked: false,
            off: false,
        })
        .collect();
    let picked = cell
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            controls::tab_strip(ui, "template tabs", &tabs, Some(at))
        })
        .inner;
    let tab = picked.and_then(|i| shown.get(i)).or(shown.get(at)).copied();
    let tab = tab.unwrap_or(InspectorTab::Basics);
    view.win.settings.template_tab = tab;
    form.y += controls::TAB_HEIGHT + GAP;
    let bottom = ui.clip_rect().bottom() - UNDER_NOTES;
    let locked = view.doc.show_mode();
    if tab == InspectorTab::Basics {
        let edits = ui
            .add_enabled_ui(!locked, |ui| {
                editor(ui, view, &mut form, chosen, width, bottom)
            })
            .inner;
        send(view, chosen, edits);
    } else if let Some((mut cue, stored)) = template_of(view, chosen) {
        cue.id = template_id(chosen);
        let template = inspector::Template {
            kind: chosen,
            cue,
            stored,
        };
        let room = Rect::from_min_max(
            pos2(page.left(), page.top() + form.y),
            pos2(page.right(), ui.clip_rect().bottom()),
        );
        let mut part = super::part(ui, room, ui.clip_rect());
        part.add_enabled_ui(!locked, |ui| {
            inspector::template_tab(ui, view, tab, &template);
        });
        form.y = room.bottom() - page.top();
    }
    form.right = width;
    form.end(ui);
}

/// The id a type's template is shown under: the same each time, and no cue's.
fn template_id(kind: &str) -> openlab_core::CueId {
    // FNV-1a over the type's name, under a prefix no new cue's random id has.
    let hash = kind.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let id = (0xffff_ffff_0000_4000_8000_u128 << 48) | u128::from(hash & 0xffff_ffff_ffff);
    openlab_core::CueId(uuid::Uuid::from_u128(id))
}

/// The edit a time field or a tick makes of a template.
type TimeEdit = fn(f64) -> CueProperty;
type TickEdit = fn(bool) -> CueProperty;

/// The template a type has: its own, or the one openLab makes, which an edit stores first.
fn template_of(view: &View<'_>, kind: &str) -> Option<(Cue, bool)> {
    let workspace = view.doc.store.workspace();
    // With the edits not answered yet: the first makes the template, which the next must not make
    // again, and some send a whole value.
    let stored = workspace.settings.cue_templates.get(kind);
    if let Some(template) = view.win.sent.template(view.out, kind, stored) {
        return Some((template, true));
    }
    let network = workspace.network_patches.first().map(|p| p.id);
    let mut cue = cues::new_cue(kind, workspace, network)?;
    cue.number = None;
    cue.triggers.hotkey = None;
    cue.triggers.hotkey_enabled = false;
    Some((cue, false))
}

/// The Basics of the type's template, as the inspector lays them out: times and Continue at the
/// left, the name, target and notes in the middle, colour and the ticks at the right. The
/// changes made.
fn editor(
    ui: &mut Ui,
    view: &mut View<'_>,
    form: &mut Form,
    kind: &'static str,
    width: f32,
    bottom: f32,
) -> Vec<CueProperty> {
    let look = view.look;
    let mut edits = Vec::new();
    let Some((template, _)) = template_of(view, kind) else {
        return edits;
    };
    let small = controls::font(Size::Small);
    let top = form.y;
    let field_h = Size::Regular.field_height();

    // Times at the left, each label right-aligned against its field.
    let length = duration(&template);
    let rows: [(&str, Option<String>, Option<TimeEdit>); 4] = [
        (
            strings::NUMBER,
            Some(words::TEMPLATE_NO_NUMBER.to_owned()),
            None,
        ),
        (
            strings::DURATION,
            Some(times::precise(length.unwrap_or(0.0))),
            length.map(|_| duration_property as fn(f64) -> CueProperty),
        ),
        (
            strings::PRE_WAIT,
            Some(times::precise(template.pre_wait)),
            Some(pre_wait as fn(f64) -> CueProperty),
        ),
        (
            strings::POST_WAIT,
            Some(times::precise(template.post_wait)),
            Some(post_wait as fn(f64) -> CueProperty),
        ),
    ];
    for (at, (name, shown, make)) in rows.into_iter().enumerate() {
        form.y = top + at as f32 * STEP;
        left_label(ui, form, name, field_h, small.clone(), look.label);
        let mut cell = form.cell(ui, FIELD_X, FIELD_WIDTH, field_h);
        let typed = cell
            .add_enabled_ui(make.is_some(), |ui| {
                super::field(
                    ui,
                    &mut view.win.settings,
                    &words::template_field(name),
                    shown.as_deref().unwrap_or_default(),
                    FIELD_WIDTH,
                    Align::Min,
                )
            })
            .inner;
        if let (Some(typed), Some(make)) = (typed, make) {
            match times::parse(&typed) {
                Some(value) => edits.push(make(value)),
                None => view.win.settings.problem = Some(words::TEMPLATE_BAD_TIME.to_owned()),
            }
        }
    }
    form.y = top + 3.0 * STEP + field_h + GAP;
    let popup_h = Size::Small.height();
    left_label(
        ui,
        form,
        strings::CONTINUE,
        popup_h,
        small.clone(),
        look.label,
    );
    let mut cell = form.cell(ui, FIELD_X, CONTINUE_WIDTH, popup_h);
    let now = template.continue_mode;
    let (response, _) = controls::popup(
        &mut cell,
        strings::continue_mode(now),
        Some(CONTINUE_WIDTH),
        Size::Small,
        false,
        |ui| {
            for value in [
                ContinueMode::DoNotContinue,
                ContinueMode::AutoContinue,
                ContinueMode::AutoFollow,
            ] {
                if controls::menu_choice(ui, value == now, strings::continue_mode(value)).clicked()
                    && value != now
                {
                    edits.push(CueProperty::ContinueMode { value });
                }
            }
        },
    );
    let said = words::template_field(strings::CONTINUE);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, &said);
        info.current_text_value = Some(strings::continue_mode(now).to_owned());
        info
    });

    // The name, the target and the notes in the middle.
    let right_x = (width - RIGHT_WIDTH).max(NAME_X + 120.0);
    let middle_right = right_x - RIGHT_GAP;
    let line = (11.0_f32 * 1.19).ceil();
    form.y = top;
    let mut cell = form.cell(ui, MIDDLE_X, middle_right - MIDDLE_X, line);
    controls::label(&mut cell, strings::NAME, small.clone(), look.label, None);
    form.y = top + 16.0;
    let icon = Rect::from_min_size(
        form_pos(form, MIDDLE_X, (field_h - 16.0) / 2.0),
        vec2(16.0, 16.0),
    );
    icons::draw(ui.painter(), icon, Icon::Kind(kind), look.label_dim);
    let mut cell = form.cell(ui, NAME_X, middle_right - NAME_X, field_h);
    let shown = if template.name.is_empty() {
        strings::kind(kind).to_owned()
    } else {
        template.name.clone()
    };
    let name = words::template_field(strings::NAME);
    if let Some(value) = super::text(
        &mut cell,
        &mut view.win.settings,
        &name,
        &shown,
        middle_right - NAME_X,
    ) && value != shown
    {
        edits.push(CueProperty::Name { value });
    }
    form.y = top + 16.0 + field_h + 8.0;
    let mut cell = form.cell(ui, MIDDLE_X, middle_right - MIDDLE_X, line);
    controls::label(&mut cell, strings::TARGET, small.clone(), look.label, None);
    form.y += line + 2.0;
    if !template.kind.has_target() {
        let mut cell = form.cell(ui, MIDDLE_X, middle_right - MIDDLE_X, Size::Regular.line());
        let font = controls::font(Size::Regular);
        controls::label(&mut cell, words::TEMPLATE_NO_TARGET, font, look.label, None);
    }
    form.y += Size::Regular.line() + 14.0;
    let mut cell = form.cell(ui, MIDDLE_X, middle_right - MIDDLE_X, line);
    controls::label(&mut cell, strings::NOTES, small.clone(), look.label, None);
    form.y += line + 4.0;
    let notes_top = form_pos(form, 0.0, 0.0).y;
    let notes_bottom = bottom.max(notes_top + NOTES_LEAST);
    let notes = Rect::from_min_max(
        pos2(form_pos(form, MIDDLE_X, 0.0).x, notes_top),
        pos2(form_pos(form, middle_right, 0.0).x, notes_bottom),
    );
    if let Some(value) = notes_box(ui, view, notes, &template.notes) {
        // What is not touched keeps the styles it has.
        let notes = Words::new(&*template.notes, &template.notes_runs).retyped(&value);
        edits.push(CueProperty::Notes {
            value: notes.text,
            runs: notes.runs,
        });
    }

    // Colour and Flagged at the top right; the ticks at the foot of the notes.
    form.y = top;
    let mut cell = form.cell(ui, right_x, RIGHT_WIDTH, line);
    controls::label(
        &mut cell,
        strings::INSPECTOR_COLOUR,
        small.clone(),
        look.label,
        None,
    );
    form.y = top + 16.0;
    let mut cell = form.cell(ui, right_x, SWATCH_WIDTH, popup_h);
    if let Some(value) = colour(&mut cell, template.color) {
        edits.push(CueProperty::Color { value });
    }
    form.y = top + 16.0 + popup_h + 6.0;
    tick(
        ui,
        form,
        right_x,
        strings::FLAGGED,
        template.flagged,
        &mut edits,
        flagged,
    );
    let ticks: [(&str, bool, TickEdit); 3] = [
        (words::TEMPLATE_LOAD_AHEAD, template.auto_load, auto_load),
        (strings::ARMED, template.armed, armed),
        (
            words::TEMPLATE_SKIP_DISARMED,
            template.skip_if_disarmed,
            skip_disarmed,
        ),
    ];
    let foot = notes_bottom - form.origin.y;
    for (at, (name, now, make)) in ticks.into_iter().enumerate() {
        let centre = foot - LAST_TICK - (2 - at) as f32 * TICK_STEP;
        form.y = centre - 7.0;
        tick(ui, form, right_x, name, now, &mut edits, make);
    }
    form.y = foot + GAP;
    edits
}

/// The page position `x` in and `down` below the form's current row.
fn form_pos(form: &Form, x: f32, down: f32) -> eframe::egui::Pos2 {
    form.origin + vec2(x, form.y + down)
}

/// A label right-aligned against the left column's fields, centred on a row `height` high.
fn left_label(
    ui: &mut Ui,
    form: &mut Form,
    text: &str,
    height: f32,
    font: FontId,
    colour: Color32,
) {
    let line = (font.size * 1.19).ceil();
    let width = controls::text_width(ui, text, Size::Small).ceil();
    let top = form.y;
    form.y += (height - line) / 2.0;
    let mut cell = form.cell(ui, LABEL_RIGHT - width, width, line);
    controls::label(&mut cell, text, font, colour, None);
    form.y = top;
}

/// A small check box with its title, `x` in on this row.
fn tick(
    ui: &mut Ui,
    form: &mut Form,
    x: f32,
    text: &str,
    now: bool,
    edits: &mut Vec<CueProperty>,
    make: fn(bool) -> CueProperty,
) {
    let mut cell = form.cell(ui, x, RIGHT_WIDTH, 14.0);
    if controls::check(&mut cell, tick_of(now), text, Size::Small).clicked() {
        edits.push(make(!now));
    }
}

/// The colour pop-up: the chosen colour's dot and the chevrons; a colour chosen from its menu.
fn colour(ui: &mut Ui, now: CueColor) -> Option<CueColor> {
    let mut chosen = None;
    let (response, _) = controls::popup(ui, "", Some(SWATCH_WIDTH), Size::Small, false, |ui| {
        for value in CueColor::ALL {
            if controls::menu_choice(ui, value == now, strings::colour(value)).clicked()
                && value != now
            {
                chosen = Some(value);
            }
        }
    });
    let said = words::template_field(strings::COLOUR);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, &said);
        info.current_text_value = Some(strings::colour(now).to_owned());
        info
    });
    let look = theme::Look::from(&*ui);
    let centre = pos2(response.rect.left() + 10.0, response.rect.center().y);
    let line = eframe::egui::Stroke::new(1.0, look.label_dim);
    match theme::cue_colour(now, &look) {
        Some(fill) => ui.painter().circle(centre, 5.5, fill, line),
        None => ui.painter().circle_stroke(centre, 5.5, line),
    };
    chosen
}

/// The notes in a bordered box filling `rect`: the text typed, once typing ends.
fn notes_box(ui: &mut Ui, view: &mut View<'_>, rect: Rect, now: &str) -> Option<String> {
    super::list_border(ui, rect);
    let mut cell = super::part(ui, rect.shrink(4.0), ui.clip_rect());
    let name = words::template_field(strings::NOTES);
    let id = cell.make_persistent_id(&name);
    let state = &mut view.win.settings;
    let mut text = state.draft.text(id, now);
    let look = view.look;
    let response = cell.add_sized(
        rect.shrink(4.0).size(),
        eframe::egui::TextEdit::multiline(&mut text)
            .id(id)
            .frame(eframe::egui::Frame::NONE)
            .font(controls::font(Size::Regular))
            .text_color(look.label)
            .margin(eframe::egui::Vec2::ZERO),
    );
    super::named(&response, &name, &text);
    state.draft.drawn(&response, text, now)
}

/// Sends the edits: to the stored template, or, the first time, the template openLab makes
/// with the edits, so the type has one of its own from then on.
fn send(view: &mut View<'_>, kind: &str, edits: Vec<CueProperty>) {
    if edits.is_empty() {
        return;
    }
    let Some((template, stored)) = template_of(view, kind) else {
        return;
    };
    let mut commands = Vec::new();
    if !stored {
        commands.push(Command::SetCueTemplate {
            kind: kind.to_owned(),
            template: Some(Box::new(template)),
        });
    }
    commands.extend(
        edits
            .into_iter()
            .map(|property| Command::SetCueTemplateProperty {
                kind: kind.to_owned(),
                property,
            }),
    );
    match commands.len() {
        1 => {
            if let Some(command) = commands.pop() {
                set(view, command);
            }
        }
        _ => set(view, Command::Transaction { commands }),
    }
}

fn pre_wait(value: f64) -> CueProperty {
    CueProperty::PreWait { value }
}

fn post_wait(value: f64) -> CueProperty {
    CueProperty::PostWait { value }
}

fn duration_property(value: f64) -> CueProperty {
    CueProperty::Duration { value }
}

fn skip_disarmed(value: bool) -> CueProperty {
    CueProperty::SkipIfDisarmed { value }
}

fn armed(value: bool) -> CueProperty {
    CueProperty::Armed { value }
}

fn flagged(value: bool) -> CueProperty {
    CueProperty::Flagged { value }
}

fn auto_load(value: bool) -> CueProperty {
    CueProperty::AutoLoad { value }
}

/// The length a template of this type has of its own, if any.
fn duration(cue: &Cue) -> Option<f64> {
    match &cue.kind {
        CueKind::Fade { duration, .. } | CueKind::Wait { duration } => Some(*duration),
        _ => None,
    }
}
