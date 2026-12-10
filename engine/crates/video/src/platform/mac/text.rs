// SPDX-License-Identifier: GPL-3.0-or-later

//! A Text cue's picture (CT-05): its text drawn by AppKit into a bitmap of our own, in the
//! cue's font, size, colours, alignment, width and line spacing, with its styled parts in their
//! own fonts, sizes, colours and underlines, as premultiplied BGRA pixels like any decoded
//! still. The stage host is the only process that draws, so the app and the
//! engine never do (the app's editor draws its own preview).

use std::ffi::c_void;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSAttributedStringNSExtendedStringDrawing, NSBackgroundColorAttributeName, NSColor, NSFont,
    NSFontAttributeName, NSFontDescriptorSymbolicTraits, NSForegroundColorAttributeName,
    NSGraphicsContext, NSLineBreakMode, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSStringDrawingOptions, NSStringNSExtendedStringDrawing, NSTextAlignment,
    NSUnderlineStyleAttributeName,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSString};
use openlab_core::TextAlign;
use openlab_core::stage_link::{PictureRun, TextPicture};
use openlab_core::video_probe::picture_size_plays;

/// Room offered to the layout when a size is free: far beyond any picture, so the answer is the
/// text's own.
const UNBOUNDED: CGFloat = 1.0e7;

/// The font `name` names (a PostScript name) at `size`, or `None` where this machine has none.
fn font_named(name: &str, size: f64) -> Option<Retained<NSFont>> {
    NSFont::fontWithName_size(&NSString::from_str(name), size)
}

/// Which of `names` this machine does not have.
pub fn missing_fonts(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| font_named(n, 12.0).is_none())
        .cloned()
        .collect()
}

fn alignment(align: TextAlign) -> NSTextAlignment {
    match align {
        TextAlign::Left => NSTextAlignment::Left,
        TextAlign::Right => NSTextAlignment::Right,
        TextAlign::Justified => NSTextAlignment::Justified,
        TextAlign::Centre | TextAlign::Invalid => NSTextAlignment::Center,
    }
}

