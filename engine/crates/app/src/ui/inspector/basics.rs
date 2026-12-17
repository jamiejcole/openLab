// SPDX-License-Identifier: GPL-3.0-or-later

//! Basics: what every cue has.

use eframe::egui::{self, Align, Layout, RichText, Sense, Stroke, TextEdit, Ui, vec2};
use openlab_core::{
    Command, ContinueMode, Cue, CueColor, CueKind, CueProperty, PatchId, TargetType, TextRun,
};

use super::{Chosen, change, label, pick, set, short, tick, typed};
use crate::cues::{self, Field};
use crate::store::Store;
use crate::strings;
use crate::ui::icons::{self, Icon};
use crate::ui::theme;
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let height = ui.available_height().max(170.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(190.0, height), |ui| left(ui, view, chosen));
        ui.add_space(8.0);
        let middle = (ui.available_width() - 176.0).max(200.0);
        ui.allocate_ui(vec2(middle, height), |ui| centre(ui, view, chosen, height));
        ui.add_space(8.0);
        ui.vertical(|ui| right(ui, view, chosen));
    });
}

fn field(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, field: Field) {
    let store = &view.doc.store;
    // Two cues cannot have one number.
    let on = chosen.iter().all(|c| field.is_typed(store, c))
        && !(field == Field::Number && chosen.many());
    ui.horizontal(|ui| {
        label(ui, 76.0, strings::field(field));
        ui.add_enabled_ui(on, |ui| {
            typed(
                ui,
                view,
                chosen,
                strings::field(field),
                |cue| field.text(store, cue),
                move |store, cue, text| field.command(store, cue, text),
                short,
            );
        });
    });
}

fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.vertical(|ui| {
        for f in [
            Field::Number,
            Field::Duration,
            Field::PreWait,
            Field::PostWait,
        ] {
            field(ui, view, chosen, f);
        }
        ui.horizontal(|ui| {
            label(ui, 76.0, strings::CONTINUE);
            let modes = [
                ContinueMode::DoNotContinue,
                ContinueMode::AutoContinue,
                ContinueMode::AutoFollow,
            ]
            .map(|m| (m, strings::continue_mode(m).to_owned()));
            let now = chosen.same(|c| c.continue_mode);
            if let Some(value) = pick(ui, strings::CONTINUE, 100.0, now.as_ref(), &modes) {
                set(view, chosen, |_| CueProperty::ContinueMode { value });
            }
        });
    });
}

fn centre(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, height: f32) {
    let cue = chosen.first();
    let store = &view.doc.store;
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            label(ui, 46.0, strings::NAME);
            let width = ui.available_width() - 10.0;
            let hint = cues::name(store, cue).into_owned();
            typed(
                ui,
                view,
                chosen,
                strings::NAME,
                |cue| cue.name.clone(),
                name_command,
                |text| {
                    TextEdit::singleline(text)
                        .hint_text(hint)
                        .desired_width(width)
                        .margin(vec2(4.0, 3.0))
                },
            );
        });
        if chosen.iter().all(|c| c.kind.has_media()) {
            ui.horizontal(|ui| file(ui, view, chosen, 46.0));
        } else if chosen.iter().all(|c| c.kind.has_target()) {
            ui.horizontal(|ui| target(ui, view, chosen));
        }
        ui.horizontal_top(|ui| {
            label(ui, 46.0, strings::NOTES);
            let width = ui.available_width() - 10.0;
            let used = ui.cursor().top() - ui.max_rect().top();
            let room = (height - used - 4.0).max(48.0);
            let response = notes(ui, view, chosen, width, room, strings::NOTES);
            if std::mem::take(&mut view.win.inspector.focus_notes) {
                response.request_focus();
            }
        });
        if !chosen.many() {
            for problem in problems(store.problems(cue.id), store) {
                ui.label(RichText::new(problem).size(12.0).color(view.look.yellow));
            }
        }
    });
}

fn problems(problems: &[openlab_core::protocol::WireProblem], store: &Store) -> Vec<String> {
    problems
        .iter()
        .map(|p| {
            strings::problem(p, &|id| {
                store
                    .cue(id)
                    .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
            })
        })
        .collect()
}

/// An emptied name follows the file or the target again.
fn name_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    Ok((text != cue.name).then(|| {
        cues::set(
            cue.id,
            CueProperty::Name {
                value: text.to_owned(),
            },
        )
    }))
}

/// The chosen cues' notes in a field of the size given; the window's top has one too.
pub fn notes(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    width: f32,
    height: f32,
    field: &str,
) -> egui::Response {
    egui::ScrollArea::vertical()
        .id_salt(("notes", ui.scope_id()))
        .max_height(height)
        .show(ui, |ui| {
            typed(
                ui,
                view,
                chosen,
                field,
                |cue| cue.notes.clone(),
                notes_command,
                |text| {
                    TextEdit::multiline(text)
                        .hint_text(strings::NOTES)
                        .desired_width(width)
                        .min_size(vec2(width, height))
                        .desired_rows(1)
                },
            )
        })
        .inner
}

