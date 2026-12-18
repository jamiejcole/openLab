// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: how the pictures Video cues play are read (`platform::pictures` does the rest): a
//! still with ImageIO, a movie with AVFoundation's asset reader. No HAP decoder comes with the
//! system: a HAP movie's samples are read as the file holds them and unwrapped here.

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaTypeVideo,
    AVURLAsset,
};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFNumberType, CFRetained, CFString, CFType, CFURL, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_core_media::{CMFormatDescription, CMSampleBuffer};
use objc2_core_media::{CMTime, CMTimeRange};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVImageBufferAlphaChannelMode_StraightAlpha,
    kCVImageBufferAlphaChannelModeKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyOrientation, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceThumbnailMaxPixelSize,
};

use crate::hap::{self, Variant};
use crate::platform::pictures::{Frame, Source, hap_variant, picture_size};

/// Multiplies each BGRA pixel's colour by its alpha (straight to premultiplied), rounding to
/// the nearest; an opaque pixel is left alone.
pub fn premultiply(px: &mut [u8]) {
    for p in px.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        if a == 255 {
            continue;
        }
        for c in &mut p[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
}

/// The still's orientation tag (EXIF, or a TIFF's own), 1 to 8; 1 (as stored) when it has none
/// or a value outside that range.
pub fn orientation(source: &CGImageSource) -> u16 {
    // SAFETY: ImageIO's property key is a constant string for the life of the process; the
    // dictionary is only read, and its value (a number when present) is read as a 32-bit int.
    unsafe {
        let Some(props) = source.properties_at_index(0, None) else {
            return 1;
        };
        let key: *const CFString = kCGImagePropertyOrientation;
        let value = props.value(key.cast::<c_void>());
        if value.is_null() {
            return 1;
        }
        let number = &*value.cast::<CFNumber>();
        let mut tag = 0i32;
        let read = number.value(CFNumberType::SInt32Type, (&raw mut tag).cast::<c_void>());
        u16::try_from(tag)
            .ok()
            .filter(|t| read && (1..=8).contains(t))
            .unwrap_or(1)
    }
}

/// The first image of `source` turned the way up its orientation tag says (its stored size is
/// `side` pixels on its longer edge, so nothing is scaled).
pub fn upright(source: &CGImageSource, side: usize) -> Option<CFRetained<CGImage>> {
    let side = CFNumber::new_i64(i64::try_from(side).ok()?);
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
    unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }
}

/// Decodes a still (PNG, JPEG, TIFF) into BGRA pixels, turned upright as its tag says.
fn still_frame(file: &str) -> Result<Frame, String> {
    let url = CFURL::from_file_path(file).ok_or("the path cannot be read")?;
    // SAFETY: ImageIO reads the file; every result is checked before use. The image is
    // decoded lazily: nothing of its size is allocated until it is drawn below.
    let image = unsafe {
        let source = CGImageSource::with_url(&url, None).ok_or("the image cannot be decoded")?;
        let stored = source
            .image_at_index(0, None)
            .ok_or("the image cannot be decoded")?;
        if orientation(&source) == 1 {
            stored
        } else {
            // Turning decodes the whole picture, so its stored size is checked first.
            let (w, h) = (
                CGImage::width(Some(&stored)),
                CGImage::height(Some(&stored)),
            );
            picture_size(w, h)?;
            let side = w.max(h);
            upright(&source, side).ok_or("the image cannot be decoded")?
        }
    };
    let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let size = picture_size(w, h)?;
    let mut px = vec![0u8; w * h * 4];
    let space = CGColorSpace::new_device_rgb().ok_or("no colour space")?;
    let info = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
    );
    // SAFETY: a bitmap context over `px`, exactly w x h BGRA pixels in rows of w*4 bytes,
    // alive while the context draws into it.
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
        CGContext::draw_image(
            Some(&ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64)),
            Some(&image),
        );
    }
    Ok(Frame {
        time: 0.0,
        size,
        pixels: px,
        stride: w * 4,
        opaque: false,
        hap: None,
    })
}

/// An asset reader and its output.
pub type Reader = (Retained<AVAssetReader>, Retained<AVAssetReaderTrackOutput>);

/// A movie's asset and its first video track.
pub struct Movie {
    asset: Retained<AVURLAsset>,
    track: Retained<AVAssetTrack>,
    /// A HAP movie's flavour: its frames are read as stored and unwrapped here.
    hap: Option<Variant>,
    size: (u32, u32),
    frame: f64,
    #[cfg(test)]
    length: f64,
}

