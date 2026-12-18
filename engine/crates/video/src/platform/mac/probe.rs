// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: the first look at a video file or still image (`openlab-stage --probe <file>`).
//!
//! Stills go through ImageIO, which decodes every pixel of the first image (a damaged file
//! fails here, not on stage): a PNG or TIFF that cannot be decoded whole gives no pixels, and a
//! JPEG must end its last scan with the end-of-image marker (ImageIO fills a cut-short JPEG
//! with grey instead of failing). A picture over `MAX_PICTURE_PIXELS` is refused before it is
//! decoded. Movies go through AVFoundation: the first video track's codec (its four-character
//! code), pixel size and nominal frame rate, and the asset's length. A movie in a codec the
//! platform decodes has its first frame decoded too, for the same reason. HAP, HAP Alpha and
//! HAP Q have no platform decoder: their first frame is read and unwrapped as the stage host
//! reads it (`pictures::first_hap_frame`). HAP's other flavours are reported unsupported.
//!
//! The process does nothing else and exits after its one line: a decoder that crashes or hangs
//! on a hostile file takes only this process with it, and the engine kills one that does not
//! answer in time.

use std::path::Path;

use super::media;
use crate::hap::Variant;
use crate::platform::pictures;
use crate::platform::probing::{
    codec_of, fourcc_text, jpeg_ends, look, plays, too_big, unsupported,
};
use objc2::rc::Retained;
use objc2_av_foundation::{AVAssetImageGenerator, AVMediaTypeVideo, AVURLAsset};
use objc2_core_foundation::{CFRetained, CFURL};
use objc2_core_graphics::{CGDataProvider, CGImage};
use objc2_core_media::CMTime;
use objc2_foundation::{NSString, NSURL};
use objc2_image_io::CGImageSource;
use openlab_core::video_probe::{ProbeReport, StillFormat, picture_size_plays};

/// What the file at `path` is.
pub fn probe(path: &Path) -> ProbeReport {
    look(path, still, movie)
}

/// A still image, or `None` when ImageIO does not take the file for an image at all.
fn still(path: &str) -> Option<ProbeReport> {
    let url = CFURL::from_file_path(path)?;
    // SAFETY: a file URL and no options; ImageIO reads the file lazily.
    let source: CFRetained<CGImageSource> = unsafe { CGImageSource::with_url(&url, None) }?;
    // SAFETY: `source` is a valid image source.
    let kind = unsafe { source.r#type() }?.to_string();
    let format = match kind.as_str() {
        "public.png" => StillFormat::Png,
        "public.jpeg" => StillFormat::Jpeg,
        "public.tiff" => StillFormat::Tiff,
        // A movie container ImageIO also claims is left to AVFoundation.
        "com.apple.quicktime-movie" | "public.mpeg-4" => return None,
        other => {
            return Some(unsupported(format!(
                "the image format ({other}) is not supported; use PNG, JPEG or TIFF"
            )));
        }
    };
    // SAFETY: `source` is a valid image source; index 0 is checked by ImageIO.
    let image: Option<CFRetained<CGImage>> = unsafe { source.image_at_index(0, None) };
    let Some(image) = image else {
        return Some(unsupported(
            "the image is damaged or cannot be decoded".into(),
        ));
    };
    let (mut w, mut h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    // Reported as it is drawn: a tag of 5 to 8 turns the picture a quarter.
    if media::orientation(&source) >= 5 {
        (w, h) = (h, w);
    }
    let (Ok(width), Ok(height)) = (u32::try_from(w), u32::try_from(h)) else {
        return Some(too_big(w, h));
    };
    if !picture_size_plays(width, height) {
        return Some(too_big(w, h));
    }
    if !decodes_whole(&image) {
        return Some(unsupported(
            "the image is damaged: it cannot be decoded whole".into(),
        ));
    }
    if format == StillFormat::Jpeg && !jpeg_ends(Path::new(path)) {
        return Some(unsupported(
            "the image is damaged: the JPEG is cut short".into(),
        ));
    }
    Some(ProbeReport::Still {
        format,
        width,
        height,
    })
}

/// Whether every pixel of `image` decodes: ImageIO decodes lazily, and copying the image's
/// data decodes all of it (nothing comes back for a PNG or TIFF damaged past its header).
fn decodes_whole(image: &CGImage) -> bool {
    let provider = CGImage::data_provider(Some(image));
    let Some(data) = CGDataProvider::data(provider.as_deref()) else {
        return false;
    };
    let need = CGImage::bytes_per_row(Some(image)).saturating_mul(CGImage::height(Some(image)));
    usize::try_from(data.length()).is_ok_and(|n| n >= need)
}

fn movie(path: &str) -> ProbeReport {
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    // SAFETY: a file URL and no options.
    let asset: Retained<AVURLAsset> = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
    // SAFETY: the media type constant is a framework static that is always set.
    let Some(video) = (unsafe { AVMediaTypeVideo }) else {
        return unsupported("the video framework is not available".into());
    };
    #[allow(deprecated)]
    // SAFETY: loads the tracks synchronously; this process does nothing else meanwhile, and the
    // engine kills it if the read does not end.
    let tracks = unsafe { asset.tracksWithMediaType(video) };
    let Some(track) = tracks.firstObject() else {
        return unsupported("it is not a video file openLab can read (no picture found)".into());
    };
    let Some(code) = media::codec_code(&track) else {
        return unsupported("its video track has no format".into());
    };
    if let Err(why) = pictures::hap_variant(code) {
        return unsupported(why);
    }
    let Some(codec) = codec_of(code) else {
        return unsupported(format!(
            "its video codec ({}) is not supported; use H.264, HEVC, ProRes or HAP",
            fourcc_text(code)
        ));
    };
    // SAFETY: plain properties of a loaded track and asset.
    let (size, fps, length): (_, f32, CMTime) = unsafe {
        (
            track.naturalSize(),
            track.nominalFrameRate(),
            asset.duration(),
        )
    };
    // SAFETY: CMTimeGetSeconds takes any CMTime (an invalid one gives NaN).
    let seconds = unsafe { length.seconds() };
    let fps = f64::from(fps);
    let (width, height) = match plays((size.width, size.height), fps, seconds) {
        Ok(size) => size,
        Err(why) => return unsupported(why),
    };
    if Variant::of_code(code).is_some() {
        if let Err(why) = pictures::first_hap_frame::<media::Movie>(path) {
            return unsupported(format!("its first frame cannot be read: {why}"));
        }
    } else if !first_frame_decodes(&asset) {
        return unsupported("its first frame cannot be decoded".into());
    }
    ProbeReport::Video {
        codec,
        width,
        height,
        fps,
        duration: seconds,
    }
}

/// Whether the platform decodes the movie's first frame.
fn first_frame_decodes(asset: &AVURLAsset) -> bool {
    // SAFETY: a generator for a valid asset; the call blocks until the frame is decoded or
    // fails, and the engine kills this process if it never returns.
    unsafe {
        let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(asset);
        let zero = CMTime::new(0, 1);
        // The asynchronous form needs a run loop this one-shot process does not have; the
        // synchronous one is still there on every macOS openLab runs on.
        #[allow(deprecated)]
        let frame = generator.copyCGImageAtTime_actualTime_error(zero, std::ptr::null_mut());
        frame.is_ok()
    }
}
