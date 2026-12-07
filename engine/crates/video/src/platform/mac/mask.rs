// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading a stage's mask image (any still ImageIO reads) into grey pixels of the size the mask
//! is drawn at: colour is turned grey by Core Graphics and the image is stretched to the stage's
//! shape. Runs on the mask thread only (`crate::mask`).

use std::ffi::c_void;

use objc2_core_foundation::{CFRetained, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGInterpolationQuality,
};
use objc2_image_io::CGImageSource;
use openlab_core::video_probe::{MAX_PICTURE_PIXELS, picture_size_plays};

/// The image at `path` as `width` x `height` grey pixels, rows of `width` bytes.
pub fn decode(path: &str, (width, height): (u32, u32)) -> Result<Vec<u8>, String> {
    let url = CFURL::from_file_path(path).ok_or("the path cannot be read")?;
    // SAFETY: ImageIO reads the file; every result is checked before use. The image is decoded
    // lazily: nothing of its size is allocated until it is drawn below, after its size is
    // checked.
    let image = unsafe {
        CGImageSource::with_url(&url, None)
            .and_then(|s| s.image_at_index(0, None))
            .ok_or("the file is not an image this Mac can read")?
    };
    let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let plays = u32::try_from(w)
        .ok()
        .zip(u32::try_from(h).ok())
        .is_some_and(|(w, h)| picture_size_plays(w, h));
    if !plays {
        return Err(format!(
            "the image is {w} x {h} pixels; a mask is at most {MAX_PICTURE_PIXELS} pixels in all"
        ));
    }
    let (tw, th) = (width.max(1) as usize, height.max(1) as usize);
    let mut px = vec![0u8; tw * th];
    let space = CGColorSpace::new_device_gray().ok_or("no grey colour space")?;
    // SAFETY: a bitmap context over `px`, exactly tw x th one-byte grey pixels in rows of tw
    // bytes, alive while the context draws into it.
    unsafe {
        let ctx: CFRetained<CGContext> = CGBitmapContextCreate(
            px.as_mut_ptr().cast::<c_void>(),
            tw,
            th,
            8,
            tw,
            Some(&space),
            CGImageAlphaInfo::None.0,
        )
        .ok_or("no bitmap context")?;
        CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
        CGContext::draw_image(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(tw as f64, th as f64)),
            Some(&image),
        );
    }
    Ok(px)
}