impl Movie {
    /// The movie's length in seconds (tests).
    #[cfg(test)]
    pub fn length(&self) -> f64 {
        self.length
    }

    /// A HAP frame read as the file holds it (`sample`), unwrapped into its texture. Its bytes
    /// are bounded by what a frame of the movie's size may need before they are copied.
    fn hap_frame(
        &self,
        sample: &CMSampleBuffer,
        variant: Variant,
        time: f64,
    ) -> Result<Frame, String> {
        let (w, h) = self.size;
        // SAFETY: a sample buffer the reader handed out, alive for this call.
        let (samples, data) = unsafe { (sample.num_samples(), sample.data_buffer()) };
        if samples != 1 {
            return Err(format!("a read of {samples} HAP frames at once"));
        }
        let data = data.ok_or("a HAP frame has no data")?;
        // SAFETY: the length of a block buffer the sample holds.
        let len = unsafe { data.data_length() };
        if variant.max_frame_len(w, h).is_none_or(|most| len > most) {
            return Err(format!(
                "a HAP frame of {len} bytes is larger than a {w} x {h} picture allows"
            ));
        }
        let mut bytes = vec![0u8; len];
        if len > 0 {
            let to = std::ptr::NonNull::new(bytes.as_mut_ptr().cast::<c_void>())
                .ok_or("no memory for a HAP frame")?;
            // SAFETY: copies exactly `len` bytes, the block buffer's own length, into `bytes`,
            // which holds `len`.
            let status = unsafe { data.copy_data_bytes(0, len, to) };
            if status != 0 {
                return Err(format!("a HAP frame could not be read (error {status})"));
            }
        }
        let pixels = hap::unwrap(&bytes, variant, w, h)?;
        Ok(Frame {
            time,
            size: self.size,
            pixels,
            stride: variant.row_bytes(w),
            opaque: false,
            hap: Some(variant),
        })
    }
}

impl Source for Movie {
    type Reader = Reader;
    type Sample = Retained<CMSampleBuffer>;

    fn still(file: &str) -> Result<Frame, String> {
        still_frame(file)
    }

