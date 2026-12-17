// SPDX-License-Identifier: GPL-3.0-or-later

//! The index of a QuickTime or MP4 movie: which codec its first video track holds, its size,
//! rate and length, when its first frame is shown, and where each frame's data is. A platform
//! whose media framework hands over no samples of a codec it does not know (Windows, HAP) reads
//! the frames with it, and Windows finds by it the frames a file cut short no longer holds.
//! Platform-free.
//!
//! A movie file is a row of boxes (a 32-bit big-endian size, a four-character type, then what it
//! holds, often more boxes). Every size and count is checked against the bytes there before
//! anything is read or allocated for it, so a damaged or hostile file is a reason, never a
//! panic, a hang or more memory than its index is worth.

use std::io::{Read, Seek, SeekFrom};

/// The largest index (`moov` box) read: hours of film hold a few megabytes.
const MAX_INDEX: u64 = 128 << 20;
/// Most frames a movie is read with (19 hours at 60 a second).
const MAX_SAMPLES: usize = 1 << 22;
/// Most boxes passed over at the top of a file while looking for its index.
const MAX_TOP_BOXES: usize = 10_000;

/// A movie's first video track.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// The codec's four-character code.
    pub code: u32,
    /// Its pictures' size in pixels.
    pub size: (u32, u32),
    /// Frames a second; not positive where the index does not say (a movie in fragments).
    pub fps: f64,
    /// The movie's length in seconds; not positive where the index does not say.
    pub length: f64,
    /// When its first frame is shown, in seconds of the movie: 0, unless the movie starts with a
    /// gap, or inside a frame (then before 0). `None`: the index has no frames.
    pub first: Option<f64>,
    /// Its frames in the order shown, if asked for.
    pub samples: Vec<Sample>,
    /// Test support: its whole sample description, and which frames stand alone (empty: all).
    #[cfg(any(test, feature = "test-support"))]
    pub entry: Vec<u8>,
    #[cfg(any(test, feature = "test-support"))]
    pub alone: Vec<u32>,
}

/// One frame's data in the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub offset: u64,
    pub len: u32,
    /// When it is shown, in seconds of the movie.
    pub time: f64,
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(b.try_into().ok()?))
}

fn be64(bytes: &[u8], at: usize) -> Option<u64> {
    let b = bytes.get(at..at.checked_add(8)?)?;
    Some(u64::from_be_bytes(b.try_into().ok()?))
}

/// The first box in `bytes`: its type, what it holds, and what follows it.
fn next_box(bytes: &[u8]) -> Option<([u8; 4], &[u8], &[u8])> {
    let size = be32(bytes, 0)?;
    let kind = bytes.get(4..8)?.try_into().ok()?;
    let (head, end) = match size {
        0 => (8, bytes.len()),
        1 => (16, usize::try_from(be64(bytes, 8)?).ok()?),
        n => (8, n as usize),
    };
    Some((kind, bytes.get(head..end)?, bytes.get(end..)?))
}

/// The boxes in `bytes`, up to the first that does not fit.
fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let (kind, body, rest) = next_box(bytes)?;
        bytes = rest;
        Some((kind, body))
    })
}

fn find<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(bytes).find(|(k, _)| k == kind).map(|(_, body)| body)
}

/// A table box's rows of `width` bytes: a version and flags, a count, then so many rows. Fewer
/// rows than it says are there is damage.
fn rows<'a>(body: &'a [u8], width: usize) -> Result<std::slice::ChunksExact<'a, u8>, String> {
    let count = be32(body, 4).ok_or_else(damaged)? as usize;
    let len = count.checked_mul(width).ok_or_else(damaged)?;
    let end = len.checked_add(8).ok_or_else(damaged)?;
    Ok(body
        .get(8..end)
        .ok_or_else(damaged)?
        .chunks_exact(width.max(1)))
}

fn damaged() -> String {
    "its index is damaged".into()
}

