// SPDX-License-Identifier: GPL-3.0-or-later

//! Text: what a Text cue says and how, laid out as the macOS app's tab. The editing area is
//! black with the text in the cue's size, colour and alignment (its background colour behind the
//! lines only), at the preview zoom; under it one bar: the font chooser, the text and background
//! colours with the background's clear button, the four alignments, the width with the picture's
//! size, then at the right the line spacing with its stepper and the preview zoom.

use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, FontId, Galley, Layout, Rect, Stroke, TextBuffer, TextEdit, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use openlab_core::protocol::WireProblem;
use openlab_core::{
    Command, Cue, CueKind, CueProperty, MAX_FONT_SIZE, MAX_LINE_SPACING, MAX_TEXT_WIDTH,
    MIN_FONT_SIZE, MIN_LINE_SPACING, TextAlign, TextStyle, parse_text_colour,
};

use super::{Chosen, Entry, basics, change, entry, pick_sized, send_as_typed, typed_in};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::theme::Look;
use crate::ui::window::View;
use crate::{cues, geometry, strings};

/// The gap between the bar's controls and round the bar, as the Mac's stack view.
const GAP: f32 = 8.0;
/// The largest size the tab draws the text at, however large the font and zoom.
const MOST_SHOWN: f32 = 288.0;
/// The preview zooms, in percent.
const ZOOMS: [u32; 8] = [25, 50, 75, 100, 150, 200, 300, 400];
/// The editing area's text inset and, with no width set, its line padding each side
/// (InspectorText.swift:304-308), and the legacy scroller always at its right.
const INSET: f32 = 4.0;
const PADDING: f32 = 5.0;
const SCROLLER: f32 = 17.0;
/// An alignment segment's width.
const ALIGN_WIDTH: f32 = 28.0;
const ALIGNS: [TextAlign; 4] = [
    TextAlign::Left,
    TextAlign::Centre,
    TextAlign::Justified,
    TextAlign::Right,
];

