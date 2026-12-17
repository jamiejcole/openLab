// SPDX-License-Identifier: GPL-3.0-or-later

//! A route's name as its alignment guides write it: the text drawn by AppKit into a bitmap of
//! our own, any script the system can draw, and handed back as coverage the GPU colours.

use std::ffi::c_void;

use objc2_app_kit::{NSGraphicsContext, NSStringDrawing};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::NSString;

/// The widest a name is drawn, in pixels: a longer one is drawn smaller.
pub const MAX_LABEL_WIDTH: u32 = 4096;

/// `text` drawn `height` pixels tall (the line's height, at least 1, at most 1024), at most
/// [`MAX_LABEL_WIDTH`] wide (a longer text is drawn smaller), as premultiplied BGRA pixels of
/// `colour`: its size and its pixels in rows of `width * 4` bytes.
pub fn label(text: &str, height: u32, colour: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
    let string = NSString::from_str(text);
    // SAFETY: no attributes: the system's default font, black. The size is checked below.
    let line = unsafe { string.sizeWithAttributes(None) };
    if !(line.width.is_finite() && line.height.is_finite() && line.width > 0.0 && line.height > 0.0)
    {
        return Err("the name has nothing to draw".into());
    }
    let height = f64::from(height.clamp(1, 1024));
    let scale = (height / line.height).min(f64::from(MAX_LABEL_WIDTH) / line.width);
    let w = ((line.width * scale).ceil() as usize).clamp(1, MAX_LABEL_WIDTH as usize);
    let h = ((line.height * scale).ceil() as usize).clamp(1, 1024);
    let mut px = vec![0u8; w * h * 4];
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
            w,
            h,
            8,
            w * 4,
            Some(&space),
            info.0,
        )
        .ok_or("no bitmap context")?;
        CGContext::scale_ctm(Some(&ctx), scale, scale);
        let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, false);
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&drawing));
        string.drawAtPoint_withAttributes(CGPoint::new(0.0, 0.0), None);
        NSGraphicsContext::restoreGraphicsState_class();
    }
    // The text's coverage is its alpha; each pixel becomes the colour times it (BGRA,
    // premultiplied).
    let [r, g, b] = colour.map(u32::from);
    for p in px.as_chunks_mut::<4>().0 {
        let [_, _, _, alpha] = *p;
        let a = u32::from(alpha);
        let times = |c: u32| u8::try_from(c * a / 255).unwrap_or(u8::MAX);
        *p = [times(b), times(g), times(r), alpha];
    }
    let size = (
        u32::try_from(w).unwrap_or(MAX_LABEL_WIDTH),
        u32::try_from(h).unwrap_or(1024),
    );
    Ok((size, px))
}
