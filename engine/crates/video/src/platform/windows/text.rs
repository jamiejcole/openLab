// SPDX-License-Identifier: GPL-3.0-or-later

//! Text drawn with DirectWrite into a bitmap of our own, as premultiplied BGRA pixels like any
//! decoded still: a Text cue's picture (CT-05) in its font, size, colours, alignment, width and
//! line spacing, with its styled parts in their own, and a route's name as its alignment guides
//! write it. Nothing here needs the graphics card.

use openlab_core::TextAlign;
use openlab_core::stage_link::{PictureRun, TextPicture};
use openlab_core::video_probe::picture_size_plays;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS1, DWRITE_FONT_PROPERTY,
    DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME, DWRITE_FONT_STRETCH, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_HIT_TEST_METRICS,
    DWRITE_LINE_SPACING, DWRITE_LINE_SPACING_METHOD_PROPORTIONAL, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_JUSTIFIED, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory3,
    IDWriteTextLayout, IDWriteTextLayout3,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICBitmap, WICBitmapCacheOnDemand,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

/// The widest a route's name is drawn, in pixels: a longer one is drawn smaller.
const MAX_LABEL_WIDTH: u32 = 4096;

/// Room offered to the layout when a size is free: far beyond any picture, so the answer is the
/// text's own, and small enough that a fraction of a pixel still counts in it.
const UNBOUNDED: f32 = 1.0e6;

/// A font as DirectWrite picks it.
#[derive(Clone)]
struct Font {
    family: HSTRING,
    weight: DWRITE_FONT_WEIGHT,
    style: DWRITE_FONT_STYLE,
    stretch: DWRITE_FONT_STRETCH,
    /// Its height above and below the baseline, as parts of its size.
    ascent: f64,
    descent: f64,
}

/// A name Windows does not have for a font it does: it draws its own Arial wherever a
/// document asks for Helvetica (the same widths), which is also the font a new Text cue is in.
fn stand_in(name: &str) -> &str {
    match name {
        "Helvetica" => "ArialMT",
        "Helvetica-Bold" => "Arial-BoldMT",
        "Helvetica-Oblique" => "Arial-ItalicMT",
        "Helvetica-BoldOblique" => "Arial-BoldItalicMT",
        other => other,
    }
}

/// What text is drawn with.
struct Kit {
    write: IDWriteFactory3,
    draw: ID2D1Factory,
}

fn failed(e: windows::core::Error) -> String {
    format!("the text cannot be drawn ({})", e.message().trim())
}

impl Kit {
    fn new() -> Result<Self, String> {
        super::com()?;
        // SAFETY: plain factory calls; the interfaces asked for are the functions' own.
        unsafe {
            Ok(Self {
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(failed)?,
                draw: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(failed)?,
            })
        }
    }

    /// The font `name` names (a PostScript name), or `None` where this machine has none.
    fn font_named(&self, name: &str) -> Option<Font> {
        let wide = HSTRING::from(stand_in(name));
        let wanted = DWRITE_FONT_PROPERTY {
            propertyId: DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME,
            propertyValue: PCWSTR(wide.as_ptr()),
            localeName: w!(""),
        };
        // SAFETY: plain calls on live COM objects; the property's strings are null-terminated
        // and alive for the call, and the family's name is read into a buffer of its length and
        // its terminator.
        unsafe {
            let fonts = (self.write.GetSystemFontSet().ok()?)
                .GetMatchingFonts2(&[wanted])
                .ok()?;
            if fonts.GetFontCount() == 0 {
                return None;
            }
            let face = fonts.GetFontFaceReference(0).ok()?.CreateFontFace().ok()?;
            let names = face.GetFamilyNames().ok()?;
            let length = names.GetStringLength(0).ok()?;
            let mut family = vec![0u16; usize::try_from(length).ok()?.checked_add(1)?];
            names.GetString(0, &mut family).ok()?;
            family.pop();
            let mut metrics = DWRITE_FONT_METRICS1::default();
            face.GetMetrics(&mut metrics);
            let metrics = metrics.Base;
            let em = f64::from(metrics.designUnitsPerEm.max(1));
            Some(Font {
                family: HSTRING::from_wide(&family),
                weight: face.GetWeight(),
                style: face.GetStyle(),
                stretch: face.GetStretch(),
                ascent: f64::from(metrics.ascent) / em,
                descent: f64::from(metrics.descent) / em,
            })
        }
    }