pub(super) fn style(cue: &Cue) -> Option<&TextStyle> {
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

pub(super) fn colour(text: &str) -> Color32 {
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

/// The face the cue's font is drawn in, as the stage draws it.
pub(super) fn face(ctx: &egui::Context, font: &str, size: f32) -> FontId {
    crate::ui::cue_fonts::face(ctx, font, size)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let Some(now) = style(chosen.first()).cloned() else {
        return;
    };
    let free = !view.doc.edit_locked();
    let zoom = zoom(view);
    let bar_height = Size::Regular.height();
    let height = (ui.available_height() - bar_height - GAP).max(40.0);
    let width = ui.available_width();
    ui.add_enabled_ui(free, |ui| {
        let (area, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
        ui.painter().rect_filled(area, 0.0, Color32::BLACK);
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let shown = egui::ScrollArea::vertical()
            .id_salt("text-cue")
            .auto_shrink(false)
            .show(&mut inside, |ui| editor(ui, view, chosen, &now, zoom, area));
        crate::ui::typing::own_area(ui.ctx(), shown.inner, area);
    });
    ui.add_space(GAP);
    bar(ui, view, chosen, &now, free);
}

/// The preview zoom as a factor.
fn zoom(view: &View<'_>) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    match view.win.inspector.text_zoom {
        0 => 1.0,
        z => z as f32 / 100.0,
    }
}

/// The editing area: wrapped at the cue's width (centred) or at its own, four points in.
fn editor(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: &TextStyle,
    zoom: f32,
    area: Rect,
) -> egui::Id {
    #[allow(clippy::cast_possible_truncation)]
    let size = ((now.font_size as f32) * zoom).clamp(1.0, MOST_SHOWN);
    let ink = colour(&now.text_colour);
    let behind = now.background.as_deref().map(colour);
    let (font, lines) = crate::ui::cue_fonts::face_and_lines(ui.ctx(), &now.font, size);
    // A line as tall as the stage makes it, its first baseline where the stage puts it.
    let natural = lines.map(|l| l.height * size);
    #[allow(clippy::cast_possible_truncation)]
    let available = (area.width() - SCROLLER).max(20.0);
    // As the Mac's text view: a width set is the picture's, centred; else the area's less its
    // insets and line padding.
    #[allow(clippy::cast_possible_truncation)]
    let (left, wrap) = match now.width.filter(|w| *w >= 1.0) {
        Some(w) => {
            let picture = ((w.round() as f32) * zoom).min(available - 2.0 * INSET);
            (((available - picture) / 2.0).floor().max(INSET), picture)
        }
        None => (
            INSET + PADDING,
            (available - 2.0 * (INSET + PADDING)).max(20.0),
        ),
    };
    let (halign, justify) = match now.align {
        TextAlign::Left | TextAlign::Invalid => (Align::LEFT, false),
        TextAlign::Justified => (Align::LEFT, true),
        TextAlign::Centre => (Align::Center, false),
        TextAlign::Right => (Align::RIGHT, false),
    };
    let line_spacing = now.line_spacing as f32;
    let own = ui.fonts_mut(|f| f.row_height(&font));
    let lead = first_line_drop(
        own,
        natural,
        lines.map_or(0.0, |l| l.drop * size),
        line_spacing,
    );
    let mut layouter = move |ui: &Ui, text: &dyn TextBuffer, wrap_width: f32| -> Arc<Galley> {
        let mut job = LayoutJob::single_section(
            text.as_str().to_owned(),
            TextFormat {
                font_id: font.clone(),
                color: ink,
                background: behind.unwrap_or(Color32::TRANSPARENT),
                line_height: Some(
                    natural.unwrap_or_else(|| ui.fonts_mut(|f| f.row_height(&font))) * line_spacing,
                ),
                ..TextFormat::default()
            },
        );
        job.wrap.max_width = wrap_width;
        job.halign = halign;
        job.keep_trailing_whitespace = true;
        job.justify = justify;
        ui.painter().layout_job(job)
    };
    ui.add_space(INSET + lead);
    let typed = ui.horizontal_top(|ui| {
        ui.add_space(left);
        typed_in(
            ui,
            view,
            chosen,
            strings::TEXT_FIELD,
            |c| style(c).map(|s| s.text.clone()).unwrap_or_default(),
            text_command,
            |ui, text, id, mixed| {
                let mut edit = TextEdit::multiline(text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Vec2::ZERO)
                    .desired_width(wrap)
                    .align(egui::Align2([halign, Align::TOP]))
                    .min_size(vec2(wrap, (area.height() - 8.0).max(0.0)))
                    .layouter(&mut layouter);
                if mixed {
                    edit = edit.hint_text(strings::MIXED);
                }
                ui.add(edit)
            },
        )
    });
    // The words are on the stage as they are typed.
    if typed.inner.changed() {
        let join = format!("text-typing:{}", chosen.key);
        send_as_typed(view, chosen, strings::TEXT_FIELD, join, words_command);
    }
    typed.inner.id
}

/// The text typed whatever the cue has now: its styled parts kept where they were not typed over.
fn words_command(cue: &Cue, text: &str) -> Option<Command> {
    let old = style(cue)?;
    let runs = basics::restyle(&old.runs, &old.text, text);
    let mut value = serde_json::Map::new();
    value.insert("text".to_owned(), text.into());
    value.insert("runs".to_owned(), serde_json::to_value(runs).ok()?);
    Some(cues::set(cue.id, CueProperty::KindFields { value }))
}

/// How far below the top of its first row egui must start the text for its first baseline to
/// fall where the stage's does. egui centres the glyphs of a row taller or shorter than its font's
/// own; the stage puts what the spacing adds or takes above them, and its baseline is the face's
/// Windows ascent below that, `drop` below egui's. A spacing under 1 makes the picture taller by
/// what it takes off, so the first line starts lower by as much.
fn first_line_drop(own: f32, natural: Option<f32>, drop: f32, spacing: f32) -> f32 {
    let natural = natural.unwrap_or(own);
    let line = natural * spacing;
    let pad = if spacing < 1.0 {
        (1.0 - spacing) * natural
    } else {
        0.0
    };
    (pad + line - natural + drop - (line - own) / 2.0).max(0.0)
}

fn text_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let same = style(cue).is_none_or(|old| old.text == text);
    Ok(if same { None } else { words_command(cue, text) })
}

fn small_label(ui: &mut Ui, look: &Look, text: &str) {
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
}

fn bar(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &TextStyle, free: bool) {
    let look = view.look;
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.set_min_height(Size::Regular.height());
        let left = ui.add_enabled_ui(free, |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            font_button(ui, view, chosen);
            wells(ui, view, chosen, now);
            alignments(ui, view, chosen);
            small_label(ui, &look, strings::TEXT_WIDTH);
            entry(
                ui,
                view,
                chosen,
                strings::TEXT_WIDTH,
                |c| {
                    style(c)
                        .and_then(|s| s.width)
                        .map(geometry::number)
                        .unwrap_or_default()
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
                Entry::new(76.0).small().centred().hint(strings::AUTO_WIDTH),
            );
            let size = picture_size(ui.painter(), &view.doc.store, chosen.first()).map_or_else(
                || strings::PICTURE_SIZE_INVALID.to_owned(),
                |(w, h)| strings::picture_size(w, h),
            );
            ctl::label(ui, &size, ctl::font(Size::Small), look.label_dim, None);
        });
        let right = ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            // The zoom is a view only: it works in Show Mode too.
            let now_zoom = match view.win.inspector.text_zoom {
                0 => 100,
                z => z,
            };
            let items: Vec<(u32, String)> = ZOOMS.iter().map(|z| (*z, format!("{z}%"))).collect();
            let fit = ctl::text_width(ui, "100%", Size::Small).ceil() + 40.0;
            if let Some(z) = pick_sized(
                ui,
                strings::TEXT_PREVIEW,
                fit,
                Size::Small,
                Some(&now_zoom),
                &items,
            ) {
                view.win.inspector.text_zoom = z;
            }
            small_label(ui, &look, strings::TEXT_PREVIEW);
            ui.add_enabled_ui(free, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                let step = ctl::stepper(ui, "text-spacing-step", strings::LINE_SPACING);
                if step != 0 {
                    let to = ((now.line_spacing + 0.1 * f64::from(step)) * 10.0).round() / 10.0;
                    let to = to.clamp(MIN_LINE_SPACING, MAX_LINE_SPACING);
                    change(
                        view,
                        chosen,
                        Some(format!("text-spacing:{}", chosen.key)),
                        |kind| {
                            if let CueKind::Text { style, .. } = kind {
                                style.line_spacing = to;
                            }
                        },
                    );
                }
                entry(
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
                    Entry::new(44.0).small().centred(),
                );
                small_label(ui, &look, strings::LINE_SPACING);
            });
        });
        egui::Rangef::new(
            left.response.rect.right() + GAP,
            right.response.rect.left() - GAP,
        )
    });
    let (bar, room) = (row.response.rect, row.inner);
    font_note(ui, &look, &view.doc.store, chosen.first(), bar, room);
}

