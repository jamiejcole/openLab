// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading linear timecode (SMPTE 12M LTC) from sound: what a cue list that follows LTC reads
//! from one input channel (TRG-04).
//!
//! The wave is biphase-mark coded: the level flips at the start of every bit and again in the
//! middle of a one. The reader finds each flip with hysteresis on a level that follows the
//! signal's peak, so quiet and loud code read alike and noise below a floor reads as nothing.
//! The time between flips is a whole bit (a zero) or half a bit (half of a one), judged against
//! a running estimate of the bit's length that starts between 24 and 30 frames a second, so
//! every listed rate, and its video-speed twin, reads from its first frame. A flip at a time
//! that fits neither, or a run of halves broken by a whole bit, starts the word over.
//!
//! Bits go into an 80-bit window. The sync word at its end (sent forward) marks a frame: its
//! time fields are read as binary-coded decimal and checked, and a word that does not check is
//! counted and dropped. The sync word read the other way round (code played backwards) is
//! counted, never read as a frame. Each frame is given with the position, in samples fed, of
//! the flip that closes it: the start of the next frame.
//!
//! Work is constant per sample and nothing allocates, whatever is fed: noise, silence, a
//! square wave of another rate, NaN. It runs on the control thread, never the audio thread.

/// Bit rates read, bits a second: from below 23.976 frames a second at 80 bits to above 30.
const MIN_BIT_RATE: f64 = 23.976 * 80.0 * 0.85;
const MAX_BIT_RATE: f64 = 30.0 * 80.0 * 1.15;
/// The bit rate the estimate starts at: halfway, so a whole bit and a half bit of every rate
/// read either side of three quarters of a bit.
const START_BIT_RATE: f64 = 27.0 * 80.0;
/// The peak follower's fall, seconds to fall by e.
const PEAK_FALL: f64 = 0.02;
/// The flip threshold, as a share of the peak.
const THRESHOLD: f32 = 0.3;
/// Below this peak nothing is read: about -50 dBFS.
const FLOOR: f32 = 0.003;
/// The sync word as its 16 bits arrive (bit `i` of the value arrives `i`-th): 0011 1111 1111 1101.
const SYNC: u128 = 0b1011_1111_1111_1100;
/// The same 16 bits arriving the other way round.
const SYNC_BACKWARDS: u128 = 0b0011_1111_1111_1101;

/// One frame read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LtcFrame {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    /// The word's drop-frame flag.
    pub drop_frame: bool,
    /// Where the flip that closed it fell, in samples since the reader began (a fraction
    /// between two samples): the start of the next frame.
    pub at: f64,
    /// The frame's length in samples as its bits measured it.
    pub frame_samples: f64,
}

/// An LTC reader of one channel.
#[derive(Clone, Debug)]
pub struct LtcReader {
    /// Samples fed so far.
    pos: u64,
    last: f32,
    high: bool,
    peak: f32,
    fall: f32,
    /// Where the last flip fell, `None` before the first.
    edge: Option<f64>,
    /// The bit's length now, and its bounds, samples.
    bit: f64,
    start_bit: f64,
    min_bit: f64,
    max_bit: f64,
    /// The first half of a one was read.
    half: bool,
    /// The last 80 bits, the newest at bit 79.
    window: u128,
    /// Bits read since the last sync word (or since the word started over).
    bits: u32,
    frames: u64,
    backwards: u64,
    rejected: u64,
}

impl LtcReader {
    /// A reader of a channel at `sample_rate` (at least 1).
    pub fn new(sample_rate: u32) -> Self {
        let sr = f64::from(sample_rate.max(1));
        let start_bit = sr / START_BIT_RATE;
        Self {
            pos: 0,
            last: 0.0,
            high: false,
            peak: 0.0,
            fall: (-1.0 / (PEAK_FALL * sr)).exp() as f32,
            edge: None,
            bit: start_bit,
            start_bit,
            min_bit: sr / MAX_BIT_RATE,
            max_bit: sr / MIN_BIT_RATE,
            half: false,
            window: 0,
            bits: 0,
            frames: 0,
            backwards: 0,
            rejected: 0,
        }
    }

