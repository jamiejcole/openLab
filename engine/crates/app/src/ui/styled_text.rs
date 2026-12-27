// SPDX-License-Identifier: GPL-3.0-or-later

//! Text with styled parts laid out to be drawn: each part in its own face, size and colours, the
//! parts of a line on one baseline. The parts come from a show file, so what they ask for is
//! bounded: a few faces and sizes a text, no letter larger than the largest shown.

use std::sync::Arc;

use eframe::egui::{
    Align, Color32, Context, FontId, Galley, Stroke, Ui,
    text::{LayoutJob, LayoutSection, TextFormat, TextWrapping},
};
use openlab_core::{TextRun, TextStyle, parse_text_colour};

use super::cue_fonts::{self, Lines};
use super::theme;
use crate::styled::{NOTES_SIZE, Words};

/// The largest size any text is drawn at, however large the font and zoom.
pub const MOST_SHOWN: f32 = 288.0;
/// Faces one text is drawn in; parts in any other are in its own.
const MOST_FACES: usize = 8;
/// Sizes one text is drawn at; past them all its parts are at the nearest of [`STEPS`], or the
/// letters drawn would fill the font atlas again every frame.
const MOST_SIZES: usize = 24;
const STEPS: [f32; 12] = [
    1.0, 4.0, 8.0, 11.0, 13.0, 18.0, 24.0, 36.0, 60.0, 100.0, 170.0, MOST_SHOWN,
];

/// How a text is drawn where a part says nothing else.
#[derive(Clone, Debug)]
pub struct Draw {
    /// Its font's name; none: the system's.
    name: Option<String>,
    pub font: FontId,
    lines: Option<Lines>,
    /// How large a stored size of one is drawn.
    scale: f32,
    pub ink: Color32,
    pub behind: Option<Color32>,
    pub spacing: f32,
    pub halign: Align,
    pub justify: bool,
}

/// A face at a size, and where it puts its letters: its line's height, egui's own row for it and
/// its ascent in that.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
    line: f32,
    row: f32,
    ascent: f32,
}

/// One part: its bytes, its look and its place on a line.
struct Piece {
    end: usize,
    format: TextFormat,
    metrics: Metrics,
}

impl Draw {
    /// Notes, whose own size is drawn `size` points large.
    #[allow(clippy::cast_possible_truncation)]
    pub fn notes(size: f32, ink: Color32) -> Self {
        Self {
            name: None,
            font: FontId::proportional(size),
            lines: None,
            scale: size / NOTES_SIZE as f32,
            ink,
            behind: None,
            spacing: 1.0,
            halign: Align::LEFT,
            justify: false,
        }
    }

    /// A Text cue's words, `scale` points a pixel.
    #[allow(clippy::cast_possible_truncation)]
    pub fn cue(ctx: &Context, style: &TextStyle, scale: f32) -> Self {
        let size = (style.font_size as f32 * scale).clamp(1.0, MOST_SHOWN);
        let (font, lines) = cue_fonts::face_and_lines(ctx, &style.font, size);
        Self {
            name: Some(style.font.clone()),
            font,
            lines,
            scale,
            ink: colour(Some(&style.text_colour)).unwrap_or(Color32::WHITE),
            behind: colour(style.background.as_ref()),
            spacing: style.line_spacing as f32,
            halign: Align::LEFT,
            justify: false,
        }
    }

    /// A line's height at a spacing of 1; none: egui's row for the font.
    pub fn natural(&self) -> Option<f32> {
        self.lines.map(|l| l.height * self.font.size)
    }

    /// How far the stage's baseline is below egui's.
    pub fn drop(&self) -> f32 {
        self.lines.map_or(0.0, |l| l.drop * self.font.size)
    }

    pub fn galley(&self, ui: &Ui, words: &Words, wrap: f32) -> Arc<Galley> {
        let mut job = self.job(ui.ctx(), words);
        job.wrap = TextWrapping::wrap_at_width(wrap);
        ui.painter().layout_job(job)
    }