/// The picture's size: as wide as the width, or as its longest line drawn in the cue's font, as
/// the stage host lays it out; as tall as its lines. None past what a stage plays. Measured at a
/// middling size and scaled, so a huge font is never drawn here to be measured.
pub(super) fn picture_size(
    painter: &egui::Painter,
    store: &Store,
    cue: &Cue,
) -> Option<(u32, u32)> {
    const MEASURE: f32 = 72.0;
    let (mut w, h) = super::geometry::picture_size(store, cue)?;
    if let Some(style) = style(cue).filter(|s| s.width.is_none()) {
        let font = face(painter.ctx(), &style.font, MEASURE);
        let widest = style
            .text
            .lines()
            .map(|line| {
                painter
                    .layout_no_wrap(line.to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max);
        let scaled = f64::from(widest) * style.font_size / f64::from(MEASURE);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            w = scaled.ceil().clamp(1.0, f64::from(u32::MAX)) as u32;
        }
    }
    openlab_core::video_probe::picture_size_plays(w, h).then_some((w, h))
}

/// The orange note in the bar's room between `left` and `right` when a font of the cue is not
/// on this computer, as the stage host found: cut at its end, whole in its tip.
fn font_note(ui: &mut Ui, look: &Look, store: &Store, cue: &Cue, row: Rect, x: egui::Rangef) {
    let missing = store.problems(cue.id).iter().find_map(|p| match p {
        WireProblem::MissingFont { font } => Some(font),
        _ => None,
    });
    let Some(font) = missing.filter(|_| x.span() > 0.0) else {
        return;
    };
    let said = strings::font_missing(font);
    let line = Size::Small.line();
    let at = Rect::from_x_y_ranges(
        x,
        egui::Rangef::new(row.center().y - line / 2.0, row.center().y + line / 2.0),
    );
    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at));
    let small = ctl::font(Size::Small);
    ctl::label(&mut cell, &said, small, look.orange, Some(x.span())).on_hover_text(&said);
}

