// SPDX-License-Identifier: GPL-3.0-or-later

//! A Text cue's text and style (CT-05; QLab 5 manual pp. 222-224): the words, one font at one
//! size, colours, alignment, width and line spacing. The stage host draws them into a picture
//! (docs/protocol.md, "Stage host link"), which then sits on the stage as a Video cue's does
//! (`video_geometry`).
//!
//! Stored in the Text cue's kind (file format §5); a field missing from a file is its default.
//! Colours and alignment are read leniently: a value that is not one of ours is a warning and
//! its default, never a refused file ([`TextStyle::repair`]).
//!
//! Parts of the text may be styled apart from the rest ([`TextRun`]; QLab 5 manual p. 223: one
//! Text cue holds several styles): each run names a range of the text and only what differs from
//! the cue's own style. A cue's notes are styled the same way (`Cue::notes_runs`).

use serde::{Deserialize, Serialize};

use crate::video_probe::{MAX_VIDEO_PIXELS, picture_size_plays};

/// Longest text of a Text cue, in bytes.
pub const MAX_TEXT_CUE_BYTES: usize = 32 * 1024;
/// Longest font name (a PostScript name), in bytes.
pub const MAX_FONT_NAME_BYTES: usize = 256;
/// Smallest and largest font size, in pixels.
pub const MIN_FONT_SIZE: f64 = 1.0;
pub const MAX_FONT_SIZE: f64 = 1000.0;
/// Widest width a Text cue may be given, in pixels. Far beyond any picture that can be drawn:
/// a width past [`MAX_VIDEO_PIXELS`] is accepted and marks the cue broken ("invalid size"), as
/// QLab 5 does (manual p. 224), so the operator sees why and fixes it.
pub const MAX_TEXT_WIDTH: f64 = 10_000_000.0;
/// Smallest and largest line spacing (a multiple of the font's own line height).
pub const MIN_LINE_SPACING: f64 = 0.1;
pub const MAX_LINE_SPACING: f64 = 10.0;
/// What a new Text cue says, in the font and size QLab 5 shows it in (manual p. 222).
pub const DEFAULT_TEXT: &str = "Text";
pub const DEFAULT_FONT: &str = "Helvetica-Bold";
pub const DEFAULT_FONT_SIZE: f64 = 72.0;
pub const DEFAULT_TEXT_COLOUR: &str = "#ffffff";
/// Most styled runs one text holds (a Text cue's text, or a cue's notes).
pub const MAX_TEXT_RUNS: usize = 1024;
/// Most lines of text counted when the size is checked without drawing (a bound, not a limit).
const MAX_LINES_COUNTED: usize = 1 << 20;

/// How the lines sit inside the picture's width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    Left,
    #[default]
    Centre,
    Justified,
    Right,
    /// What a file holds that is none of the above; [`TextStyle::repair`] makes it the
    /// default. Written as a name that reads back as this, so writing never fails.
    #[serde(other)]
    Invalid,
}

/// A Text cue's text and style, stored as fields of its kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextStyle {
    pub text: String,
    /// The font's PostScript name, kept as chosen even where this machine does not have it.
    pub font: String,
    /// Pixels, [`MIN_FONT_SIZE`] to [`MAX_FONT_SIZE`].
    pub font_size: f64,
    /// `#rrggbb`.
    pub text_colour: String,
    /// `#rrggbb` behind the text; `None`: transparent, so the stage's own black shows through.
    pub background: Option<String>,
    pub align: TextAlign,
    /// Width of the picture in pixels (lines wrap inside it); `None`: as wide as the text.
    pub width: Option<f64>,
    /// A multiple of the font's line height, [`MIN_LINE_SPACING`] to [`MAX_LINE_SPACING`].
    pub line_spacing: f64,
    /// Parts of the text styled apart from the rest, in order; none: all in the style above.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TextRun>,
}

