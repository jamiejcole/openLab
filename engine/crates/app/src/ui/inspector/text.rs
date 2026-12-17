// SPDX-License-Identifier: GPL-3.0-or-later

//! Text: what a Text cue says and how. Its text fills the tab, drawn in its colour and size; the
//! bar below sets the font, the colours, the alignment, the width and the line spacing.

use eframe::egui::{self, Color32, FontId, RichText, TextEdit, Ui, vec2};
use openlab_core::{
    Command, Cue, CueKind, MAX_FONT_SIZE, MAX_LINE_SPACING, MAX_TEXT_WIDTH, MIN_FONT_SIZE,
    MIN_LINE_SPACING, TextAlign, TextStyle, parse_text_colour,
};

use super::{Chosen, basics, change, short, typed};
use crate::store::Store;
use crate::ui::window::View;
use crate::{cues, geometry, strings};

const BAR: f32 = 34.0;
/// The largest size the tab draws the text at, however large the cue's font.
const MOST_SHOWN: f32 = 72.0;

fn style(cue: &Cue) -> Option<&TextStyle> {
    match &cue.kind {
        CueKind::Text { style, .. } => Some(style),
        _ => None,
    }
}

fn restyle(cue: &Cue, edit: impl Fn(&mut TextStyle)) -> Option<Command> {
    cues::change(cue, |kind| {
        if let CueKind::Text { style, .. } = kind {
            edit(style);
        }
    })
}

fn colour(text: &str) -> Color32 {
    parse_text_colour(text).map_or(Color32::WHITE, |[r, g, b]| Color32::from_rgb(r, g, b))
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn number_in(text: &str, low: f64, high: f64, why: &'static str) -> Result<f64, &'static str> {
    let v: f64 = text
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| strings::NOT_A_NUMBER)?;
    if !v.is_finite() || v < low || v > high {
        return Err(why);
    }
    Ok(v)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let Some(now) = style(chosen.first()).cloned() else {
        return;
    };
    let free = !view.doc.show_mode();
    let height = (ui.available_height() - BAR).max(60.0);
    let width = ui.available_width();
    ui.add_enabled_ui(free, |ui| {
        let ground = now
            .background
            .as_deref()
            .map_or(Color32::from_gray(18), colour);
        egui::Frame::new()
            .fill(ground)
            .inner_margin(6.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("text-cue")
                    .max_height(height - 12.0)
                    .show(ui, |ui| {
                        let size = (now.font_size as f32).min(MOST_SHOWN);
                        let ink = colour(&now.text_colour);
                        let align = match now.align {
                            TextAlign::Left | TextAlign::Justified | TextAlign::Invalid => {
                                egui::Align2::LEFT_TOP
                            }
                            TextAlign::Centre => egui::Align2::CENTER_TOP,
                            TextAlign::Right => egui::Align2::RIGHT_TOP,
                        };
                        typed(
                            ui,
                            view,
                            chosen,
                            strings::TEXT_FIELD,
                            |c| style(c).map(|s| s.text.clone()).unwrap_or_default(),
                            text_command,
                            |text| {
                                TextEdit::multiline(text)
                                    .font(FontId::proportional(size))
                                    .text_color(ink)
                                    .frame(egui::Frame::NONE)
                                    .align(align)
                                    .desired_width(width - 24.0)
                                    .min_size(vec2(width - 24.0, height - 24.0))
                            },
                        );
                    });
            });
        bar(ui, view, chosen, &now);
    });
}

/// The text typed: its styled parts kept where they were not typed over.
fn text_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let Some(old) = style(cue) else {
        return Ok(None);
    };
    if old.text == text {
        return Ok(None);
    }
    let runs = basics::restyle(&old.runs, &old.text, text);
    Ok(restyle(cue, |s| {
        s.text = text.to_owned();
        s.runs.clone_from(&runs);
    }))
}