/// The font button: the font's name and size, in a little window under it (the system has no
/// font panel to open).
fn font_button(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let response = ctl::Button::new(strings::FONT_BUTTON)
        .bezel(ctl::Bezel::Textured)
        .show(ui)
        .on_hover_text(strings::FONT_CHOOSER);
    ctl::popover(&response).show(|ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let look = Look::from(&*ui);
            small_label(ui, &look, strings::FONT);
            entry(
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
                Entry::new(160.0).small(),
            );
            entry(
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
                    let v =
                        number_in(text, MIN_FONT_SIZE, MAX_FONT_SIZE, strings::RANGE_FONT_SIZE)?;
                    Ok(restyle(cue, |s| s.font_size = v))
                },
                Entry::new(50.0).small().centred(),
            );
        });
    });
}

/// The text and background colour wells and the background's clear button.
fn wells(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &TextStyle) {
    let ink = colour(&now.text_colour);
    if let Some(picked) = well(ui, ink, strings::TEXT_COLOUR) {
        let text = hex(picked);
        change(
            view,
            chosen,
            Some(format!("text-colour:{}", chosen.key)),
            |kind| {
                if let CueKind::Text { style, .. } = kind {
                    style.text_colour.clone_from(&text);
                }
            },
        );
    }
    let ground = now.background.as_deref().map_or(Color32::BLACK, colour);
    if let Some(picked) = well(ui, ground, strings::BACKGROUND) {
        let text = hex(picked);
        change(
            view,
            chosen,
            Some(format!("text-background:{}", chosen.key)),
            |kind| {
                if let CueKind::Text { style, .. } = kind {
                    style.background = Some(text.clone());
                }
            },
        );
    }
    let clear = ui
        .add_enabled_ui(now.background.is_some(), |ui| {
            ctl::Button::icon("field-clear", strings::NO_BACKGROUND)
                .bezel(ctl::Bezel::Borderless)
                .width(16.0)
                .height(Size::Regular.field_height())
                .show(ui)
                .on_hover_text(strings::NO_BACKGROUND)
        })
        .inner;
    if clear.clicked() {
        change(view, chosen, None, |kind| {
            if let CueKind::Text { style, .. } = kind {
                style.background = None;
            }
        });
    }
}