    /// The words laid out unwrapped, for whoever sets the width.
    pub fn job(&self, ctx: &Context, words: &Words) -> LayoutJob {
        let own = self.metrics(ctx, &self.font, self.lines);
        let own_format = TextFormat {
            font_id: self.font.clone(),
            color: self.ink,
            background: self.behind.unwrap_or(Color32::TRANSPARENT),
            line_height: Some(own.line),
            ..TextFormat::default()
        };
        let mut job = if words.runs.is_empty() {
            LayoutJob::single_section(words.text.clone(), own_format)
        } else {
            LayoutJob {
                sections: sections(&words.text, &self.pieces(ctx, words, &own_format, own)),
                text: words.text.clone(),
                break_on_newline: true,
                ..LayoutJob::default()
            }
        };
        job.halign = self.halign;
        job.justify = self.justify;
        job.keep_trailing_whitespace = true;
        job
    }

    fn metrics(&self, ctx: &Context, font: &FontId, lines: Option<Lines>) -> Metrics {
        let row = ctx.fonts_mut(|f| f.row_height(font));
        let ascent = ctx
            .fonts_mut(|f| f.layout_no_wrap("x".to_owned(), font.clone(), Color32::WHITE))
            .rows
            .first()
            .and_then(|row| row.glyphs.first().map(|g| g.font_ascent))
            .unwrap_or(row);
        Metrics {
            line: lines.map_or(row, |l| l.height * font.size) * self.spacing,
            row,
            ascent,
        }
    }

    fn pieces(
        &self,
        ctx: &Context,
        words: &Words,
        own_format: &TextFormat,
        own: Metrics,
    ) -> Vec<Piece> {
        let stretches = words.stretches(0, words.units());
        let sizes = self.sizes(&stretches);
        let mut named: Vec<String> = Vec::new();
        let mut known: Vec<(FontId, Option<Lines>, Metrics)> = Vec::new();
        let mut chars = words.text.char_indices();
        let (mut unit, mut byte) = (0_u32, 0_usize);
        let mut out = Vec::with_capacity(stretches.len());
        for (run, size) in stretches.iter().zip(sizes) {
            let to = run.start.saturating_add(run.length);
            while unit < to {
                let Some((at, c)) = chars.next() else { break };
                byte = at + c.len_utf8();
                unit += if c.len_utf16() == 2 { 2 } else { 1 };
            }
            let own_face = run.font.is_none() && !run.bold && !run.italic;
            #[allow(clippy::float_cmp)]
            let (font, lines, slanted) = if own_face && size == self.font.size {
                (self.font.clone(), self.lines, false)
            } else {
                self.face(ctx, run, size, &mut named)
            };
            let metrics = match known.iter().find(|(f, l, _)| *f == font && *l == lines) {
                Some((.., m)) => *m,
                None if font == self.font => own,
                None => {
                    let m = self.metrics(ctx, &font, lines);
                    known.push((font.clone(), lines, m));
                    m
                }
            };
            let ink = colour(run.colour.as_ref()).unwrap_or(self.ink);
            out.push(Piece {
                end: byte,
                format: TextFormat {
                    color: ink,
                    background: colour(run.background.as_ref()).unwrap_or(own_format.background),
                    italics: slanted,
                    underline: if run.underline {
                        Stroke::new((font.size / 13.0).max(1.0), ink)
                    } else {
                        Stroke::NONE
                    },
                    font_id: font,
                    line_height: Some(metrics.line),
                    ..TextFormat::default()
                },
                metrics,
            });
        }
        out
    }

    /// The size each stretch is drawn at.
    fn sizes(&self, stretches: &[TextRun]) -> Vec<f32> {
        #[allow(clippy::cast_possible_truncation)]
        let mut sizes: Vec<f32> = stretches
            .iter()
            .map(|r| match r.font_size {
                Some(s) => (s as f32 * self.scale).clamp(1.0, MOST_SHOWN),
                None => self.font.size,
            })
            .collect();
        let mut distinct: Vec<u32> = sizes.iter().map(|s| s.to_bits()).collect();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() > MOST_SIZES {
            for size in &mut sizes {
                let mut steps = STEPS.into_iter();
                *size = steps.find(|s| *s >= *size).unwrap_or(MOST_SHOWN);
            }
        }
        sizes
    }