    /// Samples fed so far.
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Frames read so far.
    pub fn frames_read(&self) -> u64 {
        self.frames
    }

    /// Sync words read the wrong way round so far (code played backwards).
    pub fn backwards_words(&self) -> u64 {
        self.backwards
    }

    /// Words whose sync word was read but whose time did not check, so far.
    pub fn rejected_words(&self) -> u64 {
        self.rejected
    }

    /// Reads `samples`, handing each frame read to `frame` in order.
    pub fn feed(&mut self, samples: &[f32], mut frame: impl FnMut(LtcFrame)) {
        for &x in samples {
            let x = if x.is_finite() {
                x.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            self.peak = x.abs().max(self.peak * self.fall);
            let threshold = (self.peak * THRESHOLD).max(FLOOR * THRESHOLD);
            let flipped = if self.high {
                x < -threshold
            } else {
                x > threshold
            };
            if flipped && self.peak >= FLOOR {
                let target = if self.high { -threshold } else { threshold };
                let span = x - self.last;
                let frac = if span.abs() > f32::EPSILON {
                    f64::from(((target - self.last) / span).clamp(0.0, 1.0))
                } else {
                    1.0
                };
                self.high = !self.high;
                let at = self.pos as f64 - 1.0 + frac;
                self.flip(at, &mut frame);
            } else if self.peak < FLOOR {
                self.restart();
                self.edge = None;
            }
            self.last = x;
            self.pos += 1;
        }
    }

    /// The word starts over: the bits so far are no frame.
    fn restart(&mut self) {
        self.half = false;
        self.bits = 0;
    }

    fn flip(&mut self, at: f64, frame: &mut impl FnMut(LtcFrame)) {
        let Some(edge) = self.edge.replace(at) else {
            return;
        };
        let gap = at - edge;
        if gap <= 0.0 || gap > 1.5 * self.max_bit {
            // A pause: the next flip starts afresh, and so does the estimate.
            self.restart();
            self.bit = self.start_bit;
            return;
        }
        if gap > 0.75 * self.bit {
            if self.half || gap > 1.5 * self.bit {
                self.restart();
                return;
            }
            self.adapt(gap);
            self.push(false, at, frame);
        } else if gap > 0.25 * self.bit {
            self.adapt(2.0 * gap);
            if self.half {
                self.half = false;
                self.push(true, at, frame);
            } else {
                self.half = true;
            }
        } else {
            // Too short for any listed rate: a glitch, or noise.
            self.restart();
        }
    }

    fn adapt(&mut self, bit: f64) {
        self.bit = (self.bit + (bit - self.bit) * 0.125).clamp(self.min_bit, self.max_bit);
    }

    fn push(&mut self, one: bool, at: f64, frame: &mut impl FnMut(LtcFrame)) {
        self.window = (self.window >> 1) | (u128::from(one) << 79);
        self.bits = self.bits.saturating_add(1);
        if self.bits < 80 {
            return;
        }
        let sync = (self.window >> 64) & 0xFFFF;
        if sync == SYNC_BACKWARDS {
            self.backwards += 1;
            self.bits = 0;
        } else if sync == SYNC {
            self.bits = 0;
            match read_word(self.window) {
                Some(mut f) => {
                    f.at = at;
                    f.frame_samples = self.bit * 80.0;
                    self.frames += 1;
                    frame(f);
                }
                None => self.rejected += 1,
            }
        }
    }
}

/// The time in an 80-bit word, if every field is a decimal digit in range.
fn read_word(w: u128) -> Option<LtcFrame> {
    let field = |at: u32, bits: u32| ((w >> at) & ((1 << bits) - 1)) as u8;
    let digits = |units: u8, tens: u8| (units <= 9).then_some(tens * 10 + units);
    let frames = digits(field(0, 4), field(8, 2))?;
    let seconds = digits(field(16, 4), field(24, 3))?;
    let minutes = digits(field(32, 4), field(40, 3))?;
    let hours = digits(field(48, 4), field(56, 2))?;
    if frames >= 30 || seconds >= 60 || minutes >= 60 || hours >= 24 {
        return None;
    }
    Some(LtcFrame {
        hours,
        minutes,
        seconds,
        frames,
        drop_frame: field(10, 1) == 1,
        at: 0.0,
        frame_samples: 0.0,
    })
}

/// An input tap read for LTC: the ring a plain tap fills ([`crate::InputTaps::tap_plain`]) and
/// the reader of what comes out of it.
pub struct LtcTap {
    tap: rtrb::Consumer<f32>,
    reader: LtcReader,
    buf: Vec<f32>,
}

impl LtcTap {
    /// Reads `tap`, an input running at `sample_rate`.
    pub fn new(tap: rtrb::Consumer<f32>, sample_rate: u32) -> Self {
        Self {
            tap,
            reader: LtcReader::new(sample_rate),
            buf: vec![0.0; 4096],
        }
    }

