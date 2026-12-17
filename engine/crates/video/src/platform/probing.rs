// SPDX-License-Identifier: GPL-3.0-or-later

//! The parts of the first look at a file (`openlab-stage --probe <file>`) that are the same on
//! every platform: what a codec's code names, and which sizes, rates and lengths play.

use std::path::Path;

use openlab_core::video_probe::{
    MAX_PICTURE_PIXELS, MAX_VIDEO_PIXELS, ProbeReport, VideoCodec, picture_size_plays,
};

use crate::hap::Variant;

/// What the file at `path` is, by the platform's look at a still (`None`: the file is not an
/// image at all) and else at a movie.
pub fn look(
    path: &Path,
    still: impl Fn(&str) -> Option<ProbeReport>,
    movie: impl Fn(&str) -> ProbeReport,
) -> ProbeReport {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ProbeReport::Missing,
        Err(e) => return unsupported(format!("the file cannot be read ({e})")),
        Ok(m) if !m.is_file() => return unsupported("it is not a file".into()),
        Ok(_) => {}
    }
    let Some(text) = path.to_str() else {
        return unsupported("its path is not valid Unicode".into());
    };
    if let Some(report) = still(text) {
        return report;
    }
    movie(text)
}

pub fn unsupported(reason: String) -> ProbeReport {
    ProbeReport::Unsupported { reason }
}

fn side(n: f64) -> Option<u32> {
    let n = n.round();
    (n >= 1.0 && n <= f64::from(MAX_VIDEO_PIXELS)).then_some(n as u32)
}

/// Whether a movie of `size` pixels, `fps` frames a second and `seconds` long plays: its size and
/// rate as the probe reports them, or why not.
pub fn plays(size: (f64, f64), fps: f64, seconds: f64) -> Result<(u32, u32), String> {
    let (Some(width), Some(height)) = (side(size.0), side(size.1)) else {
        return Err(format!(
            "the picture is {} x {} pixels; at least 1 and at most {MAX_VIDEO_PIXELS} a side plays",
            size.0, size.1
        ));
    };
    if !picture_size_plays(width, height) {
        return Err(format!(
            "the picture is {width} x {height} pixels; at most {MAX_PICTURE_PIXELS} pixels in all \
             play"
        ));
    }
    if !(fps.is_finite() && fps > 0.0 && fps <= openlab_core::video_probe::MAX_FRAME_RATE) {
        return Err("its frame rate cannot be read".into());
    }
    if !(seconds.is_finite() && seconds > 0.0 && seconds <= openlab_core::MAX_TIME) {
        return Err("its length cannot be read".into());
    }
    Ok((width, height))
}

/// Why an image of `w` x `h` pixels, more than plays, is refused.
pub fn too_big(w: usize, h: usize) -> ProbeReport {
    unsupported(format!(
        "the image is {w} x {h} pixels; at most {MAX_VIDEO_PIXELS} a side and \
         {MAX_PICTURE_PIXELS} pixels in all play"
    ))
}

/// Whether the JPEG at `path` has an end-of-image marker after its last start-of-scan: a file
/// cut short in its picture data has none. Inside scan data a 0xFF byte is always followed by
/// 0x00 or a restart marker, so the two markers cannot be mistaken for picture data.
pub fn jpeg_ends(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let last_scan = bytes.windows(2).rposition(|w| w == [0xFF, 0xDA]);
    let Some(scan) = last_scan else {
        return false;
    };
    bytes
        .get(scan..)
        .is_some_and(|rest| rest.windows(2).any(|w| w == [0xFF, 0xD9]))
}

/// Whether the PNG at `path` has its end chunk after its data: a file cut short has none (the
/// Windows reader fills a cut-short PNG in without an error).
#[cfg(windows)]
pub fn png_ends(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| {
        let data = bytes.windows(4).rposition(|w| w == b"IDAT");
        let end = bytes
            .windows(8)
            .rposition(|w| w == [0, 0, 0, 0, b'I', b'E', b'N', b'D']);
        data.zip(end).is_some_and(|(data, end)| end > data)
    })
}

/// The codec a movie track's four-character code names, if openLab plays it.
pub fn codec_of(code: u32) -> Option<VideoCodec> {
    match &code.to_be_bytes() {
        b"avc1" | b"avc3" => Some(VideoCodec::H264),
        b"hvc1" | b"hev1" => Some(VideoCodec::Hevc),
        b"apco" | b"apcs" | b"apcn" | b"apch" | b"ap4h" | b"ap4x" => Some(VideoCodec::ProRes),
        _ => match Variant::of_code(code)? {
            Variant::Hap => Some(VideoCodec::Hap),
            Variant::HapAlpha => Some(VideoCodec::HapAlpha),
            Variant::HapQ => Some(VideoCodec::HapQ),
        },
    }
}

pub fn fourcc_text(code: u32) -> String {
    code.to_be_bytes()
        .iter()
        .map(|&b| if b.is_ascii_graphic() { b as char } else { '?' })
        .collect()
}
