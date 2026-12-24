// SPDX-License-Identifier: GPL-3.0-or-later

//! Test support: what the test media of `openlab-stage --make-test-media ...` holds, the same on
//! every platform, and the HAP movies, which openLab writes whole itself (`hap::write` and
//! `mov::write`) since no platform encodes them. Every frame is the test card ([`crate::card`])
//! for its own frame number: a test that reads a stage back knows which frame of the file is
//! shown.

use std::path::Path;

use crate::card;
use crate::hap::write::Pack;
use crate::hap::{Variant, write};
use crate::mov::write as mov;

/// `--make-test-media <kind> <path> [frames fps]`: `kind` is `h264`, `hevc`, `prores`, or
/// `prores4444` (the card's right half below the barcode at half alpha), or `hap` (Snappy),
/// `hap-alpha` (Snappy; alpha as `prores4444`'s), `hap-q` (in Snappy chunks) or `hap-half`
/// (`hap` at half the card's width and height), any HAP kind
/// with `@<n>` after it to have every frame from `n` on damaged ([`damage`]) (with a frame count
/// and rate), a movie kind with `~still:<n>` or `~sound:<n>` after its codec to end as [`Tail`]
/// says, each with `+<format>:<channels>:<rate>` after it for every sound track it is to have
/// (`h264+pcm:2:48000`, `h264+aac:2:44100+pcm:6:48000`; see [`sound_sample`] for what a track
/// carries; `pcmb` is `pcm` carrying what a later track does, so a test tells it from another
/// file's), or `png`, `jpeg`, `tiff` (frame 0's card), `huge-png` (a black
/// PNG of 16384 x 8192 pixels, one bit each: small on disk, too many pixels to play), or the
/// geometry tests' PNGs: `wide-png` (400 x 100, four bands left to right: red, green, blue,
/// yellow), `tall-png` (100 x 400, the bands top to bottom), `alpha-png` (200 x 100, left half
/// red, right half transparent), `tiny-png` (2 x 1: red, blue). The file must not exist.
pub fn parse(
    args: &[String],
    movie: impl Fn(&str, &Path, u16, i32) -> Result<(), String>,
    still: impl Fn(&str, &Path) -> Result<(), String>,
) -> Result<(), String> {
    match args {
        [kind, path, frames, fps] => {
            let frames: u16 = frames.parse().map_err(|_| "bad frame count")?;
            let fps: i32 = fps.parse().map_err(|_| "bad frame rate")?;
            if frames == 0 || !(1..=240).contains(&fps) {
                return Err("frames and fps must be positive".into());
            }
            movie(kind, Path::new(path), frames, fps)
        }
        [kind, path] => still(kind, Path::new(path)),
        _ => Err("usage: --make-test-media <kind> <path> [frames fps]".into()),
    }
}

/// One sound track of a test movie.
pub struct Sound {
    pub aac: bool,
    /// It carries what the track after it would ([`sound_sample`]).
    pub other: bool,
    pub channels: u32,
    pub rate: u32,
}

pub fn sounds(specs: &[&str]) -> Result<Vec<Sound>, String> {
    specs
        .iter()
        .map(|spec| {
            let parts: Vec<&str> = spec.split(':').collect();
            let [format, channels, rate] = parts.as_slice() else {
                return Err(format!("bad sound track {spec}"));
            };
            let (aac, other) = match *format {
                "aac" => (true, false),
                "pcm" => (false, false),
                "pcmb" => (false, true),
                _ => return Err(format!("unknown sound format {format}")),
            };
            let channels: u32 = channels.parse().map_err(|_| "bad channel count")?;
            let rate: u32 = rate.parse().map_err(|_| "bad sample rate")?;
            if !(1..=64).contains(&channels) || !(8000..=192_000).contains(&rate) {
                return Err(format!("bad sound track {spec}"));
            }
            Ok(Sound {
                aac,
                other,
                channels,
                rate,
            })
        })
        .collect()
}

/// What sound track `track` (from 0) of a test movie holds at `frame` of its `rate` in
/// `channel`, so a test that reads the rendered output knows where in the file the sound is:
/// channel 0 rises from 0 to 0.5 over each second, channel 1 is the second's number plus one
/// over 2048 (negative in every track after the first), every further channel a constant
/// `channel / 64`.
pub fn sound_sample(track: usize, channel: u32, frame: u64, rate: u32) -> f32 {
    let rate = u64::from(rate.max(1));
    match channel {
        0 => (frame % rate) as f32 / rate as f32 * 0.5,
        1 => {
            let second = ((frame / rate + 1) as f32 / 2048.0).min(1.0);
            if track == 0 { second } else { -second }
        }
        c => c as f32 / 64.0,
    }
}