/// A header box's clock (ticks a second) and length in ticks (`mvhd`, `mdhd`: the same but for
/// where the dates before them end); a length it does not know is 0.
fn clock(body: &[u8]) -> Option<(u32, u64)> {
    let (ticks, length) = if body.first() == Some(&1) {
        let length = be64(body, 24)?;
        (be32(body, 20)?, if length == u64::MAX { 0 } else { length })
    } else {
        let length = be32(body, 16)?;
        let length = if length == u32::MAX { 0 } else { length };
        (be32(body, 12)?, u64::from(length))
    };
    (ticks > 0).then_some((ticks, length))
}

/// Where the track's own time lies in the movie: what it starts with (seconds of nothing), the
/// place in the track shown first, and where showing it ends.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Edit {
    gap: f64,
    from: i64,
    /// Seconds of the movie; infinite with no edit.
    end: f64,
}

/// The track's first edit that shows something. A later one (a movie cut and not saved whole)
/// is passed over, as the players that read one do.
fn edit(trak: &[u8], movie_ticks: u32) -> Result<Edit, String> {
    let whole = Edit {
        end: f64::INFINITY,
        ..Edit::default()
    };
    let Some(list) = find(trak, b"edts").and_then(|e| find(e, b"elst")) else {
        return Ok(whole);
    };
    let wide = list.first() == Some(&1);
    let mut gap = 0.0;
    for row in rows(list, if wide { 20 } else { 12 })? {
        let (length, from) = if wide {
            let from = be64(row, 8).map(u64::cast_signed);
            (be64(row, 0), from)
        } else {
            let from = be32(row, 4).map(|v| i64::from(v.cast_signed()));
            (be32(row, 0).map(u64::from), from)
        };
        let (length, from) = length.zip(from).ok_or_else(damaged)?;
        let seconds = length as f64 / f64::from(movie_ticks);
        if from < 0 {
            gap += seconds;
            continue;
        }
        // A length of 0 is the rest of the track (a movie written in fragments says so).
        let end = if length == 0 {
            f64::INFINITY
        } else {
            gap + seconds
        };
        return Ok(Edit { gap, from, end });
    }
    Ok(whole)
}

/// The first video track of the movie in `input`, with where its frames are if `samples` says
/// its codec's are wanted.
pub fn read(input: &mut (impl Read + Seek), samples: fn(u32) -> bool) -> Result<Track, String> {
    let index = index(input)?;
    track(&index, *b"vide", samples)
}

/// Test support: a movie's first sound track, read as [`read`] reads its first video track
/// (its size means nothing).
#[cfg(any(test, feature = "test-support"))]
pub fn read_sound(
    input: &mut (impl Read + Seek),
    samples: fn(u32) -> bool,
) -> Result<Track, String> {
    let index = index(input)?;
    track(&index, *b"soun", samples)
}