pub fn notes_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    Ok((text != cue.notes).then(|| {
        cues::set(
            cue.id,
            CueProperty::Notes {
                value: text.to_owned(),
                runs: restyle(&cue.notes_runs, &cue.notes, text),
            },
        )
    }))
}

/// The styled parts of a text after an edit: this app shows notes plain, and typing in them keeps
/// the styles another app gave the parts not typed over.
pub fn restyle(runs: &[TextRun], old: &str, new: &str) -> Vec<TextRun> {
    let (old, new): (Vec<u16>, Vec<u16>) =
        (old.encode_utf16().collect(), new.encode_utf16().collect());
    let same =
        |pairs: &mut dyn Iterator<Item = (&u16, &u16)>| pairs.take_while(|(a, b)| a == b).count();
    let head = same(&mut old.iter().zip(&new));
    let tail = same(&mut old.iter().rev().zip(new.iter().rev()))
        .min(old.len() - head)
        .min(new.len() - head);
    // A place in the old text, in the new one. What is put in just before a styled part is not in
    // it: its start goes with what follows, its end stays with what is before.
    let kept = |at: usize| (at <= head).then_some(at);
    let pushed =
        |at: usize| (at >= old.len() - tail).then(|| new.len() - (old.len() - at.min(old.len())));
    runs.iter()
        .filter_map(|run| {
            let from = usize::try_from(run.start).ok()?;
            let to = from.checked_add(usize::try_from(run.length).ok()?)?;
            let from = pushed(from).or_else(|| kept(from)).unwrap_or(head);
            let to = kept(to).or_else(|| pushed(to)).unwrap_or(head);
            (to > from).then_some(())?;
            Some(TextRun {
                start: u32::try_from(from).ok()?,
                length: u32::try_from(to - from).ok()?,
                ..run.clone()
            })
        })
        .collect()
}

/// The chosen cues' file with its buttons, its label `width` wide; the I/O tab has it too.
pub fn file(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, width: f32) {
    label(ui, width, strings::FILE);
    let path = chosen.same(|c| c.kind.media().map(|m| m.as_str().to_owned()));
    let mixed = path.is_none();
    let path = path.flatten().unwrap_or_default();
    let width = (ui.available_width() - 128.0).max(60.0);
    let name = path.rsplit('/').next().unwrap_or(&path);
    let shown = if mixed {
        strings::MIXED
    } else if path.is_empty() {
        strings::NO_FILE
    } else {
        name
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    ui.painter().rect(
        rect,
        3.0,
        view.look.well,
        Stroke::new(1.0, view.look.line),
        egui::StrokeKind::Inside,
    );
    let colour = if path.is_empty() {
        view.look.dim
    } else {
        view.look.text
    };
    super::super::cue_list::clipped(
        ui.painter(),
        rect.shrink(4.0),
        2.0,
        shown,
        &egui::FontId::proportional(13.0),
        colour,
    );
    if !path.is_empty() {
        response.on_hover_text(&path);
    }
    if chosen.many() {
        return;
    }
    if ui.button(strings::CHOOSE).clicked() {
        view.out.push(Do::ChooseFile(chosen.first().id));
    }
    if !path.is_empty()
        && icons::button(
            ui,
            Icon::Close,
            vec2(22.0, 22.0),
            strings::CLEAR_FILE,
            false,
        )
        .clicked()
    {
        set(view, chosen, |_| CueProperty::Media { value: None });
    }
}

/// What a Fade or Reset cue acts on: a cue, or a patch of the workspace.
fn target_type(kind: &CueKind) -> Option<TargetType> {
    matches!(kind, CueKind::Fade { .. } | CueKind::Reset { .. }).then(|| kind.target_type())
}

fn target_patch(kind: &mut CueKind) -> Option<(&mut TargetType, &mut Option<PatchId>)> {
    match kind {
        CueKind::Fade {
            target_type,
            target_patch,
            ..
        }
        | CueKind::Reset {
            target_type,
            target_patch,
            ..
        } => Some((target_type, target_patch)),
        _ => None,
    }
}

fn target(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    label(ui, 46.0, strings::TARGET);
    let store = &view.doc.store;
    let now = chosen.same(|c| target_type(&c.kind));
    if chosen.iter().all(|c| target_type(&c.kind).is_some()) {
        let types = [
            (TargetType::Cue, strings::TARGET_CUE.to_owned()),
            (TargetType::Patch, strings::TARGET_PATCH_KIND.to_owned()),
        ];
        let now = now.flatten();
        if let Some(to) = pick(ui, strings::TARGET_TYPE, 70.0, now.as_ref(), &types) {
            let first = store.workspace().patches.first().map(|p| p.id);
            change(view, chosen, None, |kind| {
                if let Some((target_type, patch)) = target_patch(kind) {
                    *target_type = to;
                    if to == TargetType::Patch {
                        *patch = patch.or(first);
                    }
                }
            });
        }
        if now == Some(TargetType::Patch) {
            let now = chosen.same(|c| c.kind.target_patch());
            let items: Vec<_> = std::iter::once((None, strings::PATCH_NONE.to_owned()))
                .chain(
                    store
                        .workspace()
                        .patches
                        .iter()
                        .map(|p| (Some(p.id), p.name.clone())),
                )
                .collect();
            if let Some(to) = pick(ui, strings::TARGET_PATCH, 200.0, now.as_ref(), &items) {
                change(view, chosen, None, |kind| {
                    if let Some((_, patch)) = target_patch(kind) {
                        *patch = to;
                    }
                });
            }
            return;
        }
    }
    if chosen.iter().any(|c| !c.kind.target_type().is_cue()) {
        return;
    }
    typed(
        ui,
        view,
        chosen,
        strings::TARGET,
        |cue| Field::Target.text(store, cue),
        |store, cue, text| Field::Target.command(store, cue, text),
        short,
    );
    let target = chosen.same(|c| c.kind.cue_target()).flatten();
    if let Some(target) = target.and_then(|id| store.cue(id)) {
        let name = cues::label(store, target);
        let button = egui::Button::new(name.as_ref()).frame(false).truncate();
        if ui.add(button).on_hover_text(strings::SHOW_TARGET).clicked() {
            view.out.push(Do::Reveal(target.id));
        }
    }
}

fn right(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(strings::COLOUR);
            colour(
                ui,
                view,
                chosen,
                chosen.same(|c| c.color),
                strings::COLOUR,
                |value| CueProperty::Color { value },
            );
            colour(
                ui,
                view,
                chosen,
                chosen.same(|c| c.second_color),
                strings::SECOND_COLOUR,
                |value| CueProperty::SecondColor { value },
            );
        });
    });
    ui.add_space(2.0);
    let mut check = |name: &str, read: fn(&Cue) -> bool, property: fn(bool) -> CueProperty| {
        if let Some(on) = tick(ui, chosen, name, read) {
            set(view, chosen, |_| property(on));
        }
    };
    check(
        strings::FLAGGED,
        |c| c.flagged,
        |value| CueProperty::Flagged { value },
    );
    check(
        strings::AUTO_LOAD,
        |c| c.auto_load,
        |value| CueProperty::AutoLoad { value },
    );
    check(
        strings::ARMED,
        |c| c.armed,
        |value| CueProperty::Armed { value },
    );
    check(
        strings::SKIP_DISARMED,
        |c| c.skip_if_disarmed,
        |value| CueProperty::SkipIfDisarmed { value },
    );
}

