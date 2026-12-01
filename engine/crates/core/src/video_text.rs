// SPDX-License-Identifier: GPL-3.0-or-later

//! A Text cue's text and style (CT-05; QLab 5 manual pp. 222-224): the words, one font at one
//! size, colours, alignment, width and line spacing. The stage host draws them into a picture
//! (docs/protocol.md, "Stage host link"), which then sits on the stage as a Video cue's does
//! (`video_geometry`).
//!
//! Stored in the Text cue's kind (file format §5); a field missing from a file is its default.
//! Colours and alignment are read leniently: a value that is not one of ours is a warning and
//! its default, never a refused file ([`TextStyle::repair`]).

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
    /// default. Never written.
    #[serde(other, skip_serializing)]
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
        changed
    }

    /// Whether the picture the text makes is certainly beyond what a stage plays, from the
    /// width and a count of lines alone (the font's own measure is the stage host's): a width
    /// past the widest picture, or lines that cannot fit the tallest at the least height a
    /// font's line has (its size times the line spacing), or both together past the most
    /// pixels. Never true for a picture that would play (QLab 5 manual p. 224, "invalid
    /// size").
    pub fn size_invalid(&self) -> bool {
        let lines = self.text.split('\n').take(MAX_LINES_COUNTED).count().max(1);
        // At least the size of each line, whatever the font; wrapped lines only add to it.
        let height = lines as f64 * self.font_size * self.line_spacing;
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

    #[test]
    fn colours_are_read_as_hex_only() {
        assert_eq!(parse_text_colour("#FFa000"), Some([255, 160, 0]));
        assert_eq!(parse_text_colour("ffa000"), None);
        assert_eq!(parse_text_colour("#ffa00"), None);
        assert_eq!(parse_text_colour("#ggaa00"), None);
    }
}