/// A track of the kind `handler` names in a movie's index.
fn track(index: &[u8], handler: [u8; 4], samples: fn(u32) -> bool) -> Result<Track, String> {
    let (movie_ticks, movie_length) = find(index, b"mvhd").and_then(clock).ok_or_else(damaged)?;
    let is = |trak: &&[u8]| {
        find(trak, b"mdia")
            .and_then(|m| find(m, b"hdlr"))
            .and_then(|h| h.get(8..12))
            == Some(handler.as_slice())
    };
    let trak = boxes(index)
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, body)| body)
        .find(is)
        .ok_or("it has no picture")?;
    let media = find(trak, b"mdia").ok_or_else(damaged)?;
    let (ticks, media_length) = find(media, b"mdhd").and_then(clock).ok_or_else(damaged)?;
    let tables = find(media, b"minf")
        .and_then(|m| find(m, b"stbl"))
        .ok_or_else(damaged)?;
    // The first sample description: what its codec is, and its pictures' size.
    let described = find(tables, b"stsd")
        .and_then(|d| d.get(8..))
        .ok_or_else(damaged)?;
    let (code, entry, _) = next_box(described).ok_or_else(damaged)?;
    let side = |at: usize| {
        let b: [u8; 2] = entry.get(at..at + 2)?.try_into().ok()?;
        Some(u32::from(u16::from_be_bytes(b)))
    };
    let size = side(24).zip(side(26)).ok_or_else(damaged)?;
    let code = u32::from_be_bytes(code);

    let lengths = find(tables, b"stts").ok_or_else(damaged)?;
    let delays = find(tables, b"ctts");
    let edit = edit(trak, movie_ticks)?;
    let seconds = |ticked: i64| {
        let at = ticked.saturating_sub(edit.from) as f64 / f64::from(ticks);
        edit.gap + at
    };
    let (count, _) = sizes(tables)?;
    // Enough of the first frames to hold the one shown first, however they were reordered.
    let first = times(lengths, delays, count.min(64))?
        .into_iter()
        .min()
        .map(seconds);
    let length = if movie_length > 0 {
        movie_length as f64 / f64::from(movie_ticks)
    } else {
        media_length as f64 / f64::from(ticks)
    };
    let mut track = Track {
        code,
        size,
        fps: rate(lengths, ticks)?,
        length,
        first,
        samples: Vec::new(),
        #[cfg(any(test, feature = "test-support"))]
        entry: described
            .get(..be32(described, 0).unwrap_or(0) as usize)
            .unwrap_or_default()
            .to_vec(),
        #[cfg(any(test, feature = "test-support"))]
        alone: match find(tables, b"stss") {
            Some(list) => rows(list, 4)?.filter_map(|r| be32(r, 0)).collect(),
            None => Vec::new(),
        },
    };
    if samples(code) {
        if count == 0 {
            return Err("its index holds no frames".into());
        }
        let shown = times(lengths, delays, count)?;
        let frame = if track.fps > 0.0 {
            1.0 / track.fps
        } else {
            0.0
        };
        track.samples = places(tables)?
            .into_iter()
            .zip(shown)
            .map(|((offset, len), ticked)| Sample {
                offset,
                len,
                time: seconds(ticked),
            })
            // The frames the edit shows any of.
            .filter(|s| s.time + frame > edit.gap + 1e-9 && s.time < edit.end)
            .collect();
        (track.samples).sort_by(|a, b| a.time.total_cmp(&b.time));
        if track.samples.is_empty() {
            return Err("its index holds no frames".into());
        }
    }
    Ok(track)
}

/// Whether a file that starts with `head` is a movie by its first box (a QuickTime or MP4 file,
/// or an image kept in the same container).
pub fn starts_a_movie(head: &[u8]) -> bool {
    const STARTS: [&[u8]; 9] = [
        b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot", b"uuid", b"styp",
    ];
    head.get(4..8).is_some_and(|kind| STARTS.contains(&kind))
}

/// The `moov` box's contents.
fn index(input: &mut (impl Read + Seek)) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| format!("the file cannot be read ({e})");
    let end = input.seek(SeekFrom::End(0)).map_err(failed)?;
    let mut at = 0u64;
    for n in 0..MAX_TOP_BOXES {
        if end.saturating_sub(at) < 8 {
            break;
        }
        input.seek(SeekFrom::Start(at)).map_err(failed)?;
        let mut head = [0u8; 16];
        let there = usize::try_from(end - at).unwrap_or(16).min(16);
        input
            .read_exact(head.get_mut(..there).unwrap_or_default())
            .map_err(failed)?;
        let kind = head.get(4..8).unwrap_or_default();
        if n == 0 && !starts_a_movie(&head) {
            return Err("it is not a movie file".into());
        }
        let (header, size) = match be32(&head, 0) {
            Some(0) => (8, end - at),
            Some(1) if there == 16 => (16, be64(&head, 8).unwrap_or(0)),
            Some(n) => (8, u64::from(n)),
            None => break,
        };
        if size < header {
            break;
        }
        if kind == b"moov" {
            let len = size - header;
            if len > MAX_INDEX || at.checked_add(size).is_none_or(|e| e > end) {
                return Err(damaged());
            }
            let mut body = vec![0; usize::try_from(len).map_err(|_| damaged())?];
            input.seek(SeekFrom::Start(at + header)).map_err(failed)?;
            input.read_exact(&mut body).map_err(failed)?;
            return Ok(body);
        }
        at = match at.checked_add(size) {
            Some(next) => next,
            None => break,
        };
    }
    Err("its index is missing: the file is cut short, or is not a movie".into())
}