/// A colour well that opens the palette.
fn colour(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: Option<CueColor>,
    name: &str,
    property: fn(CueColor) -> CueProperty,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    swatch(ui, rect, now.unwrap_or(CueColor::None), false);
    let said = format!("{name}: {}", now.map_or(strings::MIXED, strings::colour));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
    let response = response.on_hover_text(said);
    egui::Popup::menu(&response).show(|ui| {
        egui::Grid::new("colours")
            .spacing(vec2(4.0, 4.0))
            .show(ui, |ui| {
                for (i, c) in CueColor::ALL.into_iter().enumerate() {
                    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                    swatch(ui, rect, c, Some(c) == now);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, strings::colour(c))
                    });
                    if response.on_hover_text(strings::colour(c)).clicked() {
                        set(view, chosen, |_| property(c));
                        ui.close();
                    }
                    if i % 7 == 6 {
                        ui.end_row();
                    }
                }
            });
    });
}

fn swatch(ui: &Ui, rect: egui::Rect, colour: CueColor, chosen: bool) {
    let r = rect.width() / 2.0 - 2.0;
    let line = if chosen {
        Stroke::new(2.0, ui.visuals().text_color())
    } else {
        Stroke::new(1.0, ui.visuals().weak_text_color())
    };
    match theme::cue_colour(colour) {
        Some(fill) => {
            ui.painter().circle(rect.center(), r, fill, line);
        }
        None => {
            ui.painter().circle_stroke(rect.center(), r, line);
            let d = r * 0.7;
            ui.painter().line_segment(
                [rect.center() + vec2(-d, d), rect.center() + vec2(d, -d)],
                line,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_in_styled_notes_keeps_the_styles_around_it() {
        let run = |start, length| TextRun {
            start,
            length,
            bold: true,
            ..TextRun::default()
        };
        // "one TWO three", TWO bold; a word put in before it, one after it, and inside it.
        let runs = [run(4, 3)];
        assert_eq!(
            restyle(&runs, "one TWO three", "one and TWO three"),
            [run(8, 3)]
        );
        assert_eq!(
            restyle(&runs, "one TWO three", "one TWO three four"),
            [run(4, 3)]
        );
        assert_eq!(
            restyle(&runs, "one TWO three", "one TWxO three"),
            [run(4, 4)]
        );
        assert_eq!(restyle(&runs, "one TWO three", "one three"), []);
        assert_eq!(restyle(&runs, "one TWO three", ""), []);
    }
}
