// SPDX-License-Identifier: GPL-3.0-or-later

//! A small picture of a file for a Geometry preview (`openlab-stage --frame still|movie <file>
//! [<side>]`): the still, or the movie's first frame, as the stage shows it, scaled to fit `side`
//! pixels (`first_frame::MAX_FRAME_SIDE`, the most, without) and written on the output
//! (`FirstFrame::to_bytes`).
//!
//! The process does nothing else and exits: a decoder that crashes or hangs on a hostile file
//! takes only this process with it, and whoever started it (the Windows app for its own preview,
//! the engine for a joined computer's) kills one that does not answer in time (it ends
//! itself soon after that, should that be gone). It ends as failed, its reason on its error
//! output, when there is no picture; a HAP movie gives none (its frames are textures only the
//! stage's drawing unpacks).

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use openlab_core::first_frame::{FirstFrame, MAX_FRAME_SIDE, frame_size};

use super::pictures::{Frame, Source};

/// Longer than either waits for an answer (`first_frames::LIMIT` in the app, `still_reader::LIMIT`
/// in the engine).
const LONGEST: Duration = Duration::from_secs(25);

/// Writes the picture of the `kind` (`still` or `movie`) of file at `path`, no `side` of it longer
/// than said. `end_now` ends the process whatever its main thread is stuck in.
pub fn write<S: Source>(kind: &str, path: &str, side: &[String], end_now: fn() -> !) -> ExitCode {
    let side = match side {
        [] => Some(MAX_FRAME_SIDE),
        [side] => (side.parse().ok()).filter(|side| (1..=MAX_FRAME_SIDE).contains(side)),
        _ => None,
    };
    let Some(side) = side else {
        return ExitCode::from(super::USAGE_EXIT);
    };
    // Whoever would kill a hung one may be gone: none is left behind holding the file.
    std::thread::spawn(move || {
        std::thread::sleep(LONGEST);
        end_now()
    });
    let frame = match kind {
        "still" => S::still(path),
        "movie" => first_of::<S>(path),
        _ => return ExitCode::from(super::USAGE_EXIT),
    };
    match frame.and_then(|f| small(&f, side)) {
        Ok(picture) => {
            let mut out = std::io::stdout().lock();
            match (out.write_all(&picture.to_bytes())).and_then(|()| out.flush()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
        Err(why) => {
            let _ = writeln!(std::io::stderr().lock(), "{why}");
            ExitCode::FAILURE
        }
    }
}

/// The first frame the movie at `path` shows. A reader may start on frames dated before the
/// movie's start, which are never shown.
fn first_of<S: Source>(path: &str) -> Result<Frame, String> {
    let movie = S::open(path)?;
    let reader = movie.reader(0.0)?;
    let shown_from = -movie.frame_time() / 2.0;
    let found = loop {
        match movie.next(&reader) {
            Ok(Some((time, _))) if time < shown_from => {}
            Ok(Some((time, sample))) => break movie.copy(sample, time),
            Ok(None) => break Err("the movie holds no frames".into()),
            Err(why) => break Err(why),
        }
    };
    S::cancel(reader);
    found
}

/// `frame` scaled down to fit `side`, each pixel the mean of those it stands for.
fn small(frame: &Frame, side: u32) -> Result<FirstFrame, String> {
    if frame.hap.is_some() {
        return Err("a HAP movie's frames are not drawn small".into());
    }
    let whole = || "the frame is damaged (its pixels are not as many as its size says)".to_owned();
    let (w, h) = (frame.size.0 as usize, frame.size.1 as usize);
    let (to_w, to_h) = frame_size(frame.size, side).ok_or("the picture has no size")?;
    let (wide, high) = (to_w as usize, to_h as usize);
    let mut rgba = Vec::with_capacity(wide * high * 4);
    for y in 0..high {
        // At least one row and one pixel each: it is never made larger.
        let rows = y * h / high..(y + 1) * h / high;
        for x in 0..wide {
            let (from, to) = (x * w / wide, (x + 1) * w / wide);
            let mut sum = [0u64; 4];
            for row in rows.clone() {
                let start = row * frame.stride;
                let part = frame.pixels.get(start + from * 4..start + to * 4);
                for pixel in part.ok_or_else(whole)?.as_chunks::<4>().0 {
                    for (sum, byte) in sum.iter_mut().zip(pixel) {
                        *sum += u64::from(*byte);
                    }
                }
            }
            let count = (rows.len() * (to - from)).max(1) as u64;
            let [b, g, r, a] = sum.map(|s| ((s + count / 2) / count).min(255) as u8);
            rgba.extend_from_slice(&[r, g, b, if frame.opaque { 255 } else { a }]);
        }
    }
    FirstFrame::new(to_w, to_h, rgba).ok_or_else(whole)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn frame(size: (u32, u32), stride: usize, pixels: Vec<u8>) -> Frame {
        Frame {
            time: 0.0,
            size,
            pixels,
            stride,
            opaque: false,
            hap: None,
        }
    }

    #[test]
    fn a_frame_is_scaled_by_the_mean_with_its_colours_in_order() {
        // 1280 x 2, its rows padded: the left of each pair of pixels blue, the right red.
        let stride = 1280 * 4 + 16;
        let mut pixels = vec![9; stride * 2];
        for row in pixels.chunks_mut(stride) {
            for (x, p) in row[..1280 * 4]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                *p = if x % 2 == 0 {
                    [200, 0, 0, 255]
                } else {
                    [0, 0, 100, 55]
                };
            }
        }
        let mut wide = frame((1280, 2), stride, pixels);
        let made = small(&wide, 640).unwrap();
        assert_eq!(made.size(), (640, 1));
        assert!(
            made.rgba()
                .as_chunks()
                .0
                .iter()
                .all(|p| *p == [50, 0, 100, 155])
        );
        wide.opaque = true;
        let made = small(&wide, 640).unwrap();
        assert!(
            made.rgba()
                .as_chunks()
                .0
                .iter()
                .all(|p| *p == [50, 0, 100, 255])
        );
        assert_eq!(small(&wide, 320).unwrap().size(), (320, 1));
        // Fewer pixels than its size says: refused, nothing read past them.
        wide.pixels.truncate(stride);
        assert!(small(&wide, 640).is_err());
    }
}