    /// The font `name` names, or the system's own where this machine lacks it.
    fn font(&self, name: &str) -> Font {
        self.font_named(name)
            .or_else(|| self.font_named("SegoeUI"))
            .unwrap_or_else(|| Font {
                family: HSTRING::from("Segoe UI"),
                weight: DWRITE_FONT_WEIGHT_NORMAL,
                style: DWRITE_FONT_STYLE_NORMAL,
                stretch: DWRITE_FONT_STRETCH_NORMAL,
                ascent: 1.079,
                descent: 0.251,
            })
    }

    /// `text` laid out in `font` at `size`, as wide as it is (or wrapped at `width`), each line
    /// `spacing` times as tall as its own.
    fn layout(
        &self,
        text: &[u16],
        font: &Font,
        size: f64,
        width: Option<u32>,
        spacing: f64,
    ) -> windows::core::Result<IDWriteTextLayout> {
        // SAFETY: plain calls on live COM objects; the strings are alive for their calls.
        unsafe {
            let format = self.write.CreateTextFormat(
                &font.family,
                None,
                font.weight,
                font.style,
                font.stretch,
                size as f32,
                w!(""),
            )?;
            let room = width.map_or(UNBOUNDED, |w| w as f32);
            let layout = self
                .write
                .CreateTextLayout(text, &format, room, UNBOUNDED)?;
            layout.SetWordWrapping(if width.is_some() {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if spacing != 1.0 {
                // What a line gains or loses goes above its glyphs, as on the Mac: the room
                // below the baseline stays the font's.
                let line = font.ascent + font.descent;
                let above = (line * spacing - font.descent).max(0.0) / font.ascent.max(1e-6);
                layout
                    .cast::<IDWriteTextLayout3>()?
                    .SetLineSpacing(&DWRITE_LINE_SPACING {
                        method: DWRITE_LINE_SPACING_METHOD_PROPORTIONAL,
                        height: spacing as f32,
                        baseline: above as f32,
                        ..Default::default()
                    })?;
            }
            Ok(layout)
        }
    }
}

/// Which of `names` this machine does not have.
pub fn missing_fonts(names: &[String]) -> Vec<String> {
    let kit = Kit::new();
    names
        .iter()
        .filter(|n| kit.as_ref().is_ok_and(|kit| kit.font_named(n).is_none()))
        .cloned()
        .collect()
}

fn alignment(align: TextAlign) -> DWRITE_TEXT_ALIGNMENT {
    match align {
        TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        TextAlign::Justified => DWRITE_TEXT_ALIGNMENT_JUSTIFIED,
        TextAlign::Centre | TextAlign::Invalid => DWRITE_TEXT_ALIGNMENT_CENTER,
    }
}

fn colour(c: [u8; 3]) -> D2D1_COLOR_F {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}

fn measure(layout: &IDWriteTextLayout) -> windows::core::Result<DWRITE_TEXT_METRICS> {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: the metrics are written to a local alive for the call.
    unsafe { layout.GetMetrics(&mut metrics) }?;
    Ok(metrics)
}

/// The part of `text` a styled run covers. The ranges were checked against the text when the
/// link read them (`TextPicture`); one that is not inside it all the same is left out.
fn range_of(run: &PictureRun, text: &[u16]) -> Option<DWRITE_TEXT_RANGE> {
    let end = run.start.checked_add(run.length)?;
    (end as usize <= text.len()).then_some(DWRITE_TEXT_RANGE {
        startPosition: run.start,
        length: run.length,
    })
}

/// Lays the fonts and underlines of `spec`'s styled parts over their ranges.
fn style(
    kit: &Kit,
    layout: &IDWriteTextLayout,
    spec: &TextPicture,
    text: &[u16],
) -> windows::core::Result<()> {
    for run in &spec.runs {
        let Some(range) = range_of(run, text) else {
            continue;
        };
        // SAFETY: plain calls on a live layout; the family's name is alive for its call.
        unsafe {
            if let Some(name) = &run.font {
                let font = kit.font(name);
                layout.SetFontFamilyName(&font.family, range)?;
                layout.SetFontWeight(font.weight, range)?;
                layout.SetFontStyle(font.style, range)?;
                layout.SetFontStretch(font.stretch, range)?;
            }
            if let Some(size) = run.font_size {
                layout.SetFontSize(size as f32, range)?;
            }
            if run.bold {
                layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range)?;
            }
            if run.italic {
                layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, range)?;
            }
            if run.underline {
                layout.SetUnderline(true, range)?;
            }
        }
    }
    Ok(())
}