/// How many frames there are, and how long each one's data is (one length for all, or its row
/// in the table).
fn sizes(tables: &[u8]) -> Result<(usize, Sizes<'_>), String> {
    if let Some(body) = find(tables, b"stsz") {
        let all = be32(body, 4).ok_or_else(damaged)?;
        let count = be32(body, 8).ok_or_else(damaged)? as usize;
        if count > MAX_SAMPLES {
            return Err(format!("it has more than {MAX_SAMPLES} frames"));
        }
        if all > 0 {
            return Ok((count, Sizes::All(all)));
        }
        let table = count
            .checked_mul(4)
            .and_then(|n| body.get(12..n.checked_add(12)?))
            .ok_or_else(damaged)?;
        return Ok((count, Sizes::Each(table)));
    }
    Err(damaged())
}

enum Sizes<'a> {
    All(u32),
    Each(&'a [u8]),
}

/// When each of the first `count` frames is shown, in the track's ticks, in file order.
fn times(lengths: &[u8], delays: Option<&[u8]>, count: usize) -> Result<Vec<i64>, String> {
    let mut out = Vec::with_capacity(count);
    let mut now = 0i64;
    'runs: for row in rows(lengths, 8)? {
        let (n, ticks) = be32(row, 0).zip(be32(row, 4)).ok_or_else(damaged)?;
        for _ in 0..n {
            if out.len() >= count {
                break 'runs;
            }
            out.push(now);
            now = now.saturating_add(i64::from(ticks));
        }
    }
    if out.len() < count {
        return Err(damaged());
    }
    let Some(delays) = delays else {
        return Ok(out);
    };
    let mut frames = out.iter_mut();
    for row in rows(delays, 8)? {
        let (n, ticks) = be32(row, 0).zip(be32(row, 4)).ok_or_else(damaged)?;
        for frame in frames.by_ref().take(n as usize) {
            // Signed in practice, whatever the box's version says.
            *frame = frame.saturating_add(i64::from(ticks.cast_signed()));
        }
    }
    Ok(out)
}

/// The frame rate: that of nearly every frame, or the average of an uneven movie; 0 when there
/// are no frames to tell from.
fn rate(lengths: &[u8], ticks: u32) -> Result<f64, String> {
    let (mut frames, mut total) = (0u64, 0u64);
    let mut most = (0u32, 0u32);
    for row in rows(lengths, 8)? {
        let (n, each) = be32(row, 0).zip(be32(row, 4)).ok_or_else(damaged)?;
        frames = frames.saturating_add(u64::from(n));
        total = total.saturating_add(u64::from(n).saturating_mul(u64::from(each)));
        if n > most.0 && each > 0 {
            most = (n, each);
        }
    }
    let ticks = f64::from(ticks);
    if most.0 > 0 && u64::from(most.0) + frames / 10 + 1 >= frames {
        return Ok(ticks / f64::from(most.1));
    }
    Ok(if total > 0 {
        frames as f64 * ticks / total as f64
    } else {
        0.0
    })
}

