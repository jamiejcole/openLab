// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading a stage's mask image (any still ImageIO reads) into grey pixels of the size the mask
//! is drawn at: colour is turned grey by Core Graphics and the image is stretched to the stage's
//! shape. Runs on the mask thread only (`crate::mask`).

use std::ffi::c_void;

use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGInterpolationQuality,
};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
};
use openlab_core::video_probe::{MAX_PICTURE_PIXELS, picture_size_plays};

/// The image at `path` as `width` x `height` grey pixels, rows of `width` bytes.
pub fn decode(path: &str, (width, height): (u32, u32)) -> Result<Vec<u8>, String> {
    let url = CFURL::from_file_path(path).ok_or("the path cannot be read")?;
    // SAFETY: ImageIO reads the file; every result is checked before use. The full image is
    // decoded lazily: asking its size allocates nothing of it.
    let (source, full) = unsafe {
        let source = CGImageSource::with_url(&url, None)
            .ok_or("the file is not an image this Mac can read")?;
        let full = source
            .image_at_index(0, None)
            .ok_or("the file is not an image this Mac can read")?;
        (source, full)
    };
    let (w, h) = (CGImage::width(Some(&full)), CGImage::height(Some(&full)));
    let plays = u32::try_from(w)
        .ok()
        .zip(u32::try_from(h).ok())
        .is_some_and(|(w, h)| picture_size_plays(w, h));
    if !plays {
        return Err(format!(
            "the image is {w} x {h} pixels; a mask is at most {MAX_PICTURE_PIXELS} pixels in all"
        ));
    }
    drop(full);
    let (tw, th) = (width.max(1) as usize, height.max(1) as usize);
    // Decoded at no more than the size it is drawn at (ImageIO scales as it decodes), so a
    // large image never takes its whole size in memory; its orientation is applied.
    let side = CFNumber::new_i64(i64::try_from(tw.max(th)).unwrap_or(i64::MAX));
    let yes = CFBoolean::new(true);
    // SAFETY: ImageIO's option keys, constant strings for the life of the process.
    let keys: [&CFString; 3] = unsafe {
        [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceCreateThumbnailWithTransform,
        ]
    };
    let values: [&CFType; 3] = [yes, &side, yes];
    let options = CFDictionary::from_slices(&keys, &values);
    // SAFETY: the options are the keys ImageIO documents with values of their types.
    let image = unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }
        .ok_or("the image could not be decoded")?;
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

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;

    /// An image past the picture limit is refused by its size before it is decoded, and a
    /// small one is read grey at the size asked.
    #[test]
    fn an_image_past_the_picture_limit_is_refused_before_it_is_decoded() {
        let dir = std::env::temp_dir().join(format!("openlab-mac-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let huge = dir.join("huge.png");
        super::super::testmedia::huge_png(&huge, None).unwrap();
        let why = decode(huge.to_str().unwrap(), (64, 32)).unwrap_err();
        assert!(why.starts_with("the image is 16384 x 8192 pixels"), "{why}");
        // Four colour bands (red, green, blue, yellow), read at a tenth of their size: each
        // band's grey is its brightness, in the order the eye sees them.
        let wide = dir.join("bands.png");
        super::super::testmedia::still("wide-png", &wide).unwrap();
        let px = decode(wide.to_str().unwrap(), (40, 10)).unwrap();
        assert_eq!(px.len(), 400);
        let band = |b: usize| px[5 * 40 + b * 10 + 5];
        let (red, green, blue, yellow) = (band(0), band(1), band(2), band(3));
        assert!(
            blue < red && red < green && green < yellow,
            "{red} {green} {blue} {yellow}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mask's colours are turned to the greys the same mask has on Windows.
    #[test]
    fn a_masks_colours_are_read_as_the_same_greys_on_both_systems() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("greys.png");
        super::super::testmedia::still("greys-png", &file).unwrap();
        crate::platform::testspec::check_greys(file.to_str().unwrap(), decode);
    }
}