/// A bitmap text is drawn into, and what draws into it.
struct Canvas {
    bitmap: IWICBitmap,
    target: ID2D1RenderTarget,
    size: (u32, u32),
}

impl Canvas {
    fn new(kit: &Kit, (w, h): (u32, u32)) -> Result<Self, String> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            // One unit of the layout is one pixel, whatever the display's scale.
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // SAFETY: plain calls on live COM objects with descriptions alive for them.
        unsafe {
            let bitmap = super::still::factory()?
                .CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)
                .map_err(failed)?;
            let target = (kit.draw)
                .CreateWicBitmapRenderTarget(&bitmap, &properties)
                .map_err(failed)?;
            target.BeginDraw();
            // Grey at the edges, never coloured as for a screen's own pixels: the picture is
            // scaled, turned and blended later.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.Clear(None);
            Ok(Self {
                bitmap,
                target,
                size: (w, h),
            })
        }
    }

    fn brush(&self, c: [u8; 3]) -> Result<ID2D1SolidColorBrush, String> {
        // SAFETY: a plain call on a live target with a colour alive for it.
        unsafe { self.target.CreateSolidColorBrush(&colour(c), None) }.map_err(failed)
    }

    fn fill(&self, rect: &D2D_RECT_F, c: [u8; 3]) -> Result<(), String> {
        let brush = self.brush(c)?;
        // SAFETY: a plain call on a live target between its begin and end.
        unsafe { self.target.FillRectangle(rect, &brush) };
        Ok(())
    }

    /// Draws `layout` `down` pixels from the top, in `ink` where a part has no colour of its own.
    fn text(&self, layout: &IDWriteTextLayout, down: f32, ink: [u8; 3]) -> Result<(), String> {
        let brush = self.brush(ink)?;
        #[expect(
            clippy::missing_transmute_annotations,
            reason = "the binding's point type is in a crate of its own that this one cannot name"
        )]
        // SAFETY: a plain call on a live target between its begin and end; the origin is the
        // binding's pair of two floats, x then y.
        unsafe {
            self.target.DrawTextLayout(
                std::mem::transmute::<[f32; 2], _>([0.0, down]),
                layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(())
    }

    /// The pixels drawn, in rows of the width's bytes.
    fn pixels(self) -> Result<Vec<u8>, String> {
        let (w, h) = self.size;
        let mut px = vec![0u8; w as usize * h as usize * 4];
        // SAFETY: the drawing is ended before the bitmap is read; the buffer holds every row.
        unsafe {
            self.target.EndDraw(None, None).map_err(failed)?;
            self.bitmap
                .CopyPixels(std::ptr::null(), w * 4, &mut px)
                .map_err(failed)?;
        }
        Ok(px)
    }
}