/// Where each frame's data is in the file, in file order.
fn places(tables: &[u8]) -> Result<Vec<(u64, u32)>, String> {
    let (count, lens) = sizes(tables)?;
    let wide = find(tables, b"co64");
    let chunks: Vec<u64> = match wide {
        Some(body) => rows(body, 8)?.filter_map(|r| be64(r, 0)).collect(),
        None => rows(find(tables, b"stco").ok_or_else(damaged)?, 4)?
            .filter_map(|r| be32(r, 0).map(u64::from))
            .collect(),
    };
    let runs: Vec<(u32, u32)> = rows(find(tables, b"stsc").ok_or_else(damaged)?, 12)?
        .filter_map(|r| be32(r, 0).zip(be32(r, 4)))
        .collect();
    let mut out = Vec::with_capacity(count);
    let mut lens = (0..count).map(|i| match &lens {
        Sizes::All(n) => Some(*n),
        Sizes::Each(table) => be32(table, i * 4),
    });
    let mut run = 0usize;
    for (n, &start) in chunks.iter().enumerate() {
        // Runs name the chunk each starts at, from 1.
        while runs
            .get(run + 1)
            .is_some_and(|&(first, _)| first as usize <= n + 1)
        {
            run += 1;
        }
        let per = runs.get(run).map_or(0, |&(_, per)| per);
        let mut at = start;
        for len in lens.by_ref().take(per as usize) {
            let len = len.ok_or_else(damaged)?;
            out.push((at, len));
            at = at.checked_add(u64::from(len)).ok_or_else(damaged)?;
        }
        if out.len() >= count {
            break;
        }
    }
    if out.len() < count {
        return Err(damaged());
    }
    Ok(out)
}

/// Test support: a movie writer of our own, for the test movies no platform writes for us. Its
/// index comes first in the file, so a test can damage the frames that follow and leave the
/// file readable. Never in a shipped stage host.
#[cfg(any(test, feature = "test-support"))]
pub mod write {
    /// One track to write.
    pub struct Track {
        /// Its whole sample description box.
        pub entry: Vec<u8>,
        /// The picture's size; `None`: a sound track.
        pub size: Option<(u16, u16)>,
        /// Its clock's ticks a second.
        pub ticks: u32,
        pub samples: Samples,
        /// Ticks the last frame is shown for past its own length.
        pub hold: u32,
        /// Which frames stand alone, from 1; empty: all.
        pub alone: Vec<u32>,
    }

    pub enum Samples {
        /// One frame each, so many ticks long.
        Frames { each: u32, data: Vec<Vec<u8>> },
        /// Sound of `frame` bytes a tick.
        Sound { frame: u32, data: Vec<u8> },
    }

    /// A box of `kind` holding `parts` one after another.
    pub fn boxed(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        let mut out = ((len + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A picture track's sample description for a codec that needs no more than its size.
    pub fn picture_entry(code: u32, (w, h): (u16, u16)) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&[0; 8]);
        body.extend_from_slice(&words(&[0, 0x200]));
        body.extend_from_slice(&w.to_be_bytes());
        body.extend_from_slice(&h.to_be_bytes());
        // 72 dots an inch across and down, no data size, one frame a sample.
        body.extend_from_slice(&words(&[0x0048_0000, 0x0048_0000, 0]));
        body.extend_from_slice(&1u16.to_be_bytes());
        body.extend_from_slice(&[0; 32]);
        body.extend_from_slice(&[0, 24, 0xFF, 0xFF]);
        boxed(&code.to_be_bytes(), &[&body])
    }

    /// A 16-bit little-endian PCM sound track's sample description: QuickTime's version 2
    /// `lpcm`, as AVFoundation writes it, which holds any number of channels at any rate.
    pub fn pcm_entry(channels: u16, rate: u32) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        // Version 2, no revision or vendor; then the fields it keeps at fixed values.
        body.extend_from_slice(&words(&[
            0x0002_0000,
            0,
            0x0003_0010,
            0xFFFE_0000,
            0x0001_0000,
        ]));
        // The description's own size, the rate, then the channels.
        body.extend_from_slice(&words(&[72]));
        body.extend_from_slice(&f64::from(rate).to_bits().to_be_bytes());
        body.extend_from_slice(&words(&[u32::from(channels), 0x7F00_0000, 16]));
        // Signed and packed (little-endian: no big-endian flag), one frame a packet.
        body.extend_from_slice(&words(&[0x4 | 0x8, u32::from(channels) * 2, 1]));
        boxed(b"lpcm", &[&body])
    }