/// Frames `from..to` of sound track `track` as 16-bit little-endian PCM.
pub fn pcm(s: &Sound, track: usize, from: u64, to: u64) -> Vec<u8> {
    let track = track + usize::from(s.other);
    let mut pcm = Vec::with_capacity((to - from) as usize * s.channels as usize * 2);
    for frame in from..to {
        for channel in 0..s.channels {
            let v = (sound_sample(track, channel, frame, s.rate) * 32767.0).round() as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
        }
    }
    pcm
}

/// A HAP test movie's frames: the flavour, how they are packed, what part of the card's width
/// and height they have (1: all, 2: half), and the first damaged frame.
pub struct Hap {
    pub variant: Variant,
    pub pack: Pack,
    pub part: usize,
    pub damaged_from: Option<u16>,
}

/// The HAP kind `kind` names (`hap`, `hap-alpha`, `hap-q`, `hap-half`, each optionally `@<n>`),
/// if it is one.
pub fn hap_kind(kind: &str) -> Result<Option<Hap>, String> {
    let (name, damaged_from) = match kind.split_once('@') {
        Some((name, from)) => (
            name,
            Some(from.parse::<u16>().map_err(|_| "bad damaged frame")?),
        ),
        None => (kind, None),
    };
    let (variant, pack, part) = match name {
        "hap" => (Variant::Hap, Pack::Snappy, 1),
        "hap-alpha" => (Variant::HapAlpha, Pack::Snappy, 1),
        "hap-q" => (Variant::HapQ, Pack::Chunks(4), 1),
        "hap-half" => (Variant::Hap, Pack::Snappy, 2),
        _ if damaged_from.is_some() => return Err(format!("unknown HAP kind {name}")),
        _ => return Ok(None),
    };
    Ok(Some(Hap {
        variant,
        pack,
        part,
        damaged_from,
    }))
}

/// Damages a HAP frame, in one of four ways by frame number: cut to half, a section length
/// longer than the frame, its Snappy data overwritten, or another texture format.
pub fn damage(bytes: &mut Vec<u8>, frame: u16) {
    match frame % 4 {
        0 => bytes.truncate(bytes.len() / 2),
        1 => {
            if let Some(b) = bytes.get_mut(2) {
                *b = b.wrapping_add(1);
            }
        }
        2 => {
            for b in bytes.iter_mut().skip(8) {
                *b = 0xFF;
            }
        }
        _ => {
            if let Some(kind) = bytes.get_mut(3) {
                *kind ^= 0x01;
            }
        }
    }
}

/// The card for `frame` as straight RGBA, with the right half below the barcode at half alpha
/// when `alpha` (as a straight-alpha file holds it).
pub fn card_rgba(frame: u16, alpha: bool) -> Vec<u8> {
    let mut px = card::pixels(frame);
    if alpha {
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % card::WIDTH, i / card::WIDTH);
            if x >= card::WIDTH / 2 && y >= card::HEIGHT / 10 {
                p[3] = 128;
            }
        }
    }
    px
}

/// How a test movie ends, from `~` options after its codec: `~still:<n>` holds its last frame
/// `n` frame periods longer (the movie's length runs on with it, as a screen recording whose
/// screen stood still at the end), `~sound:<n>` has every sound track run on `n` frame periods
/// past the last frame (the movie's length is the longer track's).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tail {
    pub still: u32,
    pub sound: u32,
}

/// The codec part of `kind` without its `~` options, and the options.
pub fn tail_of(kind: &str) -> Result<(&str, Tail), String> {
    let mut parts = kind.split('~');
    let codec = parts.next().unwrap_or_default();
    let mut tail = Tail::default();
    for option in parts {
        let (name, n) = option
            .split_once(':')
            .ok_or_else(|| format!("bad movie option {option}"))?;
        let n: u32 = n
            .parse()
            .map_err(|_| format!("bad movie option {option}"))?;
        if !(1..=100_000).contains(&n) {
            return Err(format!("bad movie option {option}"));
        }
        match name {
            "still" => tail.still = n,
            "sound" => tail.sound = n,
            _ => return Err(format!("unknown movie option {name}")),
        }
    }
    Ok((codec, tail))
}

/// What the still `kind` shows (see [`parse`]; any other kind: frame 0's card): its size and
/// its pixels as RGBA.
pub fn still_pixels(kind: &str) -> (usize, usize, Vec<u8>) {
    match kind {
        "wide-png" => bands(400, 100, false),
        "tall-png" => bands(100, 400, true),
        // Left half opaque red, right half transparent.
        "alpha-png" => (
            200,
            100,
            (0..100)
                .flat_map(|_| (0..200).map(|x| if x < 100 { card::RED } else { [0; 4] }))
                .flatten()
                .collect(),
        ),
        // A band of each of `GREYS`' colours, left to right.
        #[cfg(test)]
        "greys-png" => {
            let row = (GREYS.iter()).flat_map(|([r, g, b], _)| [[*r, *g, *b, 255]; 10]);
            let row: Vec<u8> = row.flatten().collect();
            (row.len() / 4, 10, row.repeat(10))
        }
        // Two pixels: red, blue.
        "tiny-png" => (2, 1, [card::RED, card::BLUE].concat()),
        _ => (card::WIDTH, card::HEIGHT, card::pixels(0)),
    }
}

