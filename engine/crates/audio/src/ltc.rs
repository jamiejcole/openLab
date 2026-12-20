// SPDX-License-Identifier: GPL-3.0-or-later

//! Linear timecode (SMPTE 12M LTC) made as sound: the source a Timecode cue's voice streams.
//!
//! Each frame is an 80-bit word (time in BCD, the drop-frame flag, the polarity bit, the sync
//! word 0x3FFD) sent least significant bit first, biphase-mark coded: the level flips at the
//! start of every bit and again in the middle of a one. Sample `k` of the stream is placed by
//! exact integer arithmetic on the real frame rate, so no rounding builds up over a long run and
//! the frames advance with the device's own sample clock, which consumes the stream.
//!
//! A reader counts a bit cell only once the edge that opens the next one closes it, so after
//! the end frame the stream sends that edge, holds it half a bit and falls silent: without it
//! the end frame's last bit, and so the frame, is never read. A cue with no end has no tail:
//! its stream is one whole day of labels from the start frame, wrapping at midnight, which the
//! voice loops until it is stopped.
//!
//! It is read on a disk worker, never on the audio thread; a read allocates nothing.

use openlab_core::TimecodeRate;

use crate::MediaError;
use crate::decode::{FrameSource, MediaInfo};

/// Peak level of the square wave: -6 dBFS.
pub const LTC_LEVEL: f32 = 0.501_187_2;
/// 10 %-90 % rise time of each edge, seconds (SMPTE allows 25 µs ± 5).
const RISE_SECONDS: f64 = 25e-6;
/// Half-bits in a frame.
const HALVES: u64 = 160;
/// Half-bits after the end frame: the closing edge held for one, then one falling to silence.
const TAIL_HALVES: u64 = 2;

/// What a Timecode cue sends, at one sample rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LtcSpec {
    pub rate: TimecodeRate,
    pub start_frame: u32,
    /// `None`: no end; the stream is one whole day of labels, looped until stopped.
    pub end_frame: Option<u32>,
    pub sample_rate: u32,
}

impl LtcSpec {
    /// Frames of the stream at `sample_rate`: from the start through the end frame and the
    /// closing edge's [`TAIL_HALVES`], or one whole day with no end. At least 1, so an empty
    /// cue still makes a stream (silent; it ends at once).
    pub fn samples(&self) -> u64 {
        let (num, den) = self.rate.real_fps_ratio();
        // ceil(halves * den * sr / (HALVES * num))
        let n = u128::from(self.halves()) * u128::from(den) * u128::from(self.sample_rate);
        let d = u128::from(HALVES) * u128::from(num.max(1));
        u64::try_from(n.div_ceil(d)).unwrap_or(u64::MAX).max(1)
    }

    /// Half-bits the stream lasts.
    fn halves(&self) -> u64 {
        match self.end_halves() {
            Some(0) => 0,
            Some(end) => end + TAIL_HALVES,
            None => u64::from(self.rate.frames_per_day()) * HALVES,
        }
    }

    /// The half-bit the end frame would start on; `None` with no end.
    fn end_halves(&self) -> Option<u64> {
        let end = self.end_frame?;
        Some(u64::from(end.saturating_sub(self.start_frame)) * HALVES)
    }

    /// What a probe of it reads: one channel at its sample rate.
    pub fn info(&self) -> MediaInfo {
        MediaInfo::new(1, self.sample_rate.max(1), self.samples())
    }
}

/// The 80-bit word of the frame labelled `h:m:s:f`, bit `i` sent `i`-th.
pub fn frame_word(rate: TimecodeRate, (h, m, s, f): (u32, u32, u32, u32)) -> u128 {
    let mut w: u128 = 0;
    let mut put = |value: u32, at: u32, bits: u32| {
        w |= u128::from(value & ((1 << bits) - 1)) << at;
    };
    put(f % 10, 0, 4);
    put(f / 10, 8, 2);
    put(u32::from(rate.drop_frame()), 10, 1);
    put(s % 10, 16, 4);
    put(s / 10, 24, 3);
    put(m % 10, 32, 4);
    put(m / 10, 40, 3);
    put(h % 10, 48, 4);
    put(h / 10, 56, 2);
    // Sync word, in the order sent: 0011 1111 1111 1101.
    for (i, bit) in [0u8, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1]
        .iter()
        .enumerate()
    {
        w |= u128::from(*bit) << (64 + i);
    }
    // The polarity bit makes the count of zeros even, so every frame starts on the same level.
    let polarity = if rate.nominal_fps() == 25 { 59 } else { 27 };
    let zeros = 80 - (w & ((1u128 << 80) - 1)).count_ones();
    if zeros % 2 == 1 {
        w |= 1u128 << polarity;
    }
    w
}

/// The LTC stream of a [`LtcSpec`].
pub(crate) struct LtcSource {
    spec: LtcSpec,
    total: u64,
    /// Next sample to read.
    pos: u64,
    /// The frame whose word is cached, and the word.
    frame: Option<u64>,
    word: u128,
    /// One-pole smoothing of the edges: coefficient and last output.
    coef: f32,
    y: f32,
}

impl LtcSource {
    pub(crate) fn new(spec: LtcSpec) -> Self {
        let sr = f64::from(spec.sample_rate.max(1));
        // A one-pole filter rises 10 %-90 % in 2.197 time constants.
        let tau = RISE_SECONDS / 2.197;
        let coef = (1.0 - (-1.0 / (tau * sr)).exp()) as f32;
        LtcSource {
            spec,
            total: spec.samples(),
            pos: 0,
            frame: None,
            word: 0,
            coef,
            y: 0.0,
        }
    }