fn bar(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &TextStyle) {
    ui.horizontal(|ui| {
        ui.set_min_height(BAR - 4.0);
        let small = |t: &str| RichText::new(t).size(11.5);
        ui.label(small(strings::FONT));
        typed(
            ui,
            view,
            chosen,
            strings::FONT,
            |c| style(c).map(|s| s.font.clone()).unwrap_or_default(),
            |_, cue, text| {
                let text = text.trim().to_owned();
                if let Some(why) = openlab_core::font_name_problem(&text) {
                    return Err(why);
                }
                Ok(restyle(cue, |s| s.font.clone_from(&text)))
            },
            |t| short(t).desired_width(120.0),
        );
        typed(
            ui,
            view,
            chosen,
            strings::FONT_SIZE,
            |c| {
                style(c)
                    .map(|s| geometry::number(s.font_size))
                    .unwrap_or_default()
            },
            |_, cue, text| {
                let v = number_in(text, MIN_FONT_SIZE, MAX_FONT_SIZE, strings::RANGE_FONT_SIZE)?;
                Ok(restyle(cue, |s| s.font_size = v))
            },
            |t| short(t).desired_width(44.0),
        );
        ui.separator();
        let mut ink = colour(&now.text_colour);
        ui.label(small(strings::TEXT_COLOUR));
        if ui.color_edit_button_srgba(&mut ink).changed() {
            let text = hex(ink);
            change(view, chosen, Some("text-colour".to_owned()), |kind| {
                if let CueKind::Text { style, .. } = kind {
                    style.text_colour.clone_from(&text);
                }
            });
        }
        let mut behind = now.background.is_some();
        if ui
            .checkbox(&mut behind, small(strings::BACKGROUND))
            .changed()
        {
            let to = behind.then(|| "#000000".to_owned());
            change(view, chosen, None, |kind| {
                if let CueKind::Text { style, .. } = kind {
                    style.background.clone_from(&to);
                }
            });
        }
        if let Some(back) = &now.background {
            let mut ground = colour(back);
            if ui.color_edit_button_srgba(&mut ground).changed() {
                let text = hex(ground);
                change(view, chosen, Some("text-background".to_owned()), |kind| {
                    if let CueKind::Text { style, .. } = kind {
                        style.background = Some(text.clone());
                    }
                });
            }
        }
        ui.separator();
        for align in [
            TextAlign::Left,
            TextAlign::Centre,
            TextAlign::Justified,
            TextAlign::Right,
        ] {
            let on = chosen.same(|c| style(c).map(|s| s.align)) == Some(Some(align));
            let name = strings::text_align(align);
            let response = ui.selectable_label(on, small(name));
            if response.clicked() && !on {
                change(view, chosen, None, |kind| {
                    if let CueKind::Text { style, .. } = kind {
                        style.align = align;
                    }
                });
            }
        }
        ui.separator();
        ui.label(small(strings::TEXT_WIDTH));
        typed(
            ui,
            view,
            chosen,
            strings::TEXT_WIDTH,
            |c| {
                style(c)
                    .and_then(|s| s.width)
                    .map(geometry::number)
                    .unwrap_or_else(|| strings::AUTO_WIDTH.to_owned())
            },
            |_, cue, text| {
                let t = text.trim();
                let width = if t.is_empty() || t.eq_ignore_ascii_case(strings::AUTO_WIDTH) {
                    None
                } else {
                    Some(number_in(
                        t,
                        1.0,
                        MAX_TEXT_WIDTH,
                        strings::RANGE_TEXT_WIDTH,
                    )?)
                };
                Ok(restyle(cue, |s| s.width = width))
            },
            |t| short(t).desired_width(56.0),
        );
        ui.label(small(strings::LINE_SPACING));
        typed(
            ui,
            view,
            chosen,
            strings::LINE_SPACING,
            |c| {
                style(c)
                    .map(|s| geometry::number(s.line_spacing))
                    .unwrap_or_default()
            },
            |_, cue, text| {
                let v = number_in(
                    text,
                    MIN_LINE_SPACING,
                    MAX_LINE_SPACING,
                    strings::RANGE_LINE_SPACING,
                )?;
                Ok(restyle(cue, |s| s.line_spacing = v))
            },
            |t| short(t).desired_width(40.0),
        );
    });
}