/// A colour well whose click opens a colour picker under it: the colour picked, if one was.
pub fn well(ui: &mut Ui, now: Color32, name: &str) -> Option<Color32> {
    let response = ctl::colour_well(ui, now, name).on_hover_text(name);
    ctl::popover(&response)
        .show(|ui| {
            let mut picked = now;
            egui::color_picker::color_picker_color32(
                ui,
                &mut picked,
                egui::color_picker::Alpha::Opaque,
            )
            .then_some(picked)
        })
        .and_then(|inner| inner.inner)
}

/// The four alignments, one segmented control of glyphs.
fn alignments(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let now = chosen.same(|c| style(c).map(|s| s.align)).flatten();
    let parts: Vec<ctl::Segment<'_>> = ALIGNS
        .iter()
        .map(|a| ctl::Segment::named("", strings::text_align(*a)))
        .collect();
    let at = now.and_then(|n| ALIGNS.iter().position(|a| *a == n));
    let drawn = ui.scope(|ui| {
        ctl::segments(
            ui,
            "text-align",
            &parts,
            at,
            Size::Regular,
            Some(ALIGN_WIDTH),
        )
    });
    let look = Look::from(&*ui);
    let ink = ctl::ink(&look, ui.is_enabled());
    let rect = drawn.response.rect;
    for (i, align) in ALIGNS.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let left = rect.left() + i as f32 * (ALIGN_WIDTH + 1.0);
        let cell = Rect::from_min_size(pos2(left, rect.top()), vec2(ALIGN_WIDTH, rect.height()));
        glyph(ui, cell, *align, ink);
    }
    if let Some(i) = drawn.inner
        && let Some(align) = ALIGNS.get(i).copied()
        && now != Some(align)
    {
        change(view, chosen, None, |kind| {
            if let CueKind::Text { style, .. } = kind {
                style.align = align;
            }
        });
    }
}

/// An alignment's glyph: four lines, long and short, set to that side.
fn glyph(ui: &Ui, cell: Rect, align: TextAlign, ink: Color32) {
    let painter = ui.painter();
    let full = 13.0;
    let short = 8.0;
    let centre = cell.center();
    for (i, y) in [-4.5_f32, -1.5, 1.5, 4.5].iter().enumerate() {
        let long = i % 2 == 0 || align == TextAlign::Justified;
        let len = if long { full } else { short };
        let left = centre.x - full / 2.0;
        let x0 = match align {
            TextAlign::Left | TextAlign::Justified | TextAlign::Invalid => left,
            TextAlign::Centre => centre.x - len / 2.0,
            TextAlign::Right => left + full - len,
        };
        let yy = (centre.y + y).round() + 0.5;
        painter.line_segment([pos2(x0, yy), pos2(x0 + len, yy)], Stroke::new(1.0, ink));
    }
}

#[cfg(test)]
mod tests {
    use super::first_line_drop;

    /// Where the stage's first baseline falls below the editor's top, and where egui's does once
    /// the text starts `lead` lower: egui centres its glyphs in a row `line` tall.
    fn baselines(own: f32, natural: f32, drop: f32, spacing: f32) -> (f32, f32) {
        let ascent = 0.77 * own / 1.2;
        let line = natural * spacing;
        let pad = (1.0 - spacing).max(0.0) * natural;
        let stage = pad + line - natural + ascent + drop;
        let lead = first_line_drop(own, Some(natural), drop, spacing);
        (stage, lead + (line - own) / 2.0 + ascent)
    }

    #[test]
    fn the_first_line_sits_where_the_stage_puts_it_at_any_spacing() {
        // Helvetica Bold at 72: egui's row 86.4, the stage's line 86, its baseline 13.5 lower.
        for spacing in [0.5, 1.0, 1.25, 3.0] {
            let (stage, drawn) = baselines(86.4, 86.0, 13.5, spacing);
            assert!((stage - drawn).abs() < 0.01, "{spacing}: {stage} {drawn}");
        }
        // A face whose lines are not known is drawn as egui lays it out.
        assert_eq!(first_line_drop(40.0, None, 0.0, 1.0), 0.0);
    }
}