    /// The face of a part, where its lines fall, and whether it is slanted by the drawing for
    /// want of an italic face.
    fn face(
        &self,
        ctx: &Context,
        run: &TextRun,
        size: f32,
        named: &mut Vec<String>,
    ) -> (FontId, Option<Lines>, bool) {
        let mut slanted = run.italic;
        let mut wanted = run.font.as_deref().or(self.name.as_deref());
        let other;
        if let (Some(name), true) = (wanted, run.bold || run.italic) {
            let sibling = cue_fonts::sibling(ctx, name, |(bold, italic)| {
                (bold || run.bold, italic || run.italic)
            });
            if let Some(sibling) = sibling {
                slanted = false;
                other = sibling;
                wanted = Some(&other);
            }
        }
        if let Some(name) = wanted {
            let room = named.len() < MOST_FACES;
            if !named.iter().any(|n| n == name) && room {
                named.push(name.to_owned());
            }
            if named.iter().any(|n| n == name)
                && let Some((font, lines)) = cue_fonts::loaded(ctx, name, size)
            {
                return (font, lines, slanted);
            }
        }
        // The text's own family stands in for a face this computer lacks.
        if let Some(own) = &self.name {
            let (font, lines) = cue_fonts::face_and_lines(ctx, own, size);
            return (font, lines, slanted);
        }
        let font = if run.bold {
            theme::bold(size)
        } else {
            FontId::proportional(size)
        };
        (font, None, run.italic)
    }
}

fn colour(text: Option<&String>) -> Option<Color32> {
    text.and_then(|t| parse_text_colour(t))
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
}