/// A part of a text styled apart from the rest: the range `start` to `start + length`, counted
/// in UTF-16 code units (as the app's and the stage host's text system counts), and what in it
/// differs from the text's own style. A field left out is the text's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextRun {
    pub start: u32,
    pub length: u32,
    /// The font's PostScript name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// [`MIN_FONT_SIZE`] to [`MAX_FONT_SIZE`]: pixels in a Text cue, points in notes (at the
    /// notes' standard size; a bigger notes field scales it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    /// Made bold and italic by the font's own family, on top of `font` (for a font that has no
    /// PostScript name of its own to store, such as the system's).
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub underline: bool,
    /// `#rrggbb`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    /// `#rrggbb` behind the characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl TextRun {
    /// Puts each field within its limit (a size beyond its range at its end, not finite: none;
    /// a font name or colour that is not valid: none). Returns whether anything changed.
    fn repair_fields(&mut self) -> bool {
        let mut changed = false;
        if self
            .font
            .as_deref()
            .is_some_and(|f| font_name_problem(f).is_some())
        {
            self.font = None;
            changed = true;
        }
        if let Some(size) = self.font_size
            && !(size.is_finite() && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size))
        {
            self.font_size = size
                .is_finite()
                .then(|| size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE));
            changed = true;
        }
        for colour in [&mut self.colour, &mut self.background] {
            if colour
                .as_deref()
                .is_some_and(|c| parse_text_colour(c).is_none())
            {
                *colour = None;
                changed = true;
            }
        }
        changed
    }

    /// Styles nothing apart from the text's own.
    fn is_plain(&self) -> bool {
        self.font.is_none()
            && self.font_size.is_none()
            && !self.bold
            && !self.italic
            && !self.underline
            && self.colour.is_none()
            && self.background.is_none()
    }
}

/// Where each character of a text starts, and where it ends, counted in UTF-16 units.
pub(crate) struct Utf16Bounds(Vec<u64>);

impl Utf16Bounds {
    pub(crate) fn of(text: &str) -> Self {
        let mut bounds = Vec::with_capacity(text.len() + 1);
        let mut at = 0u64;
        for c in text.chars() {
            bounds.push(at);
            at += c.len_utf16() as u64;
        }
        bounds.push(at);
        Self(bounds)
    }

    /// `p` is where a character starts or the text ends.
    pub(crate) fn is_bound(&self, p: u64) -> bool {
        self.0.binary_search(&p).is_ok()
    }

    /// Ranges (start, length) in order, none empty or overlapping the one before, each between
    /// characters inside the text.
    pub(crate) fn fit(&self, ranges: impl Iterator<Item = (u32, u32)>) -> bool {
        let mut end = 0u64;
        for (start, length) in ranges {
            let (start, stop) = (u64::from(start), u64::from(start) + u64::from(length));
            if length == 0 || start < end || !self.is_bound(start) || !self.is_bound(stop) {
                return false;
            }
            end = stop;
        }
        true
    }
}

/// Puts `runs` of `text` within their limits: at most [`MAX_TEXT_RUNS`]; each field valid
/// ([`TextRun`]); and, dropped, a run that is empty, styles nothing, reaches past the text,
/// starts or ends inside a character, or starts before the one before it ends. Returns whether
/// anything changed. Never panics, whatever the numbers.
pub fn repair_runs(text: &str, runs: &mut Vec<TextRun>) -> bool {
    if runs.is_empty() {
        return false;
    }
    let mut changed = false;
    if runs.len() > MAX_TEXT_RUNS {
        runs.truncate(MAX_TEXT_RUNS);
        changed = true;
    }
    let bounds = Utf16Bounds::of(text);
    let mut end = 0u64;
    let before = runs.len();
    runs.retain_mut(|run| {
        changed |= run.repair_fields();
        let start = u64::from(run.start);
        let stop = start + u64::from(run.length);
        let keep = run.length > 0
            && !run.is_plain()
            && start >= end
            && bounds.is_bound(start)
            && bounds.is_bound(stop);
        if keep {
            end = stop;
        }
        keep
    });
    changed || runs.len() != before
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            text: DEFAULT_TEXT.to_owned(),
            font: DEFAULT_FONT.to_owned(),
            font_size: DEFAULT_FONT_SIZE,
            text_colour: DEFAULT_TEXT_COLOUR.to_owned(),
            background: None,
            align: TextAlign::Centre,
            width: None,
            line_spacing: 1.0,
            runs: Vec::new(),
        }
    }
}

/// `"#rrggbb"` (either case) as its three bytes; `None` for anything else.
pub fn parse_text_colour(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

/// Why `font` is refused as a font name: empty, too long, or holding a control character.
pub fn font_name_problem(font: &str) -> Option<&'static str> {
    if font.is_empty() {
        Some("a font name cannot be empty")
    } else if font.len() > MAX_FONT_NAME_BYTES {
        Some("a font name is at most 256 bytes")
    } else if font.chars().any(char::is_control) {
        Some("a font name cannot contain control characters")
    } else {
        None
    }
}