fn colour(c: [u8; 3]) -> Retained<NSColor> {
    let [r, g, b] = c.map(|v| f64::from(v) / 255.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

/// The font of a styled part: its own (or the picture's) at its own (or the picture's) size, made
/// bold or italic by its family where it asks; a font this machine lacks draws in the system
/// font, as the picture's own does.
fn run_font(spec: &TextPicture, run: &PictureRun) -> Retained<NSFont> {
    let size = run.font_size.unwrap_or(spec.font_size);
    let name = run.font.as_deref().unwrap_or(&spec.font);
    let font = font_named(name, size).unwrap_or_else(|| NSFont::systemFontOfSize(size));
    let mut traits = NSFontDescriptorSymbolicTraits::empty();
    if run.bold {
        traits |= NSFontDescriptorSymbolicTraits::TraitBold;
    }
    if run.italic {
        traits |= NSFontDescriptorSymbolicTraits::TraitItalic;
    }
    if traits.is_empty() {
        return font;
    }
    let descriptor = font.fontDescriptor();
    let wanted = descriptor.fontDescriptorWithSymbolicTraits(descriptor.symbolicTraits() | traits);
    NSFont::fontWithDescriptor_size(&wanted, size).unwrap_or(font)
}

/// `text` in the picture's own attributes, with each styled part's laid over its range. The
/// ranges were checked against the text when the link read them (`TextPicture`), so each is
/// inside it.
fn styled(
    spec: &TextPicture,
    text: &NSString,
    attributes: &NSDictionary<NSString, AnyObject>,
) -> Retained<NSMutableAttributedString> {
    // SAFETY: the attributes are a font, a colour and a paragraph style under AppKit's keys.
    let out = unsafe {
        NSMutableAttributedString::initWithString_attributes(
            NSMutableAttributedString::alloc(),
            text,
            Some(attributes),
        )
    };
    let length = text.length();
    for run in &spec.runs {
        let (start, len) = (run.start as usize, run.length as usize);
        if start.checked_add(len).is_none_or(|end| end > length) {
            continue;
        }
        let range = NSRange::new(start, len);
        // SAFETY: each value is of the type its AppKit key holds (a font, a colour, a number),
        // and the range is inside the string (checked above).
        unsafe {
            if run.font.is_some() || run.font_size.is_some() || run.bold || run.italic {
                out.addAttribute_value_range(NSFontAttributeName, &run_font(spec, run), range);
            }
            if let Some(c) = run.colour {
                out.addAttribute_value_range(NSForegroundColorAttributeName, &colour(c), range);
            }
            if let Some(c) = run.background {
                out.addAttribute_value_range(NSBackgroundColorAttributeName, &colour(c), range);
            }
            if run.underline {
                // NSUnderlineStyleSingle.
                let single = NSNumber::new_isize(1);
                out.addAttribute_value_range(NSUnderlineStyleAttributeName, &single, range);
            }
        }
    }
    out
}

/// `spec` drawn: its pixel size and its pixels in rows of `width * 4` bytes. The picture is as
/// wide as the spec's width, or as the text if it has none; as tall as the lines; a size no
/// stage plays is an error ("invalid size"), as is a font this machine lacks drawn in the
/// system font instead (so a stale picture still reads, though the cue is broken before then).
pub fn render(spec: &TextPicture) -> Result<((u32, u32), Vec<u8>), String> {
    // A missing font draws in the system font: the cue was marked broken and never gets here
    // unless the font went between the check and the start.
    let font = font_named(&spec.font, spec.font_size)
        .unwrap_or_else(|| NSFont::systemFontOfSize(spec.font_size));
    let ink = colour(spec.text_colour);
    // SAFETY: the three attribute names are AppKit's constants, valid for the process's life.
    let (font_key, ink_key, style_key) = unsafe {
        (
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        )
    };
    let attributes_for = |multiple: f64| {
        let style = NSMutableParagraphStyle::new();
        style.setAlignment(alignment(spec.align));
        style.setLineHeightMultiple(multiple);
        style.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        let objects: [Retained<AnyObject>; 3] = [
            Retained::into_super(Retained::into_super(font.clone())),
            Retained::into_super(Retained::into_super(ink.clone())),
            Retained::into_super(Retained::into_super(style)).into(),
        ];
        let dict: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(&[font_key, ink_key, style_key], &objects);
        dict
    };
    let attributes = attributes_for(spec.line_spacing);
    let string = styled(spec, &NSString::from_str(&spec.text), &attributes);
    let options =
        NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading;
    let room = CGSize::new(spec.width.map_or(UNBOUNDED, f64::from), UNBOUNDED);
    // A measure of a string with valid attributes; the result is checked below.
    let bounds = string.boundingRectWithSize_options_context(room, options, None);
    if !(bounds.size.width.is_finite() && bounds.size.height.is_finite()) {
        return Err("invalid size".into());
    }
    // A spacing under 1 shortens every line box, the first too, so its glyphs would stand above the
    // picture: the picture holds that much more and the text is drawn lower by it.
    let pad = if spec.line_spacing < 1.0 {
        // SAFETY: a measure of a one-letter string with valid attributes, as above.
        let one_line = unsafe {
            NSString::from_str("A").boundingRectWithSize_options_attributes_context(
                room,
                options,
                Some(&attributes_for(1.0)),
                None,
            )
        };
        ((1.0 - spec.line_spacing) * one_line.size.height).ceil()
    } else {
        0.0
    };
    let height = (bounds.size.height + pad).ceil().max(1.0);
    // An automatic width is the text's own; a given one holds whatever the lines need.
    let width = spec
        .width
        .map_or_else(|| bounds.size.width.ceil().max(1.0), f64::from);
    // Before anything is allocated for it: a picture no stage plays is refused.
    if width > f64::from(u32::MAX) || height > f64::from(u32::MAX) {
        return Err("invalid size".into());
    }
    let (w, h) = (width as u32, height as u32);
    if !picture_size_plays(w, h) {
        return Err("invalid size".into());
    }
    let (wu, hu) = (w as usize, h as usize);
    let mut px = vec![0u8; wu * hu * 4];
    let space = CGColorSpace::new_device_rgb().ok_or("no colour space")?;
    let info = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
    );
    // SAFETY: a bitmap context over `px`, exactly w x h BGRA pixels in rows of w*4 bytes, alive
    // while the context draws into it; the graphics state saved here is restored before the
    // context goes, so no other drawing on this thread sees it.
    unsafe {
        let ctx: CFRetained<CGContext> = CGBitmapContextCreate(
            px.as_mut_ptr().cast::<c_void>(),
            wu,
            hu,
            8,
            wu * 4,
            Some(&space),
            info.0,
        )
        .ok_or("no bitmap context")?;
        let all = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(f64::from(w), f64::from(h)),
        );
        let text_rect = CGRect::new(
            CGPoint::new(0.0, -pad),
            CGSize::new(f64::from(w), f64::from(h)),
        );
        if let Some(back) = spec.background {
            let [r, g, b] = back.map(|v| f64::from(v) / 255.0);
            CGContext::set_rgb_fill_color(Some(&ctx), r, g, b, 1.0);
            CGContext::fill_rect(Some(&ctx), all);
        }
        let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, false);
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&drawing));
        string.drawWithRect_options_context(text_rect, options, None);
        NSGraphicsContext::restoreGraphicsState_class();
    }
    Ok(((w, h), px))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> TextPicture {
        TextPicture {
            text: "Hi".into(),
            font: "Helvetica-Bold".into(),
            font_size: 64.0,
            text_colour: [255, 0, 0],
            background: Some([0, 0, 255]),
            align: TextAlign::Centre,
            width: None,
            line_spacing: 1.0,
            runs: Vec::new(),
        }
    }

    fn at(px: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    /// The picture is as big as its text, the background fills it, and the text's colour is on
    /// it; a width given is the picture's, and a missing font is told apart from one there.
    #[test]
    fn a_text_is_drawn_in_its_colours_at_its_own_size_or_its_width() {
        let ((w, h), px) = render(&spec()).unwrap();
        assert!((20..200).contains(&w) && (40..120).contains(&h), "{w}x{h}");
        // BGRA of the background in a corner; the text colour somewhere inside.
        assert_eq!(at(&px, w, 0, 0), [255, 0, 0, 255]);
        assert!(
            px.as_chunks::<4>().0.contains(&[0, 0, 255, 255]),
            "red text on the blue"
        );
        let wide = TextPicture {
            width: Some(600),
            background: None,
            ..spec()
        };
        let ((w, _), px) = render(&wide).unwrap();
        assert_eq!(w, 600);
        assert_eq!(at(&px, w, 0, 0), [0, 0, 0, 0], "clear without a background");
        assert_eq!(
            missing_fonts(&["Helvetica-Bold".into(), "No-Such-Font-XYZ".into()]),
            ["No-Such-Font-XYZ"]
        );
    }

    /// A styled part draws in its own colour, size, font and background, the rest in the
    /// picture's own: a bigger part makes the picture taller, and a part in a font this machine
    /// lacks still draws.
    #[test]
    fn styled_parts_draw_in_their_own_style() {
        let plain = TextPicture {
            text: "Hi there".into(),
            background: None,
            ..spec()
        };
        let ((_, plain_h), plain_px) = render(&plain).unwrap();
        assert!(!plain_px.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
        let styled = TextPicture {
            runs: vec![
                PictureRun {
                    start: 3,
                    length: 5,
                    font_size: Some(160.0),
                    colour: Some([0, 0, 255]),
                    background: Some([0, 255, 0]),
                    underline: true,
                    bold: true,
                    ..PictureRun::default()
                },
                PictureRun {
                    start: 0,
                    length: 2,
                    font: Some("No-Such-Font-XYZ".into()),
                    italic: true,
                    ..PictureRun::default()
                },
            ],
            ..plain
        };
        let ((_, h), px) = render(&styled).unwrap();
        assert!(h > plain_h * 2, "{h} vs {plain_h}");
        let pixels = px.as_chunks::<4>().0;
        assert!(pixels.contains(&[255, 0, 0, 255]), "blue part (BGRA)");
        assert!(pixels.contains(&[0, 255, 0, 255]), "its green background");
        assert!(pixels.contains(&[0, 0, 255, 255]), "the red rest");
    }

    /// A spacing under 1 never cuts a line: a single line at 0.5 has as many rows of ink as at 1.
    #[test]
    fn a_line_spacing_under_one_never_cuts_a_line() {
        let ink_rows = |spacing: f64| {
            let one = TextPicture {
                text: "H".into(),
                background: None,
                width: Some(200),
                line_spacing: spacing,
                ..spec()
            };
            let ((w, h), px) = render(&one).unwrap();
            let rows = (0..h)
                .filter(|&y| (0..w).any(|x| at(&px, w, x, y)[3] != 0))
                .count();
            (rows, h)
        };
        let (full, _) = ink_rows(1.0);
        let (half, height) = ink_rows(0.5);
        assert_eq!(half, full, "the whole glyph is there at 0.5");
        assert!(height >= full as u32);
    }

    /// Lines wrap inside a width, so a narrow width makes a taller picture; an absurd size is
    /// refused before anything is allocated.
    #[test]
    fn lines_wrap_in_the_width_and_an_absurd_size_is_refused() {
        let long = TextPicture {
            text: "one two three four five six seven eight nine ten".into(),
            ..spec()
        };
        let ((_, wide_h), _) = render(&TextPicture {
            width: Some(2000),
            ..long.clone()
        })
        .unwrap();
        let ((_, narrow_h), _) = render(&TextPicture {
            width: Some(200),
            ..long
        })
        .unwrap();
        assert!(narrow_h > wide_h * 2, "{narrow_h} vs {wide_h}");
        let huge = TextPicture {
            text: "x\n".repeat(400),
            font_size: 1000.0,
            ..spec()
        };
        assert_eq!(render(&huge).unwrap_err(), "invalid size");
    }
}