/// The parts as egui lays them out. It centres each part's letters in the line height that part
/// asks for, at the foot of the row: in each paragraph the line heights are made such that all
/// its letters stand on one line, the largest keeping its own.
fn sections(text: &str, pieces: &[Piece]) -> Vec<LayoutSection> {
    let mut out: Vec<LayoutSection> = Vec::with_capacity(pieces.len() * 2);
    let mut put = |start: usize, end: usize, format: TextFormat| match out.last_mut() {
        Some(last) if last.format == format => last.byte_range.end = end.into(),
        _ => out.push(LayoutSection {
            leading_space: 0.0,
            wrap_indent: 0.0,
            byte_range: start.into()..end.into(),
            format,
        }),
    };
    let one = pieces.windows(2).all(|p| match p {
        [a, b] => a.metrics == b.metrics,
        _ => true,
    });
    let below = |m: &Metrics| f32::midpoint(m.line, m.row) - m.ascent;
    let mut start = 0;
    let mut first = 0;
    for line in text.split_inclusive('\n') {
        if one {
            break;
        }
        let end = start + line.len();
        let mut last = first;
        while pieces.get(last).is_some_and(|p| p.end < end) {
            last += 1;
        }
        let here = pieces.get(first..=last).unwrap_or_default();
        let foot = here.iter().map(|p| below(&p.metrics)).fold(0.0, f32::max);
        let mut at = start;
        for piece in here {
            let to = piece.end.min(end);
            if to > at {
                let m = &piece.metrics;
                let mut format = piece.format.clone();
                format.line_height = Some(2.0 * (foot + m.ascent) - m.row);
                put(at, to, format);
                at = to;
            }
        }
        first = if pieces.get(last).is_some_and(|p| p.end == end) {
            last + 1
        } else {
            last
        };
        start = end;
    }
    if one {
        for piece in pieces {
            if piece.end > start {
                put(start, piece.end, piece.format.clone());
                start = piece.end;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    fn run(start: u32, length: u32) -> TextRun {
        TextRun {
            start,
            length,
            ..TextRun::default()
        }
    }

    fn app() -> Context {
        let ctx = Context::default();
        assert!(theme::install(&ctx), "no system font could be read");
        ctx
    }

    fn frame<T>(ctx: &Context, look: impl Fn(&Ui) -> T) -> T {
        let mut got = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| got = Some(look(ui)));
        out.textures_delta.clear();
        got.unwrap()
    }

    /// Letters of three sizes stand on one line, and the text's own size alone is laid out as
    /// it always was.
    #[test]
    fn letters_of_several_sizes_stand_on_one_line() {
        let ctx = app();
        let mut words = Words::new("small LARGE tiny\nsmall", &[run(6, 5), run(12, 4)]);
        words.runs[0].font_size = Some(40.0);
        words.runs[1].font_size = Some(7.0);
        let draw = Draw::notes(13.0, Color32::WHITE);
        let galley = frame(&ctx, |ui| draw.galley(ui, &words, 1000.0));
        assert_eq!(galley.rows.len(), 2);
        let feet: Vec<f32> = galley.rows[0].glyphs.iter().map(|g| g.pos.y).collect();
        let (low, high) = feet
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), y| (a.min(*y), b.max(*y)));
        assert!(high - low < 0.6, "{feet:?}");
        assert!(galley.rows[0].height() > 2.0 * galley.rows[1].height());
        let plain = Words::new("small", &[]);
        let alone = frame(&ctx, |ui| draw.galley(ui, &plain, 1000.0));
        assert!((alone.rows[0].height() - galley.rows[1].height()).abs() < 0.6);
    }

    /// What a damaged or hostile file can ask for: parts past the end or inside a character,
    /// a thousand sizes, names of no font, colours that are none, controls and marks that turn
    /// the text round. Nothing panics and the letters drawn stay few enough to keep.
    #[test]
    fn hostile_parts_are_drawn_without_harm() {
        let ctx = app();
        let text: String = "a\u{202e}\u{1f600}\u{0}\u{7}e\u{301}\r\n\t\u{5d0}".repeat(400);
        let runs: Vec<TextRun> = (0..1024_u32)
            .map(|i| TextRun {
                font: Some(format!("No-Such-{i}")),
                font_size: Some(f64::from(i) * 7.3 - 5.0),
                bold: i % 2 == 0,
                italic: i % 3 == 0,
                underline: true,
                colour: Some("#zz".into()),
                background: Some("#ff".into()),
                ..run(i * 11, if i % 5 == 0 { u32::MAX } else { 7 })
            })
            .collect();
        let words = Words::new(text.as_str(), &runs);
        for scale in [0.01, 1.0, 30.0] {
            let draw = Draw::notes(13.0 * scale, Color32::WHITE);
            let galley = frame(&ctx, |ui| draw.galley(ui, &words, 200.0));
            assert_eq!(galley.text(), text);
            let job = frame(&ctx, |ui| draw.job(ui.ctx(), &words));
            let mut sizes: Vec<u32> = (job.sections.iter())
                .map(|s| s.format.font_id.size.to_bits())
                .collect();
            sizes.sort_unstable();
            sizes.dedup();
            assert!(sizes.len() <= STEPS.len() + 1, "{}", sizes.len());
        }
    }

    /// 100,000 characters in as many parts as a text holds ask egui for no more sections than
    /// the parts make, however many lines there are: what a frame costs follows the text alone.
    #[test]
    fn a_long_styled_note_is_laid_out_in_as_many_sections_as_its_parts_make() {
        let ctx = app();
        let text = "n\n".repeat(50_000);
        let mut runs: Vec<TextRun> = (0..1024).map(|i| run(i * 97, 40)).collect();
        for (i, r) in (0_u8..).zip(runs.iter_mut().take(200)) {
            r.font_size = Some(f64::from(i % 9) + 9.0);
        }
        runs.iter_mut().for_each(|r| r.underline = true);
        let words = Words::new(text.as_str(), &runs);
        let draw = Draw::notes(13.0, Color32::WHITE);
        let job = frame(&ctx, |ui| draw.job(ui.ctx(), &words));
        assert!(
            job.sections.len() <= 4 * runs.len(),
            "{}",
            job.sections.len()
        );
    }
}