/// The font Windows draws for a font name it does not have: its own Arial wherever a show asks
/// for Helvetica (the same widths), which is also the font a new Text cue is in. Other names are
/// their own.
pub fn windows_font_stand_in(name: &str) -> &str {
    match name {
        "Helvetica" => "ArialMT",
        "Helvetica-Bold" => "Arial-BoldMT",
        "Helvetica-Oblique" => "Arial-ItalicMT",
        "Helvetica-BoldOblique" => "Arial-BoldItalicMT",
        other => other,
    }
}

/// Why `text` is refused as a Text cue's text: too long, or holding NUL. Newlines and tabs are
/// text.
pub fn text_problem(text: &str) -> Option<&'static str> {
    if text.len() > MAX_TEXT_CUE_BYTES {
        Some("a text cue's text is at most 32768 bytes")
    } else if text.contains('\0') {
        Some("a text cue's text cannot contain NUL")
    } else {
        None
    }
}

impl TextStyle {
    /// Puts every field within its limit: a number beyond its range at its end, one that is not
    /// finite at its default, a colour, alignment, font name or text that is not valid at its
    /// default (an over-long text is cut at a character). Returns the names of the fields
    /// changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if text_problem(&self.text).is_some() {
            let mut end = self.text.len().min(MAX_TEXT_CUE_BYTES);
            while !self.text.is_char_boundary(end) {
                end -= 1;
            }
            self.text.truncate(end);
            self.text.retain(|c| c != '\0');
            changed.push("text");
        }
        if font_name_problem(&self.font).is_some() {
            DEFAULT_FONT.clone_into(&mut self.font);
            changed.push("font");
        }
        if !(self.font_size.is_finite()
            && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&self.font_size))
        {
            self.font_size = if self.font_size.is_finite() {
                self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
            } else {
                DEFAULT_FONT_SIZE
            };
            changed.push("font_size");
        }
        if parse_text_colour(&self.text_colour).is_none() {
            DEFAULT_TEXT_COLOUR.clone_into(&mut self.text_colour);
            changed.push("text_colour");
        }
        if self
            .background
            .as_deref()
            .is_some_and(|b| parse_text_colour(b).is_none())
        {
            self.background = None;
            changed.push("background");
        }
        if self.align == TextAlign::Invalid {
            self.align = TextAlign::default();
            changed.push("align");
        }
        if let Some(w) = self.width
            && !(w.is_finite() && w > 0.0 && w <= MAX_TEXT_WIDTH)
        {
            // Not finite, or not above zero: automatic. Too wide: the widest.
            self.width = (w.is_finite() && w > 0.0).then_some(MAX_TEXT_WIDTH);
            changed.push("width");
        }
        if !(self.line_spacing.is_finite()
            && (MIN_LINE_SPACING..=MAX_LINE_SPACING).contains(&self.line_spacing))
        {
            self.line_spacing = if self.line_spacing.is_finite() {
                self.line_spacing.clamp(MIN_LINE_SPACING, MAX_LINE_SPACING)
            } else {
                1.0
            };
            changed.push("line_spacing");
        }
        // After the text, which a cut may have shortened.
        if repair_runs(&self.text, &mut self.runs) {
            changed.push("runs");
        }
        changed
    }

    /// Every font the text is drawn in: its own, then each run's, each once, in that order.
    pub fn fonts(&self) -> Vec<&str> {
        let mut out = vec![self.font.as_str()];
        for font in self.runs.iter().filter_map(|r| r.font.as_deref()) {
            if !out.contains(&font) {
                out.push(font);
            }
        }
        out
    }

    /// Whether the picture the text makes is certainly beyond what a stage plays, from the
    /// width and a count of lines alone (the font's own measure is the stage host's): a width
    /// past the widest picture, or lines that cannot fit the tallest at the least height a
    /// font's line has (its size times the line spacing), or both together past the most
    /// pixels. Never true for a picture that would play (QLab 5 manual p. 224, "invalid
    /// size").
    pub fn size_invalid(&self) -> bool {
        let lines = self.text.split('\n').take(MAX_LINES_COUNTED).count().max(1);
        // At least the smallest size any of it is in on each line, whatever the font; wrapped
        // lines only add to it.
        let least = (self.runs.iter().filter_map(|r| r.font_size)).fold(self.font_size, f64::min);
        let height = lines as f64 * least * self.line_spacing;
        if height > f64::from(MAX_VIDEO_PIXELS) {
            return true;
        }
        // A width is at most `MAX_TEXT_WIDTH` after repair, so it fits a `u32`.
        self.width.is_some_and(|w| {
            !picture_size_plays(w.ceil().max(1.0) as u32, height.ceil().max(1.0) as u32)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_style_is_valid_and_a_bad_one_is_repaired_field_by_field() {
        let mut ok = TextStyle::default();
        assert!(ok.repair().is_empty());
        assert!(!ok.size_invalid());
        let mut bad = TextStyle {
            text: "x".repeat(MAX_TEXT_CUE_BYTES + 5),
            font: String::new(),
            font_size: f64::NAN,
            text_colour: "red".into(),
            background: Some("#12".into()),
            align: TextAlign::Invalid,
            width: Some(-3.0),
            line_spacing: 1e9,
            runs: Vec::new(),
        };
        let changed = bad.repair();
        assert_eq!(
            changed,
            [
                "text",
                "font",
                "font_size",
                "text_colour",
                "background",
                "align",
                "width",
                "line_spacing"
            ]
        );
        assert_eq!(bad.text.len(), MAX_TEXT_CUE_BYTES);
        assert_eq!(bad.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(bad.width, None);
        assert_eq!(bad.line_spacing, MAX_LINE_SPACING);
        assert!(bad.repair().is_empty(), "repaired once is repaired");
    }

    #[test]
    fn a_text_cut_at_the_limit_keeps_whole_characters() {
        let mut s = TextStyle {
            text: "\u{6295}".repeat(MAX_TEXT_CUE_BYTES),
            ..TextStyle::default()
        };
        assert_eq!(s.repair(), ["text"]);
        assert!(s.text.len() <= MAX_TEXT_CUE_BYTES && s.text.chars().count() > 1000);
    }

    #[test]
    fn a_picture_beyond_the_stage_limits_is_an_invalid_size_and_a_normal_one_is_not() {
        let mut s = TextStyle {
            width: Some(600.0),
            ..TextStyle::default()
        };
        assert!(!s.size_invalid());
        s.width = Some(1e9);
        assert!(s.size_invalid());
        let tall = TextStyle {
            font_size: 1000.0,
            text: "a\n".repeat(30),
            ..TextStyle::default()
        };
        assert!(tall.size_invalid(), "31 lines of 1000 pixels");
    }

    fn run(start: u32, length: u32) -> TextRun {
        TextRun {
            start,
            length,
            underline: true,
            ..TextRun::default()
        }
    }

    /// Runs in order inside the text are kept as they are; each that is empty, styles nothing,
    /// reaches past the end, splits a character or overlaps the one before is dropped; fields
    /// beyond their limits are put within them; past the most runs, the rest are dropped.
    #[test]
    fn styled_runs_are_kept_in_their_text_or_dropped_and_their_fields_repaired() {
        // "a\u{1F3AD}b": a at 0, the mask at 1..3 (two UTF-16 units), b at 3; length 4.
        let text = "a\u{1F3AD}b";
        let mut good = vec![run(0, 1), run(1, 2), run(3, 1)];
        assert!(!repair_runs(text, &mut good));
        assert_eq!(good.len(), 3);
        let plain = TextRun {
            start: 0,
            length: 1,
            ..TextRun::default()
        };
        for bad in [
            run(0, 0),
            plain,
            run(3, 2),
            run(u32::MAX, u32::MAX),
            run(2, 1),
            run(0, 2),
        ] {
            let mut runs = vec![bad.clone()];
            assert!(repair_runs(text, &mut runs), "{bad:?}");
            assert!(runs.is_empty(), "{bad:?}");
        }
        let mut overlapping = vec![run(0, 3), run(1, 2), run(3, 1)];
        assert!(repair_runs(text, &mut overlapping));
        assert_eq!(overlapping, [run(0, 3), run(3, 1)]);
        let mut fields = vec![TextRun {
            font: Some(String::new()),
            font_size: Some(5000.0),
            colour: Some("red".into()),
            background: Some("#00ff00".into()),
            ..run(0, 1)
        }];
        assert!(repair_runs(text, &mut fields));
        assert_eq!(
            fields,
            [TextRun {
                font_size: Some(MAX_FONT_SIZE),
                background: Some("#00ff00".into()),
                ..run(0, 1)
            }]
        );
        let mut nan = vec![TextRun {
            font_size: Some(f64::NAN),
            ..run(0, 1)
        }];
        assert!(repair_runs(text, &mut nan));
        assert_eq!(nan, [run(0, 1)]);
        let long = "x".repeat(MAX_TEXT_RUNS + 10);
        let mut many: Vec<_> = (0..MAX_TEXT_RUNS as u32 + 10).map(|i| run(i, 1)).collect();
        assert!(repair_runs(&long, &mut many));
        assert_eq!(many.len(), MAX_TEXT_RUNS);
        assert!(!repair_runs(&long, &mut many), "repaired once is repaired");
    }

    /// A style's runs are repaired with it, after its text is cut; the fonts it draws in are its
    /// own and its runs', each once; a run in a smaller size lowers the least height a line has.
    #[test]
    fn a_styles_runs_follow_its_text_and_name_its_fonts() {
        let mut s = TextStyle {
            text: "x".repeat(MAX_TEXT_CUE_BYTES + 5),
            runs: vec![run(0, 1), run(MAX_TEXT_CUE_BYTES as u32, 5)],
            ..TextStyle::default()
        };
        assert_eq!(s.repair(), ["text", "runs"]);
        assert_eq!(s.runs, [run(0, 1)]);
        let fonts = TextStyle {
            runs: vec![
                TextRun {
                    font: Some("Menlo-Regular".into()),
                    ..run(0, 1)
                },
                TextRun {
                    font: Some(DEFAULT_FONT.into()),
                    ..run(1, 1)
                },
                TextRun {
                    font: Some("Menlo-Regular".into()),
                    ..run(2, 1)
                },
            ],
            ..TextStyle::default()
        };
        assert_eq!(fonts.fonts(), [DEFAULT_FONT, "Menlo-Regular"]);
        let tall = TextStyle {
            font_size: 1000.0,
            text: "a\n".repeat(30),
            runs: vec![TextRun {
                font_size: Some(10.0),
                ..run(0, 1)
            }],
            ..TextStyle::default()
        };
        assert!(
            !tall.size_invalid(),
            "a line may be as small as its smallest run"
        );
    }

    /// A styled style is stored with its runs and read back the same; a plain one stores none.
    #[test]
    fn styled_runs_round_trip_and_a_plain_style_writes_none() {
        let styled = TextStyle {
            runs: vec![TextRun {
                start: 1,
                length: 2,
                font: Some("Menlo-Bold".into()),
                font_size: Some(36.0),
                bold: true,
                italic: true,
                underline: true,
                colour: Some("#ff0000".into()),
                background: Some("#0000ff".into()),
            }],
            ..TextStyle::default()
        };
        let json = serde_json::to_value(&styled).unwrap();
        assert_eq!(
            serde_json::from_value::<TextStyle>(json.clone()).unwrap(),
            styled
        );
        assert_eq!(json["runs"][0]["font_size"], 36.0);
        let plain = serde_json::to_value(TextStyle::default()).unwrap();
        assert!(plain.get("runs").is_none());
        let sparse = serde_json::to_value(run(0, 1)).unwrap();
        assert_eq!(
            sparse,
            serde_json::json!({"start": 0, "length": 1, "underline": true})
        );
    }

    #[test]
    fn colours_are_read_as_hex_only() {
        assert_eq!(parse_text_colour("#FFa000"), Some([255, 160, 0]));
        assert_eq!(parse_text_colour("ffa000"), None);
        assert_eq!(parse_text_colour("#ffa00"), None);
        assert_eq!(parse_text_colour("#ggaa00"), None);
    }

    #[test]
    fn helvetica_is_drawn_in_arial_on_windows_and_other_names_are_their_own() {
        assert_eq!(windows_font_stand_in("Helvetica-Bold"), "Arial-BoldMT");
        assert_eq!(windows_font_stand_in("Helvetica"), "ArialMT");
        assert_eq!(windows_font_stand_in("Georgia"), "Georgia");
    }
}
