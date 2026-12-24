// SPDX-License-Identifier: GPL-3.0-or-later

//! Still images (PNG, JPEG, TIFF) read with the Windows Imaging Component: a Video cue's still
//! whole, turned the way up its orientation tag says, and a stage's mask in grey.

use openlab_core::video_probe::{MAX_PICTURE_PIXELS, StillFormat, picture_size_plays};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_ContainerFormatTiff, GUID_WICPixelFormat32bppPBGRA, IWICBitmapFrameDecode,
    IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, w};

use crate::platform::pictures::Frame;

/// Why an image was not opened.
pub enum Refused {
    /// The file is not an image Windows knows at all.
    NotAnImage,
    Damaged(String),
}

/// An image opened, its pixels not yet decoded.
pub struct Image {
    factory: IWICImagingFactory,
    frame: IWICBitmapFrameDecode,
    /// `None`: an image format openLab does not play.
    pub format: Option<StillFormat>,
    /// Its size as the file holds it, before it is turned.
    stored: (u32, u32),
    /// Its orientation tag, 1 to 8 (1: as stored).
    orientation: u16,
}

/// The imaging component's factory.
pub fn factory() -> Result<IWICImagingFactory, String> {
    super::com()?;
    // SAFETY: COM is ready in this process (`com`); the class and interface are the
    // component's own.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("Windows has no image reader ({e})"))
}

impl Image {
    pub fn open(path: &str) -> Result<Self, Refused> {
        let factory = factory().map_err(Refused::Damaged)?;
        let damaged = |e: windows::core::Error| {
            Refused::Damaged(format!(
                "the image is damaged or cannot be decoded ({})",
                e.message().trim()
            ))
        };
        // SAFETY: plain calls on live COM objects; the path is alive for its call, and the size
        // is written to two locals.
        unsafe {
            let decoder = factory
                .CreateDecoderFromFilename(
                    &HSTRING::from(path),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(|e| {
                    // A file that starts as a PNG, JPEG or TIFF but that no reader takes is one
                    // cut short or damaged in its header, not something else.
                    if image_by_its_start(path) {
                        damaged(e)
                    } else {
                        Refused::NotAnImage
                    }
                })?;
            let container = decoder.GetContainerFormat().map_err(damaged)?;
            let format = [
                (GUID_ContainerFormatPng, StillFormat::Png),
                (GUID_ContainerFormatJpeg, StillFormat::Jpeg),
                (GUID_ContainerFormatTiff, StillFormat::Tiff),
            ]
            .into_iter()
            .find(|(guid, _)| *guid == container)
            .map(|(_, format)| format);
            let frame = decoder.GetFrame(0).map_err(damaged)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).map_err(damaged)?;
            let orientation = orientation(&frame).filter(|o| (1..=8).contains(o));
            Ok(Self {
                factory,
                frame,
                format,
                stored: (w, h),
                orientation: orientation.unwrap_or(1),
            })
        }
    }