    /// Reads what has arrived, at most about `max` samples: returns how many and their peak.
    pub fn read(&mut self, max: usize, mut frame: impl FnMut(LtcFrame)) -> (usize, f32) {
        let (mut taken, mut peak) = (0usize, 0.0f32);
        while taken < max {
            let n = self.tap.slots().min(self.buf.len());
            if n == 0 {
                break;
            }
            let Ok(chunk) = self.tap.read_chunk(n) else {
                break;
            };
            let (a, b) = chunk.as_slices();
            let got = a.len() + b.len();
            if let Some(da) = self.buf.get_mut(..a.len()) {
                da.copy_from_slice(a);
            }
            if let Some(db) = self.buf.get_mut(a.len()..got) {
                db.copy_from_slice(b);
            }
            chunk.commit_all();
            let got_samples = self.buf.get(..got).unwrap_or_default();
            peak = got_samples
                .iter()
                .fold(peak, |p, x| if x.is_finite() { p.max(x.abs()) } else { p });
            self.reader.feed(got_samples, &mut frame);
            taken += got;
        }
        (taken, peak)
    }

    /// The reader, for its counts.
    pub fn reader(&self) -> &LtcReader {
        &self.reader
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::FrameSource;
    use crate::ltc::{LtcSource, LtcSpec};
    use openlab_core::TimecodeRate;

    fn wave(rate: TimecodeRate, start: u32, frames: u32, sr: u32) -> Vec<f32> {
        let spec = LtcSpec {
            rate,
            start_frame: start,
            end_frame: Some(start + frames),
            sample_rate: sr,
        };
        let mut src = LtcSource::new(spec);
        let mut out = vec![0.0; usize::try_from(spec.samples()).unwrap()];
        let n = src.read(&mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn every_rate_reads_back_each_frame_and_where_it_ends() {
        for rate in TimecodeRate::ALL {
            for sr in [44_100, 48_000, 96_000] {
                let start = rate.parse("1:00:00:00").unwrap();
                let x = wave(rate, start, 40, sr);
                let mut got = Vec::new();
                LtcReader::new(sr).feed(&x, |f| got.push(f));
                // The first frame may be missed while the reader finds its place.
                assert!(got.len() >= 38, "{rate:?} {sr}: {}", got.len());
                let spf = f64::from(sr) / rate.real_fps();
                for f in &got {
                    let index = rate
                        .frame_of(
                            f.hours.into(),
                            f.minutes.into(),
                            f.seconds.into(),
                            f.frames.into(),
                        )
                        .unwrap();
                    assert_eq!(f.drop_frame, rate.drop_frame());
                    let ends = f64::from(index + 1 - start) * spf;
                    assert!(
                        (f.at - ends).abs() < 2.0,
                        "{rate:?} {sr}: {} vs {ends}",
                        f.at
                    );
                    assert!((f.frame_samples - spf).abs() < spf * 0.01);
                }
            }
        }
    }

    /// An LTC tap reads what a plain tap carried, a ring's worth at a time, stops at `max`
    /// (leaving the rest for the next read), and a non-finite sample does not make its peak.
    #[test]
    fn a_tap_reads_its_ring_in_bounded_steps_and_skips_non_finite_in_the_peak() {
        let rate = TimecodeRate::Fps30Nd;
        let mut x = wave(rate, 1000, 30, 48_000);
        x[10] = f32::NAN;
        x[11] = f32::INFINITY;
        let (mut prod, cons) = rtrb::RingBuffer::<f32>::new(x.len());
        for v in &x {
            prod.push(*v).unwrap();
        }
        let mut tap = LtcTap::new(cons, 48_000);
        let mut got = Vec::new();
        let (taken, peak) = tap.read(5000, |f| got.push(f));
        // It reads whole chunks of its buffer, so it may pass `max` by less than one.
        assert!((5000..5000 + 4096).contains(&taken), "{taken}");
        assert!(peak.is_finite() && peak > 0.1 && peak <= 1.0, "{peak}");
        let (rest, _) = tap.read(usize::MAX, |f| got.push(f));
        assert_eq!(taken + rest, x.len());
        assert!(got.len() >= 28, "{}", got.len());
        assert_eq!(tap.read(usize::MAX, |_| {}), (0, 0.0));
    }

    #[test]
    fn code_played_backwards_reads_no_frame_and_is_counted() {
        let rate = TimecodeRate::Fps25;
        let mut x = wave(rate, 1000, 20, 48_000);
        x.reverse();
        let mut r = LtcReader::new(48_000);
        let mut got = 0;
        r.feed(&x, |_| got += 1);
        assert_eq!(got, 0);
        assert!(r.backwards_words() >= 15, "{}", r.backwards_words());
    }

    #[test]
    fn quiet_code_reads_and_silence_below_the_floor_does_not() {
        let rate = TimecodeRate::Fps30Nd;
        let x: Vec<f32> = wave(rate, 0, 10, 48_000).iter().map(|v| v * 0.05).collect();
        let mut got = 0;
        LtcReader::new(48_000).feed(&x, |_| got += 1);
        assert!(got >= 8);
        let x: Vec<f32> = x.iter().map(|v| v * 0.01).collect();
        let mut got = 0;
        LtcReader::new(48_000).feed(&x, |_| got += 1);
        assert_eq!(got, 0);
    }

    #[test]
    fn noise_reads_as_no_frame() {
        // Seeded white noise at full scale, and a hum of another rate: two seconds each.
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let noise: Vec<f32> = (0..96_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            })
            .collect();
        let hum: Vec<f32> = (0..96_000)
            .map(|k| (k as f32 * 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).sin())
            .collect();
        for x in [noise, hum] {
            let mut got = 0;
            LtcReader::new(48_000).feed(&x, |_| got += 1);
            assert_eq!(got, 0);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// Whatever is fed (NaN, infinities, any rate), the reader never panics, works through
        /// it in one pass and gives only frames whose fields are in range, no more than whole
        /// words fit in what was fed.
        #[test]
        fn any_input_reads_in_one_pass_without_panic(
            sr in 1u32..400_000,
            x in proptest::collection::vec(proptest::num::f32::ANY, 0..20_000),
            chunk in 1usize..4096,
        ) {
            let mut r = LtcReader::new(sr);
            let mut got = Vec::new();
            for piece in x.chunks(chunk) {
                r.feed(piece, |f| got.push(f));
            }
            proptest::prop_assert_eq!(r.position(), x.len() as u64);
            let fit = x.len() as f64 / (80.0 * r.min_bit) + 1.0;
            proptest::prop_assert!((got.len() as f64) <= fit);
            for f in got {
                proptest::prop_assert!(f.hours < 24 && f.minutes < 60 && f.seconds < 60);
                proptest::prop_assert!(f.frames < 30 && f.at.is_finite());
            }
        }
    }
}