    const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
    /// The movie's own clock, which every track's length is told in.
    const MOVIE_TICKS: u32 = 60_000;

    impl Track {
        fn chunks(&self) -> Vec<&[u8]> {
            match &self.samples {
                Samples::Frames { data, .. } => data.iter().map(Vec::as_slice).collect(),
                // A tenth of a second at a time.
                Samples::Sound { frame, data } => data
                    .chunks(((self.ticks / 10).max(1) * frame) as usize)
                    .collect(),
            }
        }

        /// How many samples, and how many ticks.
        fn length(&self) -> (u32, u32) {
            match &self.samples {
                Samples::Frames { each, data } => {
                    (data.len() as u32, data.len() as u32 * each + self.hold)
                }
                Samples::Sound { frame, data } => {
                    let n = data.len() as u32 / (*frame).max(1);
                    (n, n)
                }
            }
        }

        fn movie_length(&self) -> u32 {
            let ticks = u64::from(self.length().1) * u64::from(MOVIE_TICKS);
            (ticks / u64::from(self.ticks.max(1))) as u32
        }

        fn write(&self, id: u32, offsets: &[u32]) -> Vec<u8> {
            let (count, ticks) = self.length();
            let sound = self.size.is_none();
            let (w, h) = self.size.unwrap_or((0, 0));
            let mut tkhd = words(&[0x0000_0007, 0, 0, id, 0, self.movie_length(), 0, 0]);
            tkhd.extend_from_slice(&[0, 0, 0, 0, u8::from(sound), 0, 0, 0]);
            tkhd.extend_from_slice(&words(&MATRIX));
            tkhd.extend_from_slice(&words(&[u32::from(w) << 16, u32::from(h) << 16]));
            let mut hdlr = words(&[0]);
            hdlr.extend_from_slice(b"mhlr");
            hdlr.extend_from_slice(if sound { b"soun" } else { b"vide" });
            hdlr.extend_from_slice(&[0; 13]);
            let head = if sound {
                boxed(b"smhd", &[&[0; 8]])
            } else {
                boxed(b"vmhd", &[&words(&[1]), &[0; 8]])
            };
            let dref = boxed(
                b"dref",
                &[&words(&[0, 1]), &boxed(b"url ", &[&words(&[1])])],
            );
            let (lengths, sizes, per) = match &self.samples {
                Samples::Frames { each, data } => {
                    let last = [1, each + self.hold];
                    let lengths = if count > 1 {
                        [&[0, 2, count - 1, *each][..], &last].concat()
                    } else {
                        [&[0, 1][..], &last].concat()
                    };
                    let mut sizes = vec![0, 0, count];
                    sizes.extend(data.iter().map(|d| d.len() as u32));
                    (lengths, sizes, vec![0, 1, 1, 1, 1])
                }
                Samples::Sound { frame, .. } => {
                    let (per, n) = ((self.ticks / 10).max(1), offsets.len() as u32);
                    let left = count - per * n.saturating_sub(1);
                    let mut runs = vec![0, 1, 1, per, 1];
                    if n > 1 && left != per {
                        runs = vec![0, 2, 1, per, 1, n, left, 1];
                    } else if n == 1 {
                        runs = vec![0, 1, 1, left, 1];
                    }
                    (vec![0, 1, count, 1], vec![0, *frame, count], runs)
                }
            };
            let mut stbl = vec![
                boxed(b"stsd", &[&words(&[0, 1]), &self.entry]),
                boxed(b"stts", &[&words(&lengths)]),
                boxed(b"stsc", &[&words(&per)]),
                boxed(b"stsz", &[&words(&sizes)]),
                boxed(
                    b"stco",
                    &[&words(&[0, offsets.len() as u32]), &words(offsets)],
                ),
            ];
            if !self.alone.is_empty() {
                let rows = words(&self.alone);
                stbl.push(boxed(
                    b"stss",
                    &[&words(&[0, self.alone.len() as u32]), &rows],
                ));
            }
            let stbl: Vec<&[u8]> = stbl.iter().map(Vec::as_slice).collect();
            let minf = boxed(
                b"minf",
                &[&head, &boxed(b"dinf", &[&dref]), &boxed(b"stbl", &stbl)],
            );
            let mdhd = boxed(b"mdhd", &[&words(&[0, 0, 0, self.ticks, ticks, 0])]);
            let mdia = boxed(b"mdia", &[&mdhd, &boxed(b"hdlr", &[&hdlr]), &minf]);
            boxed(b"trak", &[&boxed(b"tkhd", &[&tkhd]), &mdia])
        }
    }