/// `spec` drawn: its pixel size and its pixels in rows of `width * 4` bytes. The picture is as
/// wide as the spec's width, or as the text if it has none; as tall as the lines; a size no
/// stage plays is an error ("invalid size"). A font this machine lacks draws in the system font
/// (the cue is broken before then, unless the font went between the check and the start).
pub fn render(spec: &TextPicture) -> Result<((u32, u32), Vec<u8>), String> {
    let kit = Kit::new()?;
    let font = kit.font(&spec.font);
    let text: Vec<u16> = spec.text.encode_utf16().collect();
    let layout = (kit.layout(&text, &font, spec.font_size, spec.width, spec.line_spacing))
        .map_err(failed)?;
    style(&kit, &layout, spec, &text).map_err(failed)?;
    let bounds = measure(&layout).map_err(failed)?;
    if !(bounds.width.is_finite() && bounds.height.is_finite()) {
        return Err("invalid size".into());
    }
    // A spacing under 1 shortens every line, the first too, so its glyphs would stand above the
    // picture: the picture holds that much more and the text is drawn lower by it.
    let pad = if spec.line_spacing < 1.0 {
        let one = (kit.layout(&[u16::from(b'A')], &font, spec.font_size, None, 1.0))
            .and_then(|one| measure(&one))
            .map_err(failed)?;
        ((1.0 - spec.line_spacing) * f64::from(one.height)).ceil()
    } else {
        0.0
    };
    let height = (f64::from(bounds.height) + pad).ceil().max(1.0);
    // An automatic width is the text's own; a given one holds whatever the lines need.
    let width = (spec.width).map_or_else(
        || {
            f64::from(bounds.widthIncludingTrailingWhitespace)
                .ceil()
                .max(1.0)
        },
        f64::from,
    );
    // Before anything is allocated for it: a picture no stage plays is refused.
    if width > f64::from(u32::MAX) || height > f64::from(u32::MAX) {
        return Err("invalid size".into());
    }
    let size = (width as u32, height as u32);
    if !picture_size_plays(size.0, size.1) {
        return Err("invalid size".into());
    }
    // Aligned within the width the picture turned out to have.
    // SAFETY: plain calls on a live layout.
    unsafe {
        (layout.SetMaxWidth(size.0 as f32))
            .and_then(|()| layout.SetTextAlignment(alignment(spec.align)))
            .map_err(failed)?;
    }
    let canvas = Canvas::new(&kit, size)?;
    if let Some(back) = spec.background {
        let all = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: size.0 as f32,
            bottom: size.1 as f32,
        };
        canvas.fill(&all, back)?;
    }
    for run in &spec.runs {
        let Some(range) = range_of(run, &text) else {
            continue;
        };
        if let Some(back) = run.background {
            for place in places(&layout, range, pad as f32).map_err(failed)? {
                canvas.fill(&place, back)?;
            }
        }
        if let Some(ink) = run.colour {
            let brush = canvas.brush(ink)?;
            // SAFETY: a plain call on a live layout, which keeps the brush.
            unsafe { layout.SetDrawingEffect(&brush, range) }.map_err(failed)?;
        }
    }
    canvas.text(&layout, pad as f32, spec.text_colour)?;
    Ok((size, canvas.pixels()?))
}

/// Where the lines of `range` stand, the layout drawn `down` pixels from the top.
fn places(
    layout: &IDWriteTextLayout,
    range: DWRITE_TEXT_RANGE,
    down: f32,
) -> windows::core::Result<Vec<D2D_RECT_F>> {
    let (start, length) = (range.startPosition, range.length);
    let mut count = 0;
    // SAFETY: plain calls on a live layout; the first, with no room, only counts the places, and
    // the second fills a buffer of that many.
    unsafe {
        let _ = layout.HitTestTextRange(start, length, 0.0, down, None, &mut count);
        let mut found = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
        layout.HitTestTextRange(start, length, 0.0, down, Some(&mut found), &mut count)?;
        Ok(found
            .iter()
            .take(count as usize)
            .map(|m| D2D_RECT_F {
                left: m.left,
                top: m.top,
                right: m.left + m.width,
                bottom: m.top + m.height,
            })
            .collect())
    }
}

/// `text` drawn `height` pixels tall (the line's height, at least 1, at most 1024), at most
/// [`MAX_LABEL_WIDTH`] wide (a longer text is drawn smaller), as premultiplied BGRA pixels of
/// `ink`: its size and its pixels in rows of `width * 4` bytes.
pub fn label(text: &str, height: u32, ink: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
    let kit = Kit::new()?;
    let font = kit.font("SegoeUI");
    let text: Vec<u16> = text.encode_utf16().collect();
    let at = |size: f64| {
        let layout = kit.layout(&text, &font, size, None, 1.0).map_err(failed)?;
        let bounds = measure(&layout).map_err(failed)?;
        Ok::<_, String>((layout, f64::from(bounds.width), f64::from(bounds.height)))
    };
    const TRIED: f64 = 100.0;
    let (_, w, h) = at(TRIED)?;
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err("the name has nothing to draw".into());
    }
    let height = f64::from(height.clamp(1, 1024));
    let scale = (height / h).min(f64::from(MAX_LABEL_WIDTH) / w);
    let (layout, w, h) = at(TRIED * scale)?;
    let size = (
        (w.ceil() as u32).clamp(1, MAX_LABEL_WIDTH),
        (h.ceil() as u32).clamp(1, 1024),
    );
    let canvas = Canvas::new(&kit, size)?;
    canvas.text(&layout, 0.0, ink)?;
    Ok((size, canvas.pixels()?))
}