    fn open(file: &str) -> Result<Self, String> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(file));
        // SAFETY: a file URL and no options; the tracks are read synchronously, on this
        // picture's own decode thread.
        let (asset, track) = unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let video = AVMediaTypeVideo.ok_or("the video framework is not available")?;
            #[allow(deprecated)]
            let tracks = asset.tracksWithMediaType(video);
            let track = tracks.firstObject().ok_or("the file has no picture")?;
            (asset, track)
        };
        let hap = match codec_code(&track) {
            Some(code) => hap_variant(code)?,
            None => None,
        };
        // SAFETY: a plain property of a loaded track.
        let natural = unsafe { track.naturalSize() };
        let (w, h) = (natural.width.round(), natural.height.round());
        if !(w >= 1.0 && h >= 1.0 && w <= f64::from(u32::MAX) && h <= f64::from(u32::MAX)) {
            return Err("the picture size cannot be read".into());
        }
        let size = picture_size(w as usize, h as usize)?;
        // SAFETY: plain properties of a loaded asset and track.
        let (length, fps) = unsafe { (asset.duration().seconds(), track.nominalFrameRate()) };
        if !(length.is_finite() && length > 0.0 && fps.is_finite() && fps > 0.0) {
            return Err("the movie's length or frame rate cannot be read".into());
        }
        Ok(Self {
            asset,
            track,
            hap,
            size,
            frame: 1.0 / f64::from(fps),
            #[cfg(test)]
            length,
        })
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn frame_time(&self) -> f64 {
        self.frame
    }

    /// AVFoundation starts a time range at the first frame dated at or after its start.
    fn reader(&self, start: f64) -> Result<Reader, String> {
        // SAFETY: AVFoundation calls on the movie's own asset and track; results are checked.
        unsafe {
            let reader = AVAssetReader::assetReaderWithAsset_error(&self.asset)
                .map_err(|e| e.localizedDescription().to_string())?;
            let key: &NSString = &*std::ptr::from_ref::<CFString>(kCVPixelBufferPixelFormatTypeKey)
                .cast::<NSString>();
            let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
            let values: [&AnyObject; 1] = [format.as_ref()];
            let settings = NSDictionary::from_slices(&[key], &values);
            // A HAP movie's samples come as the file holds them: no platform decoder reads HAP.
            let settings = if self.hap.is_some() {
                None
            } else {
                Some(&*settings)
            };
            let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
                &self.track,
                settings,
            );
            output.setAlwaysCopiesSampleData(false);
            reader.addOutput(&output);
            reader.setTimeRange(CMTimeRange {
                start: CMTime::with_seconds(start, 600),
                duration: objc2_core_media::kCMTimePositiveInfinity,
            });
            if !reader.startReading() {
                return Err(reader_error(&reader));
            }
            Ok((reader, output))
        }
    }

    fn next(&self, (reader, output): &Reader) -> Result<Option<(f64, Self::Sample)>, String> {
        loop {
            // SAFETY: reading the reader's own output, its status and a sample's count and time.
            unsafe {
                let Some(sample) = output.copyNextSampleBuffer() else {
                    if reader.status() == AVAssetReaderStatus::Failed {
                        return Err(reader_error(reader));
                    }
                    return Ok(None);
                };
                // A read holding no frame (a marker the file may carry) is passed over.
                if self.hap.is_some() && sample.num_samples() == 0 {
                    continue;
                }
                let time = sample.presentation_time_stamp().seconds();
                return Ok(Some((time, sample)));
            }
        }
    }

    fn copy(&self, sample: Self::Sample, time: f64) -> Result<Frame, String> {
        if let Some(variant) = self.hap {
            return self.hap_frame(&sample, variant, time);
        }
        // SAFETY: a sample buffer's image is a pixel buffer
        // of BGRA (asked for in `reader`), locked while its bytes are copied out.
        unsafe {
            let Some(image) = sample.image_buffer() else {
                return Err("a frame had no picture".into());
            };
            let (w, h) = (
                CVPixelBufferGetWidth(&image),
                CVPixelBufferGetHeight(&image),
            );
            if (w, h) != (self.size.0 as usize, self.size.1 as usize) {
                return Err(format!(
                    "a frame of {w} x {h} in a {} x {} movie",
                    self.size.0, self.size.1
                ));
            }
            CVPixelBufferLockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
            let base = CVPixelBufferGetBaseAddress(&image).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(&image);
            let bytes = if base.is_null() || stride < w * 4 || stride > w * 4 + 4096 {
                None
            } else {
                Some(std::slice::from_raw_parts(base, stride * h).to_vec())
            };
            CVPixelBufferUnlockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly);
            let mut pixels = bytes.ok_or("a frame could not be read")?;
            // The stage draws premultiplied colour. A decoder that says its frame's alpha is
            // straight (ProRes 4444, HEVC with alpha) has it multiplied in here, on this decode
            // thread; a frame that says nothing is opaque or premultiplied already.
            let straight = image
                .attachment(kCVImageBufferAlphaChannelModeKey, std::ptr::null_mut())
                .and_then(|v| v.downcast::<CFString>().ok())
                .is_some_and(|mode| *mode == *kCVImageBufferAlphaChannelMode_StraightAlpha);
            if straight {
                premultiply(&mut pixels);
            }
            Ok(Frame {
                time,
                size: self.size,
                pixels,
                stride,
                opaque: false,
                hap: None,
            })
        }
    }

    fn cancel((reader, _): Reader) {
        // SAFETY: cancelling a reader the picture owns.
        unsafe { reader.cancelReading() };
    }
}

/// The four-character code of `track`'s first format, if it has one.
pub(super) fn codec_code(track: &AVAssetTrack) -> Option<u32> {
    // SAFETY: an asset track's format descriptions are CMFormatDescriptions.
    let descriptions = unsafe { track.formatDescriptions() };
    let first = descriptions.firstObject()?;
    let description: *const CMFormatDescription = Retained::as_ptr(&first).cast();
    // SAFETY: the object is a CMFormatDescription kept alive by `first`.
    Some(unsafe { (*description).media_sub_type() })
}