    /// The movie file of `tracks`, each track's data interleaved in pieces (a frame, or a tenth
    /// of a second of sound).
    pub fn movie(tracks: &[Track]) -> Vec<u8> {
        let chunks: Vec<Vec<&[u8]>> = tracks.iter().map(Track::chunks).collect();
        let ftyp = boxed(b"ftyp", &[b"qt  ", &words(&[0]), b"qt  "]);
        let moov = |offsets: &[Vec<u32>]| {
            let length = tracks.iter().map(Track::movie_length).max().unwrap_or(0);
            let mut mvhd = words(&[0, 0, 0, MOVIE_TICKS, length, 0x10000, 0x0100_0000, 0, 0]);
            mvhd.extend_from_slice(&words(&MATRIX));
            mvhd.extend_from_slice(&[0; 24]);
            mvhd.extend_from_slice(&words(&[tracks.len() as u32 + 1]));
            let mut parts = vec![boxed(b"mvhd", &[&mvhd])];
            for (i, (t, o)) in tracks.iter().zip(offsets).enumerate() {
                parts.push(t.write(i as u32 + 1, o));
            }
            boxed(
                b"moov",
                &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            )
        };
        let none: Vec<Vec<u32>> = chunks.iter().map(|c| vec![0; c.len()]).collect();
        let mut at = (ftyp.len() + moov(&none).len() + 8) as u32;
        let mut offsets = vec![Vec::new(); tracks.len()];
        let mut data = Vec::new();
        let most = chunks.iter().map(Vec::len).max().unwrap_or(0);
        for n in 0..most {
            for (chunks, offsets) in chunks.iter().zip(&mut offsets) {
                if let Some(chunk) = chunks.get(n) {
                    offsets.push(at);
                    at += chunk.len() as u32;
                    data.extend_from_slice(chunk);
                }
            }
        }
        [ftyp, moov(&offsets), boxed(b"mdat", &[&data])].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const HAP: u32 = u32::from_be_bytes(*b"Hap1");

    fn clip(frames: usize, hold: u32) -> write::Track {
        write::Track {
            entry: write::picture_entry(HAP, (64, 36)),
            size: Some((64, 36)),
            ticks: 2500,
            samples: write::Samples::Frames {
                each: 100,
                data: (0..frames).map(|i| vec![i as u8; i + 1]).collect(),
            },
            hold,
            alone: Vec::new(),
        }
    }

    fn sound(seconds: u32) -> write::Track {
        write::Track {
            entry: write::pcm_entry(2, 48_000),
            size: None,
            ticks: 48_000,
            samples: write::Samples::Sound {
                frame: 4,
                data: vec![7; (48_000 * 4 * seconds) as usize],
            },
            hold: 0,
            alone: Vec::new(),
        }
    }

    fn all(_: u32) -> bool {
        true
    }

    /// A movie's first video track is read whole: its codec, size, rate, length (its last
    /// frame's hold or a longer sound track counted), and every frame's own bytes and time.
    #[test]
    fn a_movies_frames_are_found_where_they_are() {
        let file = write::movie(&[clip(10, 0), sound(1)]);
        let t = read(&mut Cursor::new(&file), all).unwrap();
        assert_eq!((t.code, t.size, t.fps), (HAP, (64, 36), 25.0));
        assert_eq!((t.length, t.first), (1.0, Some(0.0)));
        assert_eq!(t.samples.len(), 10);
        for (i, s) in t.samples.iter().enumerate() {
            let from = s.offset as usize;
            assert_eq!(&file[from..from + s.len as usize], vec![i as u8; i + 1]);
            assert!((s.time - i as f64 / 25.0).abs() < 1e-9);
        }
        let held = write::movie(&[clip(10, 1500)]);
        let t = read(&mut Cursor::new(&held), |_| false).unwrap();
        assert_eq!((t.fps, t.length), (25.0, 1.0));
        assert!(t.samples.is_empty(), "not asked for");
    }

    /// `file` with an edit list in its first track: each row a length in the movie's ticks (60000
    /// a second) and a place in the track's (2500), -1 for a gap. (The sample offsets no longer
    /// hold: only times are read.)
    fn edited(file: &[u8], rows: &[(u32, i32)]) -> Vec<u8> {
        let mut list = [0u32, rows.len() as u32]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect::<Vec<_>>();
        for (length, from) in rows {
            list.extend_from_slice(&length.to_be_bytes());
            list.extend_from_slice(&from.to_be_bytes());
            list.extend_from_slice(&[0, 1, 0, 0]);
        }
        let edts = write::boxed(b"edts", &[&write::boxed(b"elst", &[&list])]);
        let mut out = file.to_vec();
        let grow = |out: &mut Vec<u8>, at: usize| {
            let size = be32(out, at).unwrap() + edts.len() as u32;
            out[at..at + 4].copy_from_slice(&size.to_be_bytes());
        };
        let find = |out: &[u8], kind: &[u8]| out.windows(4).position(|w| w == kind).unwrap() - 4;
        let (moov, trak) = (find(&out, b"moov"), find(&out, b"trak"));
        grow(&mut out, moov);
        grow(&mut out, trak);
        out.splice(trak + 8..trak + 8, edts);
        out
    }

    /// An edit list moves the frames: one that starts inside the track shows the frame there
    /// from the start, and a gap before it delays the first.
    #[test]
    fn an_edit_list_says_when_the_first_frame_is_shown() {
        let file = write::movie(&[clip(10, 0)]);
        // From the middle of frame 3, for four frames.
        let cut = edited(&file, &[(9600, 350)]);
        let t = read(&mut Cursor::new(&cut), all).unwrap();
        let times: Vec<f64> = t.samples.iter().map(|s| s.time).collect();
        assert_eq!(times.len(), 5, "frames 3 to 7: {times:?}");
        assert!((times[0] + 0.02).abs() < 1e-9, "{times:?}");
        assert!((t.first.unwrap() + 0.14).abs() < 1e-9);
        let late = edited(&file, &[(30_000, -1), (24_000, 0)]);
        let t = read(&mut Cursor::new(&late), all).unwrap();
        assert!((t.first.unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(t.samples.len(), 10);
    }

    /// A file that is no movie, or is cut short or changed anywhere in its index, is a reason or
    /// a movie, never a panic, a hang or memory beyond its own size.
    #[test]
    fn damaged_indexes_never_panic() {
        assert!(read(&mut Cursor::new(b"\x89PNG\r\n\x1a\n........"), all).is_err());
        assert!(read(&mut Cursor::new(b""), all).is_err());
        let file = write::movie(&[clip(10, 0), sound(1)]);
        let index = be32(&file, 20).unwrap() as usize + 20;
        for cut in 0..index {
            assert!(read(&mut Cursor::new(&file[..cut]), all).is_err());
        }
        let file = edited(&file, &[(24_000, 0)]);
        for at in 20..index + 36 {
            for value in [0, 1, 0x7F, 0xFF, file[at] ^ 0x80] {
                let mut bad = file.clone();
                bad[at] = value;
                let _ = read(&mut Cursor::new(&bad), all);
            }
        }
    }
}
