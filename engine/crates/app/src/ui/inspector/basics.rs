// SPDX-License-Identifier: GPL-3.0-or-later

//! Basics: what every cue has.

use eframe::egui::{self, Align, ComboBox, Layout, RichText, Sense, Stroke, TextEdit, Ui, vec2};
use openlab_core::{Command, ContinueMode, Cue, CueColor, CueProperty, TextRun};

use super::{Commit, label, short, typed};
use crate::cues::{self, Field};
use crate::store::Store;
use crate::strings;
use crate::ui::icons::{self, Icon};
use crate::ui::theme;
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    let height = ui.available_height().max(170.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(190.0, height), |ui| left(ui, view, cue));
        ui.add_space(8.0);
        let middle = (ui.available_width() - 176.0).max(200.0);
        ui.allocate_ui(vec2(middle, height), |ui| centre(ui, view, cue, height));
        ui.add_space(8.0);
        ui.vertical(|ui| right(ui, view, cue));
    });
}

fn field(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, field: Field, commit: Commit) {
    let store = &view.doc.store;
    let shown = field.text(store, cue);
    let on = field.is_typed(store, cue);
    ui.horizontal(|ui| {
        label(ui, 76.0, strings::field(field));
        ui.add_enabled_ui(on, |ui| {
            typed(ui, view, cue, strings::field(field), &shown, commit, short);
        });
    });
}

fn left(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    ui.vertical(|ui| {
        field(ui, view, cue, Field::Number, |s, c, t| {
            Field::Number.command(s, c, t)
        });
        field(ui, view, cue, Field::Duration, |s, c, t| {
            Field::Duration.command(s, c, t)
        });
        field(ui, view, cue, Field::PreWait, |s, c, t| {
            Field::PreWait.command(s, c, t)
        });
        field(ui, view, cue, Field::PostWait, |s, c, t| {
            Field::PostWait.command(s, c, t)
        });
        ui.horizontal(|ui| {
            label(ui, 76.0, strings::CONTINUE);
            let mut mode = cue.continue_mode;
            ComboBox::from_id_salt("continue")
                .width(100.0)
                .selected_text(strings::continue_mode(mode))
                .show_ui(ui, |ui| {
                    for m in [
                        ContinueMode::DoNotContinue,
                        ContinueMode::AutoContinue,
                        ContinueMode::AutoFollow,
                    ] {
                        ui.selectable_value(&mut mode, m, strings::continue_mode(m));
                    }
                });
            if mode != cue.continue_mode {
                view.edit(cues::set(cue.id, CueProperty::ContinueMode { value: mode }));
            }
        });
    });
}

