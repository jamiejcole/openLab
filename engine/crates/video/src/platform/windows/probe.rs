// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: the first look at a video file or still image (`openlab-stage --probe <file>`).
//!
//! Stills go through the Windows Imaging Component, every pixel decoded (a damaged file fails
//! here, not on stage); a JPEG must also end its last scan with the end-of-image marker and a
//! PNG have its end chunk, since a cut-short one decodes without an error. A movie's codec, rate and length come from
//! its own index (`mov`), and its first frame is decoded with Media Foundation, or read and
//! unwrapped for HAP, so a codec this Windows has no decoder for is a reason now, not at GO.
//!
//! The process does nothing else and exits after its one line: a decoder that crashes or hangs
//! on a hostile file takes only this process with it, and the engine kills one that does not
//! answer in time.

use std::io::Read;
use std::path::Path;

use openlab_core::video_probe::{ProbeReport, StillFormat, picture_size_plays};

use super::media::Movie;
use super::still::{Image, Refused};
use crate::platform::pictures::{Source, hap_variant};
use crate::platform::probing::{
    codec_of, fourcc_text, jpeg_ends, look, plays, png_ends, too_big, unsupported,
};

/// What the file at `path` is.
pub fn probe(path: &Path) -> ProbeReport {
    look(path, still, movie)
}

/// A still image, or `None` when Windows does not take the file for an image at all.
fn still(path: &str) -> Option<ProbeReport> {
    // A movie's container, which an image reader (HEIF) may also claim, is left to `movie`.
    let mut head = [0u8; 8];
    let read = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head));
    if read.is_ok() && crate::mov::starts_a_movie(&head) {
        return None;
    }
    let image = match Image::open(path) {
        Ok(image) => image,
        Err(Refused::NotAnImage) => return None,
        Err(Refused::Damaged(why)) => return Some(unsupported(why)),
    };
    let Some(format) = image.format else {
        return Some(unsupported(
            "the image format is not supported; use PNG, JPEG or TIFF".into(),
        ));
    };
    let (width, height) = image.size();
    if !picture_size_plays(width, height) {
        return Some(too_big(width as usize, height as usize));
    }
    if let Err(why) = image.pixels() {
        return Some(unsupported(format!(
            "the image is damaged: it cannot be decoded whole ({why})"
        )));
    }
    let cut = match format {
        StillFormat::Jpeg => !jpeg_ends(Path::new(path)),
        StillFormat::Png => !png_ends(Path::new(path)),
        StillFormat::Tiff => false,
    };
    if cut {
        return Some(unsupported(format!(
            "the image is damaged: the {} is cut short",
            if format == StillFormat::Png {
                "PNG"
            } else {
                "JPEG"
            }
        )));
    }
    Some(ProbeReport::Still {
        format,
        width,
        height,
    })
}

fn movie(path: &str) -> ProbeReport {
    let index = std::fs::File::open(path)
        .map_err(|e| format!("the file cannot be read ({e})"))
        .and_then(|mut f| crate::mov::read(&mut f, |_| false));
    let index = match index {
        Ok(index) => index,
        Err(why) => {
            return unsupported(format!("it is not a video file openLab can read: {why}"));
        }
    };
    if let Err(why) = hap_variant(index.code) {
        return unsupported(why);
    }
    let Some(codec) = codec_of(index.code) else {
        return unsupported(format!(
            "its video codec ({}) is not supported; use H.264, HEVC or HAP",
            fourcc_text(index.code)
        ));
    };
    // Opened as the stage opens it: its size is its decoder's, and its first frame is decoded.
    let first = Movie::open(path).and_then(|movie| {
        let reader = movie.reader(0.0)?;
        let (time, sample) = movie.next(&reader)?.ok_or("it holds no frames")?;
        movie.copy(sample, time)?;
        Ok((movie.size(), 1.0 / movie.frame_time(), movie.length()))
    });
    let (size, fps, duration) = match first {
        Ok(found) => found,
        Err(why) => return unsupported(format!("its first frame cannot be read: {why}")),
    };
    match plays((f64::from(size.0), f64::from(size.1)), fps, duration) {
        Ok((width, height)) => ProbeReport::Video {
            codec,
            width,
            height,
            fps,
            duration,
        },
        Err(why) => unsupported(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mov::write::{Samples, Track, movie as write_movie, picture_entry};

    /// A movie of `code` frames this Windows cannot decode (ProRes, which it has no decoder
    /// for; frames no HEVC decoder takes) is unsupported with a reason, its codec named where
    /// there is no decoder at all: its cue is broken at once, never at GO.
    #[test]
    fn a_movie_this_windows_cannot_decode_is_refused_with_its_codec() {
        let dir = tempfile::tempdir().unwrap();
        for code in [*b"apcn", *b"hvc1"] {
            let size = (64, 36);
            let data = (0..5u8).map(|n| vec![n; 300]).collect();
            let track = Track {
                entry: picture_entry(u32::from_be_bytes(code), size),
                size: Some(size),
                ticks: 2500,
                samples: Samples::Frames { each: 100, data },
                hold: 0,
                alone: Vec::new(),
            };
            let path = dir.path().join("clip.mov");
            std::fs::write(&path, write_movie(&[track])).unwrap();
            let ProbeReport::Unsupported { reason } = probe(&path) else {
                panic!("{code:?} played");
            };
            if code == *b"apcn" {
                assert!(reason.contains("apcn"), "{reason}");
            }
            assert!(reason.len() > 20, "{reason}");
        }
    }
}