fn reader_error(reader: &AVAssetReader) -> String {
    // SAFETY: reading a reader's error.
    unsafe { reader.error() }.map_or_else(
        || "the movie could not be read".into(),
        |e| format!("the movie could not be read ({})", e.localizedDescription()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The movie index openLab reads itself (where the system hands over no HAP samples) says of
    /// a movie this Mac's encoder wrote what AVFoundation says: codec, size, rate, length, and
    /// the time of every frame (H.264 reorders its frames, and an edit list makes up for it).
    #[cfg(feature = "test-support")]
    #[test]
    fn the_movie_index_agrees_with_avfoundation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mov");
        let file = path.to_str().unwrap();
        let kind = "h264~still:7+aac:2:44100";
        super::super::testmedia::make(&[kind.into(), file.into(), "40".into(), "25".into()])
            .unwrap();
        let t = crate::mov::read(&mut std::fs::File::open(&path).unwrap(), |_| true).unwrap();
        let m = Movie::open(file).unwrap();
        assert_eq!(&t.code.to_be_bytes(), b"avc1");
        assert_eq!(t.size, m.size());
        assert!((t.length - m.length()).abs() < 0.001, "{}", t.length);
        assert!((1.0 / t.fps - m.frame_time()).abs() < 0.002, "{}", t.fps);
        assert!(t.first.unwrap().abs() < 1e-6, "{:?}", t.first);
        let reader = m.reader(0.0).unwrap();
        let mut times = Vec::new();
        while let Some((time, _)) = m.next(&reader).unwrap() {
            times.push(time);
        }
        assert_eq!(times.len(), t.samples.len());
        for (a, b) in times.iter().zip(&t.samples) {
            assert!((a - b.time).abs() < 1e-6, "{a} {b:?}");
        }
    }

    /// Straight alpha to premultiplied: each colour times alpha / 255, rounded; opaque and
    /// fully transparent pixels by hand.
    #[test]
    fn straight_alpha_is_premultiplied() {
        let mut px = vec![
            255, 128, 0, 255, // opaque: unchanged
            255, 255, 255, 128, // half white: 128 each
            0, 0, 255, 64, // a quarter red (BGRA): 64
            200, 100, 50, 0, // transparent: nothing
        ];
        premultiply(&mut px);
        assert_eq!(
            px,
            vec![
                255, 128, 0, 255, 128, 128, 128, 128, 0, 0, 64, 64, 0, 0, 0, 0
            ]
        );
    }

    /// A still tagged on its side is probed with its sides changed over and drawn upright, a
    /// mirrored one drawn mirrored, an untagged one as stored; PNG, JPEG and TIFF alike.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_tagged_still_too_large_is_refused_before_it_is_turned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.png");
        super::super::testmedia::make(&["huge-png-6".into(), path.to_str().unwrap().into()])
            .unwrap();
        let Err(refused) = still_frame(path.to_str().unwrap()) else {
            panic!("a picture over the limit was decoded");
        };
        // The stored size, not the turned one: nothing was decoded to turn it.
        assert!(refused.contains("16384 x 8192"), "{refused}");
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_tagged_still_is_probed_and_drawn_the_way_up_its_tag_says() {
        use openlab_core::video_probe::ProbeReport;
        let dir = tempfile::tempdir().unwrap();
        let make = |kind: &str, name: &str| {
            let path = dir.path().join(name);
            super::super::testmedia::make(&[kind.into(), path.to_str().unwrap().into()]).unwrap();
            path.to_str().unwrap().to_owned()
        };
        // (red, yellow) as the pixel at (x, y) of the drawn frame is seen.
        let at = |f: &Frame, x: usize, y: usize| {
            let i = y * f.stride + x * 4;
            (f.pixels[i + 2], f.pixels[i + 1], f.pixels[i])
        };
        let red = |p: (u8, u8, u8)| p.0 > 200 && p.1 < 60 && p.2 < 60;
        let yellow = |p: (u8, u8, u8)| p.0 > 200 && p.1 > 200 && p.2 < 60;
        for format in ["jpeg", "tiff", "png"] {
            let probed = |file: &str| match super::super::probe::probe(std::path::Path::new(file)) {
                ProbeReport::Still { width, height, .. } => (width, height),
                other => panic!("{format}: {other:?}"),
            };
            let plain = make(&format!("tagged-{format}-1"), &format!("p.{format}"));
            let side = make(&format!("tagged-{format}-6"), &format!("s.{format}"));
            let mirror = make(&format!("tagged-{format}-2"), &format!("m.{format}"));
            assert_eq!(probed(&plain), (400, 100), "{format}");
            assert_eq!(probed(&side), (100, 400), "{format}");
            let f = still_frame(&plain).unwrap();
            assert_eq!(f.size, (400, 100), "{format}");
            assert!(
                red(at(&f, 10, 50)) && yellow(at(&f, 390, 50)),
                "{format}: as stored"
            );
            let f = still_frame(&side).unwrap();
            assert_eq!(f.size, (100, 400), "{format}");
            assert!(red(at(&f, 50, 10)), "{format}: red at the top");
            assert!(yellow(at(&f, 50, 390)), "{format}: yellow below");
            let f = still_frame(&mirror).unwrap();
            assert_eq!(f.size, (400, 100), "{format}");
            assert!(
                yellow(at(&f, 10, 50)) && red(at(&f, 390, 50)),
                "{format}: mirrored"
            );
        }
    }
}