    /// The half-bit sample `k` falls in, counted from the start frame.
    fn half_bit(&self, k: u64) -> u64 {
        let (num, den) = self.spec.rate.real_fps_ratio();
        let n = u128::from(k) * u128::from(HALVES) * u128::from(num);
        let d = u128::from(den) * u128::from(self.spec.sample_rate.max(1));
        u64::try_from(n / d).unwrap_or(u64::MAX)
    }

    /// The square wave's level (±1, or 0 once silent) at sample `k`, before smoothing.
    fn level(&mut self, k: u64) -> f32 {
        let hb = self.half_bit(k);
        if let Some(end) = self.spec.end_halves()
            && hb >= end
        {
            // Every frame ends low, so the edge that closes the end frame rises.
            return if hb == end && end > 0 { 1.0 } else { 0.0 };
        }
        let frame = hb / HALVES;
        if self.frame != Some(frame) {
            // Labels wrap at midnight: a cue with no end runs past it.
            let day = u64::from(self.spec.rate.frames_per_day().max(1));
            let index = u64::from(self.spec.start_frame).saturating_add(frame) % day;
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            self.word = frame_word(self.spec.rate, self.spec.rate.fields(index));
            self.frame = Some(frame);
        }
        let h = hb % HALVES;
        let bit = h / 2;
        let ones_before = (self.word & ((1u128 << bit) - 1)).count_ones() as u64;
        let mid_flip = u64::from(h % 2 == 1 && (self.word >> bit) & 1 == 1);
        // Every frame starts low (an even number of flips in each frame).
        let flips = bit + 1 + ones_before + mid_flip;
        if flips % 2 == 1 { 1.0 } else { -1.0 }
    }
}

impl FrameSource for LtcSource {
    fn channels(&self) -> usize {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.spec.sample_rate.max(1)
    }

    fn seek(&mut self, frame: u64) -> Result<(), MediaError> {
        self.pos = frame.min(self.total);
        // A seek lands on a settled level, as if the wave had been running.
        let k = self.pos;
        self.y = self.level(k) * LTC_LEVEL;
        Ok(())
    }

    fn read(&mut self, out: &mut [f32]) -> Result<usize, MediaError> {
        let left = self.total - self.pos;
        let n = out.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        for (i, o) in out.iter_mut().take(n).enumerate() {
            let target = self.level(self.pos + i as u64) * LTC_LEVEL;
            self.y += self.coef * (target - self.y);
            *o = self.y;
        }
        self.pos += n as u64;
        Ok(n)
    }
}

/// A Timecode cue's LTC as plain samples: what a reader is tried on, or a virtual input feeds.
pub struct LtcSignal(LtcSource);

impl LtcSignal {
    pub fn new(spec: LtcSpec) -> Self {
        Self(LtcSource::new(spec))
    }

    /// The next samples into `out`; how many there were (fewer at the stream's end).
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.0.read(out).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_ends_in_the_sync_word_and_has_an_even_count_of_zeros() {
        for rate in TimecodeRate::ALL {
            for frame in [0, 1, 1799, 1800, 17_982, rate.max_frame()] {
                let w = frame_word(rate, rate.fields(frame));
                assert_eq!((w >> 64) & 0xFFFF, 0b1011_1111_1111_1100, "{rate:?}");
                assert_eq!((80 - (w & ((1u128 << 80) - 1)).count_ones()) % 2, 0);
                assert_eq!((w >> 10) & 1 == 1, rate.drop_frame());
            }
        }
    }

    fn spec(start: u32, end: Option<u32>) -> LtcSpec {
        LtcSpec {
            rate: TimecodeRate::Fps25,
            start_frame: start,
            end_frame: end,
            sample_rate: 48_000,
        }
    }

    #[test]
    fn a_stream_with_an_end_closes_its_last_frame_with_an_edge_then_falls_silent() {
        // One frame (1920 samples) and one bit (24): the edge, held half a bit, then silence.
        let s = spec(5, Some(6));
        assert_eq!(s.samples(), 1944);
        let mut src = LtcSource::new(s);
        let mut out = vec![0.0f32; 2000];
        assert_eq!(src.read(&mut out).unwrap(), 1944);
        assert!(out[1919] < -0.9 * LTC_LEVEL, "{}", out[1919]);
        assert!(out[1922..1932].iter().all(|v| *v > 0.9 * LTC_LEVEL));
        assert!(out[1943].abs() < 1e-4, "{}", out[1943]);
        // An empty stream is one silent sample.
        let mut empty = LtcSource::new(spec(5, Some(5)));
        assert_eq!(empty.spec.samples(), 1);
        assert_eq!(empty.read(&mut out).unwrap(), 1);
        assert_eq!(out[0], 0.0);
    }

    #[test]
    fn a_stream_with_no_end_is_a_day_of_labels_wrapping_at_midnight() {
        let s = spec(10, None);
        assert_eq!(s.samples(), 86_400 * 48_000);
        let mut src = LtcSource::new(s);
        // Its last frame is the one before the start: the loop goes on from there unbroken.
        src.seek(s.samples() - 1920).unwrap();
        let mut out = vec![0.0f32; 1920];
        assert_eq!(src.read(&mut out).unwrap(), 1920);
        let rate = TimecodeRate::Fps25;
        assert_eq!(src.word, frame_word(rate, rate.fields(9)));
        // Midnight: the frame after 23:59:59:24 is 0:00:00:00.
        let day = u64::from(rate.frames_per_day());
        src.seek((day - 10) * 1920).unwrap();
        assert_eq!(src.word, frame_word(rate, rate.fields(0)));
    }
}
