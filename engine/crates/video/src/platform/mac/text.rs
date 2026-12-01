// SPDX-License-Identifier: GPL-3.0-or-later

//! A Text cue's picture (CT-05): its text drawn by AppKit into a bitmap of our own, in the
//! cue's font, size, colours, alignment, width and line spacing, as premultiplied BGRA pixels
//! like any decoded still. The stage host is the only process that draws, so the app and the
//! engine never do (the app's editor draws its own preview).

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext,
    NSLineBreakMode, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSStringDrawingOptions, NSStringNSExtendedStringDrawing, NSTextAlignment,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSDictionary, NSString};
use openlab_core::TextAlign;
use openlab_core::stage_link::TextPicture;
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

/// `spec` drawn: its pixel size and its pixels in rows of `width * 4` bytes. The picture is as
/// wide as the spec's width, or as the text if it has none; as tall as the lines; a size no
/// stage plays is an error ("invalid size"), as is a font this machine lacks drawn in the
/// system font instead (so a stale picture still reads, though the cue is broken before then).
pub fn render(spec: &TextPicture) -> Result<((u32, u32), Vec<u8>), String> {
    // A missing font draws in the system font: the cue was marked broken and never gets here
    // unless the font went between the check and the start.
    let font = font_named(&spec.font, spec.font_size)
        .unwrap_or_else(|| NSFont::systemFontOfSize(spec.font_size));
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(alignment(spec.align));
    style.setLineHeightMultiple(spec.line_spacing);
    style.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    let ink = colour(spec.text_colour);
    // SAFETY: the three attribute names are AppKit's constants, valid for the process's life.
    let (font_key, ink_key, style_key) = unsafe {
        (
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        )
    };
    let objects: [Retained<AnyObject>; 3] = [
        Retained::into_super(Retained::into_super(font)),
        Retained::into_super(Retained::into_super(ink)),
        Retained::into_super(Retained::into_super(style)).into(),
    ];
    let attributes: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_retained_objects(&[font_key, ink_key, style_key], &objects);
    let string = NSString::from_str(&spec.text);
    let options =
        NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading;
    let room = CGSize::new(spec.width.map_or(UNBOUNDED, f64::from), UNBOUNDED);
    // SAFETY: a measure of a string with valid attributes; the result is checked below.
    let bounds = unsafe {
        string.boundingRectWithSize_options_attributes_context(
            room,
            options,
            Some(&attributes),
            None,
        )
    };
    if !(bounds.size.width.is_finite() && bounds.size.height.is_finite()) {
        return Err("invalid size".into());
    }
    let height = bounds.size.height.ceil().max(1.0);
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
        if let Some(back) = spec.background {
            let [r, g, b] = back.map(|v| f64::from(v) / 255.0);
            CGContext::set_rgb_fill_color(Some(&ctx), r, g, b, 1.0);
            CGContext::fill_rect(Some(&ctx), all);
        }
        let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, false);
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&drawing));
        string.drawWithRect_options_attributes_context(all, options, Some(&attributes), None);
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