fn centre(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, height: f32) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            label(ui, 46.0, strings::NAME);
            let width = ui.available_width() - 10.0;
            let hint = cues::name(&view.doc.store, cue).into_owned();
            typed(
                ui,
                view,
                cue,
                strings::NAME,
                &cue.name,
                name_command,
                |text| {
                    TextEdit::singleline(text)
                        .hint_text(hint)
                        .desired_width(width)
                        .margin(vec2(4.0, 3.0))
                },
            );
        });
        if cue.kind.has_media() {
            ui.horizontal(|ui| file(ui, view, cue, 46.0));
        } else if cue.kind.has_target() && cue.kind.target_type().is_cue() {
            ui.horizontal(|ui| target(ui, view, cue));
        }
        ui.horizontal_top(|ui| {
            label(ui, 46.0, strings::NOTES);
            let width = ui.available_width() - 10.0;
            let used = ui.cursor().top() - ui.max_rect().top();
            let room = (height - used - 4.0).max(48.0);
            let response = notes(ui, view, cue, width, room, strings::NOTES);
            if std::mem::take(&mut view.win.inspector.focus_notes) {
                response.request_focus();
            }
        });
        for problem in problems(view.doc.store.problems(cue.id), &view.doc.store) {
            ui.label(RichText::new(problem).size(12.0).color(view.look.yellow));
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

/// The cue's notes in a field of the size given; the window's top has one too.
pub fn notes(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    width: f32,
    height: f32,
    field: &'static str,
) -> egui::Response {
    egui::ScrollArea::vertical()
        .id_salt(("notes", ui.scope_id()))
        .max_height(height)
        .show(ui, |ui| {
            typed(ui, view, cue, field, &cue.notes, notes_command, |text| {
                TextEdit::multiline(text)
                    .hint_text(strings::NOTES)
                    .desired_width(width)
                    .min_size(vec2(width, height))
                    .desired_rows(1)
            })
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
fn restyle(runs: &[TextRun], old: &str, new: &str) -> Vec<TextRun> {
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

/// The cue's file with its buttons, its label `width` wide; the I/O tab has it too.
pub fn file(ui: &mut Ui, view: &mut View<'_>, cue: &Cue, width: f32) {
    label(ui, width, strings::FILE);
    let path = cue.kind.media().map_or("", |m| m.as_str());
    let width = (ui.available_width() - 128.0).max(60.0);
    let name = path.rsplit('/').next().unwrap_or(path);
    let shown = if path.is_empty() {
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
        response.on_hover_text(path);
    }
    if ui.button(strings::CHOOSE).clicked() {
        view.out.push(Do::ChooseFile(cue.id));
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
        view.edit(cues::set(cue.id, CueProperty::Media { value: None }));
    }
}

fn target(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    label(ui, 46.0, strings::TARGET);
    let doc = view.doc;
    let shown = Field::Target.text(&doc.store, cue);
    typed(
        ui,
        view,
        cue,
        strings::TARGET,
        &shown,
        |s, c, t| Field::Target.command(s, c, t),
        short,
    );
    let target = cue.kind.cue_target().and_then(|id| doc.store.cue(id));
    if let Some(target) = target {
        let name = cues::label(&doc.store, target);
        let button = egui::Button::new(name.as_ref()).frame(false).truncate();
        if ui.add(button).on_hover_text(strings::SHOW_TARGET).clicked() {
            view.out.push(Do::Reveal(target.id));
        }
    }
}

fn right(ui: &mut Ui, view: &mut View<'_>, cue: &Cue) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(strings::COLOUR);
            colour(ui, view, cue, cue.color, strings::COLOUR, |value| {
                CueProperty::Color { value }
            });
            colour(
                ui,
                view,
                cue,
                cue.second_color,
                strings::SECOND_COLOUR,
                |value| CueProperty::SecondColor { value },
            );
        });
    });
    ui.add_space(2.0);
    let mut check = |on: bool, name: &str, property: fn(bool) -> CueProperty| {
        let mut value = on;
        if ui.checkbox(&mut value, name).changed() {
            view.edit(cues::set(cue.id, property(value)));
        }
    };
    check(cue.flagged, strings::FLAGGED, |value| {
        CueProperty::Flagged { value }
    });
    check(cue.auto_load, strings::AUTO_LOAD, |value| {
        CueProperty::AutoLoad { value }
    });
    check(cue.armed, strings::ARMED, |value| CueProperty::Armed {
        value,
    });
    check(cue.skip_if_disarmed, strings::SKIP_DISARMED, |value| {
        CueProperty::SkipIfDisarmed { value }
    });
}

/// A colour well that opens the palette.
fn colour(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    now: CueColor,
    name: &str,
    property: fn(CueColor) -> CueProperty,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    swatch(ui, rect, now, false);
    let said = format!("{name}: {}", strings::colour(now));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
    let response = response.on_hover_text(said);
    egui::Popup::menu(&response).show(|ui| {
        egui::Grid::new("colours")
            .spacing(vec2(4.0, 4.0))
            .show(ui, |ui| {
                for (i, c) in CueColor::ALL.into_iter().enumerate() {
                    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                    swatch(ui, rect, c, c == now);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, strings::colour(c))
                    });
                    if response.on_hover_text(strings::colour(c)).clicked() {
                        view.edit(cues::set(cue.id, property(c)));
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