/// A picture of `width` x `height` RGBA pixels in four bands, red, green, blue and yellow:
/// left to right, or top to bottom when `down`.
pub fn bands(width: usize, height: usize, down: bool) -> (usize, usize, Vec<u8>) {
    let colours = [card::RED, card::GREEN, card::BLUE, card::YELLOW];
    let px = (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| {
                let band = if down { y * 4 / height } else { x * 4 / width };
                colours.get(band).copied().unwrap_or(card::YELLOW)
            })
        })
        .flatten()
        .collect();
    (width, height, px)
}

/// Colours, and the grey Core Graphics makes of each in a stage's mask, measured on a Mac. A mask
/// looks the same on both systems.
#[cfg(test)]
pub const GREYS: [([u8; 3], u8); 11] = [
    ([255, 0, 0], 130),
    ([0, 255, 0], 220),
    ([0, 0, 255], 70),
    ([255, 255, 0], 248),
    ([200, 100, 50], 130),
    ([0, 0, 0], 0),
    ([1, 1, 1], 1),
    ([16, 16, 16], 16),
    ([64, 64, 64], 64),
    ([128, 128, 128], 128),
    ([255, 255, 255], 255),
];

/// Holds what `read` makes of a mask of [`GREYS`]' colours (`greys-png`, at `path`) to them:
/// colours within 8, greys within 1.
#[cfg(test)]
pub fn check_greys(path: &str, read: impl Fn(&str, (u32, u32)) -> Result<Vec<u8>, String>) {
    let width = GREYS.len() * 10;
    let px = read(path, (width as u32, 10)).unwrap();
    let got: Vec<u8> = (0..GREYS.len())
        .map(|band| px[5 * width + band * 10 + 5])
        .collect();
    for ((colour, want), got) in GREYS.iter().zip(&got) {
        let within = if colour.iter().all(|v| *v == colour[0]) {
            1
        } else {
            8
        };
        assert!(
            got.abs_diff(*want) <= within,
            "{colour:?}: {got}, not {want}"
        );
    }
}

/// The sound tracks `sounds` of a movie of `frames` at `fps`, run on as `tail` says.
pub fn sound_tracks(sounds: &[Sound], frames: u16, fps: i32, tail: Tail) -> Vec<mov::Track> {
    let frames = u64::from(frames) + u64::from(tail.sound);
    sounds
        .iter()
        .enumerate()
        .map(|(track, s)| mov::Track {
            entry: mov::pcm_entry(s.channels as u16, s.rate),
            size: None,
            ticks: s.rate,
            samples: mov::Samples::Sound {
                frame: s.channels * 2,
                data: pcm(s, track, 0, frames * u64::from(s.rate) / fps.max(1) as u64),
            },
            hold: 0,
            alone: Vec::new(),
        })
        .collect()
}

/// The card's pixels `rgba` at one `part`th of its width and height.
fn reduced(rgba: &[u8], part: usize) -> Vec<u8> {
    let (px, _) = rgba.as_chunks::<4>();
    (px.chunks(card::WIDTH).step_by(part))
        .flat_map(|row| row.iter().step_by(part))
        .flatten()
        .copied()
        .collect()
}

/// Writes a HAP movie of `frames` cards at `fps` to `path`.
pub fn write_hap_movie(
    path: &Path,
    h: &Hap,
    frames: u16,
    fps: i32,
    tail: Tail,
    sounds: &[Sound],
) -> Result<(), String> {
    if sounds.iter().any(|s| s.aac) {
        return Err("a HAP test movie's sound is PCM".into());
    }
    let (w, ht) = (card::WIDTH / h.part, card::HEIGHT / h.part);
    let data = (0..frames)
        .map(|frame| {
            let rgba = reduced(&card_rgba(frame, h.variant == Variant::HapAlpha), h.part);
            let mut bytes = write::frame(h.variant, w as u32, ht as u32, &rgba, h.pack)?;
            if h.damaged_from.is_some_and(|from| frame >= from) {
                damage(&mut bytes, frame);
            }
            Ok(bytes)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let size = (w as u16, ht as u16);
    let mut tracks = vec![mov::Track {
        entry: mov::picture_entry(h.variant.code(), size),
        size: Some(size),
        ticks: fps as u32 * 100,
        samples: mov::Samples::Frames { each: 100, data },
        hold: tail.still * 100,
        alone: Vec::new(),
    }];
    tracks.extend(sound_tracks(sounds, frames, fps, tail));
    std::fs::write(path, mov::movie(&tracks)).map_err(|e| e.to_string())
}