    /// Its size as it is drawn, turned as its tag says.
    pub fn size(&self) -> (u32, u32) {
        let (w, h) = self.stored;
        if self.orientation >= 5 {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// `source` as premultiplied BGRA pixels of `size`, rows of `width * 4` bytes.
    fn copy(&self, source: &IWICBitmapSource, (w, h): (u32, u32)) -> Result<Vec<u8>, String> {
        let failed = |e: windows::core::Error| {
            format!("the image cannot be decoded ({})", e.message().trim())
        };
        let stride = w.checked_mul(4).ok_or("the image is too wide")?;
        let mut px = vec![0u8; stride as usize * h as usize];
        // SAFETY: plain calls on live COM objects; the buffer holds `h` rows of `stride` bytes,
        // the whole image (no rectangle: all of it), and its length goes with it.
        unsafe {
            let converter = self.factory.CreateFormatConverter().map_err(failed)?;
            converter
                .Initialize(
                    source,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(failed)?;
            converter
                .CopyPixels(std::ptr::null(), stride, &mut px)
                .map_err(failed)?;
        }
        Ok(px)
    }

    /// Every pixel of it, the way up it is drawn: premultiplied BGRA, rows of `width * 4` bytes.
    /// The caller has checked that its size plays.
    pub fn pixels(&self) -> Result<Vec<u8>, String> {
        let frame = (&self.frame).into();
        let px = self.copy(frame, self.stored)?;
        Ok(turned::<4>(px, self.stored, self.orientation))
    }

    /// It scaled to `width` x `height` grey pixels: what it lights over black, so a see-through
    /// part is dark.
    fn grey(&self, (width, height): (u32, u32)) -> Result<Vec<u8>, String> {
        let stored = if self.orientation >= 5 {
            (height, width)
        } else {
            (width, height)
        };
        let failed = |e: windows::core::Error| {
            format!("the image cannot be decoded ({})", e.message().trim())
        };
        // Scaled as it is decoded, so a large image never takes its whole size in memory.
        // SAFETY: plain calls on live COM objects.
        let scaler = unsafe {
            let scaler = self.factory.CreateBitmapScaler().map_err(failed)?;
            scaler
                .Initialize(
                    &self.frame,
                    stored.0,
                    stored.1,
                    WICBitmapInterpolationModeFant,
                )
                .map_err(failed)?;
            scaler
        };
        let px = self.copy((&scaler).into(), stored)?;
        let greys = Greys::new();
        let grey = (px.as_chunks::<4>().0.iter())
            .map(|&[b, g, r, _]| greys.of(r, g, b))
            .collect();
        Ok(turned::<1>(grey, stored, self.orientation))
    }
}

/// Colour turned grey as Core Graphics turns a mask's on the Mac: the light it gives (BT.709's
/// shares of linear light), stored back by the sRGB curve. Tables, so a large mask is quick.
struct Greys {
    /// The light of each value of red, green and blue, of 2^24 in all.
    light: [[u32; 3]; 256],
    /// The grey for each step of light, [`Self::STEPS`] of them.
    stored: Vec<u8>,
}

impl Greys {
    /// Fine enough that every grey comes back as itself.
    const STEPS: u32 = 1 << 14;
    const PER_STEP: u32 = (1 << 24) / Self::STEPS;

    fn new() -> Self {
        let light = std::array::from_fn(|v| {
            let v = v as f64 / 255.0;
            let linear = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
            [0.2126, 0.7152, 0.0722].map(|share| (linear * share * f64::from(1 << 24)) as u32)
        });
        let stored = (0..Self::STEPS)
            .map(|step| {
                let linear = (f64::from(step) + 0.5) / f64::from(Self::STEPS);
                let v = if linear <= 0.003_130_8 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                (v * 255.0).round() as u8
            })
            .collect();
        Self { light, stored }
    }

    fn of(&self, r: u8, g: u8, b: u8) -> u8 {
        // Never missing: there is one for each value of a byte.
        let light = |v: u8| self.light.get(usize::from(v)).copied().unwrap_or_default();
        let ([r, ..], [_, g, _], [.., b]) = (light(r), light(g), light(b));
        let step = ((r + g + b) / Self::PER_STEP) as usize;
        self.stored.get(step).copied().unwrap_or(u8::MAX)
    }
}

/// The image's orientation tag (EXIF, or a TIFF's own), if it has one.
fn orientation(frame: &IWICBitmapFrameDecode) -> Option<u16> {
    let mut value = PROPVARIANT::default();
    // SAFETY: plain calls on live COM objects; the value is written to a local, which frees
    // what it holds when it drops.
    unsafe {
        (frame.GetMetadataQueryReader().ok()?)
            .GetMetadataByName(w!("System.Photo.Orientation"), &mut value)
            .ok()?;
    }
    u16::try_from(&value).ok()
}

/// `px` (`w` x `h` pixels of `N` bytes) turned the way up the orientation tag `how` says: 2 to 4
/// are flips and a half turn, 5 to 8 change its sides over.
fn turned<const N: usize>(px: Vec<u8>, (w, h): (u32, u32), how: u16) -> Vec<u8> {
    if !(2..=8).contains(&how) {
        return px;
    }
    let (w, h) = (w as usize, h as usize);
    let (to_w, to_h) = if how >= 5 { (h, w) } else { (w, h) };
    let from = px.as_chunks::<N>().0;
    let mut out = Vec::with_capacity(px.len());
    for y in 0..to_h {
        for x in 0..to_w {
            // The stored pixel shown at (x, y).
            let (sx, sy) = match how {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            out.extend_from_slice(from.get(sy * w + sx).unwrap_or(&[0; N]));
        }
    }
    out
}

/// Whether the file at `path` starts as a PNG, JPEG or TIFF does.
fn image_by_its_start(path: &str) -> bool {
    use std::io::Read;
    let mut head = [0u8; 8];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok()
        && (head.starts_with(b"\x89PNG\r\n\x1a\n")
            || head.starts_with(&[0xFF, 0xD8, 0xFF])
            || head.starts_with(b"II*\0")
            || head.starts_with(b"MM\0*"))
}

/// Decodes a still (PNG, JPEG, TIFF) into premultiplied BGRA pixels.
pub fn still(file: &str) -> Result<Frame, String> {
    let image = match Image::open(file) {
        Ok(image) => image,
        Err(Refused::NotAnImage) => return Err("the image cannot be opened".into()),
        Err(Refused::Damaged(why)) => return Err(why),
    };
    let size = image.size();
    if !picture_size_plays(size.0, size.1) {
        return Err(format!(
            "the picture is {} x {} pixels; at most {MAX_PICTURE_PIXELS} pixels in all play",
            size.0, size.1
        ));
    }
    Ok(Frame {
        time: 0.0,
        size,
        pixels: image.pixels()?,
        stride: size.0 as usize * 4,
        opaque: false,
        hap: None,
    })
}

/// The image at `path` as `width` x `height` grey pixels, rows of `width` bytes: a stage's mask.
pub fn mask(path: &str, size: (u32, u32)) -> Result<Vec<u8>, String> {
    let image = Image::open(path).map_err(|e| match e {
        Refused::NotAnImage => "the file is not an image this computer can read".to_owned(),
        Refused::Damaged(why) => why,
    })?;
    let (w, h) = image.size();
    if !picture_size_plays(w, h) {
        return Err(format!(
            "the image is {w} x {h} pixels; a mask is at most {MAX_PICTURE_PIXELS} pixels in all"
        ));
    }
    image.grey((size.0.max(1), size.1.max(1)))
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::platform::native::testmedia;

    /// An image past the picture limit is refused by its size before it is decoded, and a small
    /// one is read grey at the size asked.
    #[test]
    fn an_image_past_the_picture_limit_is_refused_before_it_is_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let huge = dir.path().join("huge.png");
        testmedia::still("huge-png", &huge).unwrap();
        let why = mask(huge.to_str().unwrap(), (64, 32)).unwrap_err();
        assert!(why.starts_with("the image is 16384 x 8192 pixels"), "{why}");
        // Four colour bands (red, green, blue, yellow), read at a tenth of their size.
        let wide = dir.path().join("bands.png");
        testmedia::still("wide-png", &wide).unwrap();
        let px = mask(wide.to_str().unwrap(), (40, 10)).unwrap();
        assert_eq!(px.len(), 400);
        let band = |b: usize| px[5 * 40 + b * 10 + 5];
        let (red, green, blue, yellow) = (band(0), band(1), band(2), band(3));
        assert!(
            blue < red && red < green && green < yellow,
            "{red} {green} {blue} {yellow}"
        );
    }

    /// A mask's colours are turned to the greys the same mask has on a Mac.
    #[test]
    fn a_masks_colours_are_read_as_the_same_greys_on_both_systems() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("greys.png");
        testmedia::still("greys-png", &file).unwrap();
        crate::platform::testspec::check_greys(file.to_str().unwrap(), mask);
        let greys = Greys::new();
        assert!((0..=255).all(|v| greys.of(v, v, v) == v));
    }

    /// A still cut short in its header is damaged, not a file of another kind.
    #[test]
    fn a_still_cut_short_in_its_header_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        for kind in ["png", "jpeg", "tiff"] {
            let whole = dir.path().join(format!("whole.{kind}"));
            testmedia::still(kind, &whole).unwrap();
            let cut = dir.path().join(format!("cut.{kind}"));
            std::fs::write(&cut, &std::fs::read(&whole).unwrap()[..12]).unwrap();
            assert!(
                matches!(Image::open(cut.to_str().unwrap()), Err(Refused::Damaged(_))),
                "{kind}"
            );
        }
        let other = dir.path().join("other.bin");
        std::fs::write(&other, b"not a picture at all").unwrap();
        assert!(matches!(
            Image::open(other.to_str().unwrap()),
            Err(Refused::NotAnImage)
        ));
    }

    /// Each orientation tag puts the same picture the right way up: a 2 x 3 picture whose pixels
    /// are numbered as they are to be seen, stored as each tag says a camera stored it.
    #[test]
    fn every_orientation_tag_turns_the_picture_the_right_way_up() {
        // Seen: 1 2 / 3 4 / 5 6.
        let seen = vec![1u8, 2, 3, 4, 5, 6];
        let stored: [(u16, (u32, u32), [u8; 6]); 8] = [
            (1, (2, 3), [1, 2, 3, 4, 5, 6]),
            (2, (2, 3), [2, 1, 4, 3, 6, 5]),
            (3, (2, 3), [6, 5, 4, 3, 2, 1]),
            (4, (2, 3), [5, 6, 3, 4, 1, 2]),
            (5, (3, 2), [1, 3, 5, 2, 4, 6]),
            (6, (3, 2), [2, 4, 6, 1, 3, 5]),
            (7, (3, 2), [6, 4, 2, 5, 3, 1]),
            (8, (3, 2), [5, 3, 1, 6, 4, 2]),
        ];
        for (how, size, px) in stored {
            assert_eq!(turned::<1>(px.to_vec(), size, how), seen, "tag {how}");
        }
    }

    /// A photo stored on its side with a tag that says so is read upright, with its sides
    /// changed over, by the probe and the stage alike.
    #[test]
    fn a_tagged_jpeg_is_read_the_right_way_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("side.jpg");
        // Four bands left to right as stored (400 x 100); shown turned a quarter clockwise they
        // run top to bottom.
        testmedia::oriented_jpeg(&path, 6).unwrap();
        let image = match Image::open(path.to_str().unwrap()) {
            Ok(image) => image,
            Err(_) => panic!("not opened"),
        };
        assert_eq!(image.size(), (100, 400));
        let frame = still(path.to_str().unwrap()).unwrap();
        assert_eq!(frame.size, (100, 400));
        let at = |y: usize| {
            let i = (y * 100 + 50) * 4;
            (frame.pixels[i + 2], frame.pixels[i + 1], frame.pixels[i])
        };
        let (top, bottom) = (at(50), at(350));
        assert!(top.0 > 200 && top.1 < 60, "red at the top: {top:?}");
        assert!(bottom.0 > 200 && bottom.1 > 200, "yellow below: {bottom:?}");
    }
}
