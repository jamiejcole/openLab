// SPDX-License-Identifier: GPL-3.0-or-later

//! Live audio input (AUD-20): the callback side of an input stream and the taps that carry its
//! channels to the voices of Mic cues.
//!
//! An input stream's callback owns an [`InputHost`]. Each Mic cue voice reads its own ring, like
//! a disk-streamed voice; the ring's producer is a [`Tap`] the control thread hands to the host
//! through a preallocated queue ([`InputTaps::tap`]). On every callback the host copies the
//! tap's channels into its ring. Nothing on this path allocates, locks or logs: taps arrive and
//! leave as boxes moved through `rtrb` queues, and one whose voice is gone (its consumer
//! dropped) goes back to the control thread to be freed ([`InputTaps::collect`]).
//!
//! **Latency and drift** (QLab 5 manual p. 187). The input and output callbacks run on their
//! own clocks (two devices, or one device's separate input and output streams), and the output
//! may run at another rate. Each tap resamples its channels into its ring (4-point cubic
//! interpolation) at the rates' ratio times a small correction it steers itself. Read at a
//! lower rate, its channels first go through a low-pass (inverse Chebyshev, 50 dB down from the
//! output's Nyquist frequency up), so nothing folds back into the audio. The ring
//! holds a steady cushion: the output's block plus the larger of the output's block and the
//! input's callback, just as many frames behind the input as the two buffers.
//!
//! The voice reads whole blocks, so the fill steps by a block wherever the output's block falls
//! past an input callback (every 107 s for two 512-frame clocks 100 ppm apart) and says nothing
//! of the clocks in between. The tap measures the drift from those corners alone: the lead (the
//! input's frames, at the output's rate, the voice has not read; what the tap writes does not
//! move it) has new highs (or lows) only there, and they lie on a line whose slope is the drift.
//! The correction is that drift, plus a gentle pull of the ring's mean fill (the fill with the
//! steps taken out) to the cushion; it is bounded by [`MAX_CORRECTION`] and slews slowly, so
//! the pitch never moves by an audible step. Until two corners half a block apart are seen, a
//! step of the fill is pulled back faster than it came, and past a block from the cushion the
//! fill is pulled hard. Only an input whose clock is further off than the bound nearly empties
//! or overfills the ring: a callback is then written twice, or dropped, and counted
//! ([`InputMonitor::repeated_frames`], [`InputMonitor::dropped_frames`]). A new tap writes the
//! cushion as silence first and nothing more until its voice reads; what the voice's first
//! block took of it is then made up with more silence, so the voice starts a cushion ahead
//! whichever of its block and the input's callback came first.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::guests::GUEST_TAPS;
use crate::output::{DeviceMonitor, DeviceShared, HostError, no_alloc_in_debug};

/// Live taps one input stream feeds at once (Mic cue voices, primed or playing).
pub const MAX_TAPS: usize = 32;
/// Input channels openLab reads from one device; a device with more opens at its own count
/// and the channels above this are not read.
pub const MAX_INPUT_CHANNELS: usize = 64;
/// Frames the host converts at a time (larger callbacks are taken in pieces).
pub const INPUT_SCRATCH_FRAMES: usize = 1024;
/// The largest output block and input callback, in frames (each at its own device's rate), a
/// tap's ring is sized for: larger ones still play, but may overflow the ring (counted).
pub const MAX_CALLBACK_FRAMES: usize = 4096;
/// The most a tap's correction moves its rate from the rates' ratio, either way (5000 ppm).
pub const MAX_CORRECTION: f64 = 0.005;
/// Output rate over input rate a tap resamples at most, and one over it at least.
pub const MAX_RATE_RATIO: f64 = 8.0;
/// A tap's ring: this many of the largest blocks and callbacks, at the rates' ratio.
const RING_CALLBACKS: f64 = 6.0;
/// Frames before the read position the interpolation looks at: one before, the two it lies
/// between and one after, so the output is two frames behind the input.
const HISTORY: usize = 3;
/// The correction moves this much (a fraction of the rate) per block the fill is past its floor
/// (one block) or its ceiling, at once: the strong pull that keeps the ring from running dry or
/// over while the drift is not yet measured.
const KP: f64 = 0.003;
/// Once the drift is measured, the correction moves this much per block the ring's mean fill is
/// off its cushion: a gentle pull, a 0.64-block offset is worth about 200 ppm.
const KF: f64 = 3e-4;
/// Before the drift is measured, the fill is brought back to where it was at the start of
/// tracking this many times faster than it has moved away since.
const RECOVER: f64 = 3.0;
/// Output frames, in the larger of the output block and the input callback, the read clock's
/// envelope is watched before its corners count: long enough for the fill's pattern of whole
/// blocks to show its full range.
const WARM: f64 = 32.0;
/// Output frames after which the drift is tracked afresh, so the sums stay exact.
const TRACK_LIMIT: f64 = 4_294_967_296.0;
/// The most the correction moves per block (10 ppm): 2000 ppm is reached in 200 blocks.
const SLEW: f64 = 1e-5;
/// Blocks the ring's fill is smoothed over before it steers.
const SMOOTHING_BLOCKS: f64 = 16.0;
/// A change of the cushion by more than this fraction of the larger of the output block and the
/// input callback (the output's block changed) makes the cushion up again at once.
const RESYNC: f64 = 0.4;

/// Below this ratio of output rate to input rate a tap low-passes its input before reading it:
/// what lies between the two rates' Nyquist frequencies would fold back into the audio. Just
/// below 1 that is a sliver at the very top of the input, not worth the filter.
const ALIAS_BELOW: f64 = 0.99;
/// The low-pass: an inverse Chebyshev of this order (in biquads of two), flat through the band,
/// at least `ALIAS_STOP_DB` down from the output's Nyquist frequency up: 0.5 dB down at about
/// 0.44 of the output's rate.
const ALIAS_ORDER: usize = 12;
const ALIAS_STOP_DB: f64 = 50.0;

/// A sample type an input stream delivers. Integers map full scale to +-1.
pub trait InputSample: Copy {
    fn to_f32(self) -> f32;
}

impl InputSample for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}

impl InputSample for f64 {
    fn to_f32(self) -> f32 {
        self as f32
    }
}

impl InputSample for i16 {
    fn to_f32(self) -> f32 {
        f32::from(self) / 32_768.0
    }
}

impl InputSample for u16 {
    fn to_f32(self) -> f32 {
        (f32::from(self) - 32_768.0) / 32_768.0
    }
}

impl InputSample for i32 {
    fn to_f32(self) -> f32 {
        (f64::from(self) / 2_147_483_648.0) as f32
    }
}

/// One second-order section of the low-pass (transposed direct form II, `a0` 1).
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

/// The low-pass for a tap read at `ratio` times its input's rate: none at `ALIAS_BELOW` and up.
/// Designed on the control thread when the tap is made.
fn anti_alias(ratio: f64) -> Vec<Biquad> {
    use std::f64::consts::PI;
    if !(ratio > 0.0 && ratio < ALIAS_BELOW) {
        return Vec::new();
    }
    let order = ALIAS_ORDER as f64;
    let eps = 1.0 / (10f64.powf(ALIAS_STOP_DB / 10.0) - 1.0).sqrt();
    let mu = (1.0 / eps).asinh() / order;
    // The stopband's edge (the output's Nyquist frequency, in cycles of the input), prewarped.
    let w = (PI * 0.5 * ratio).tan();
    (1..=ALIAS_ORDER / 2)
        .map(|k| {
            let theta = PI * (2 * k - 1) as f64 / (2.0 * order);
            // The Chebyshev pole, inverted onto the stopband's edge; the zero on it.
            let (re, im) = (-mu.sinh() * theta.sin(), mu.cosh() * theta.cos());
            let r = re * re + im * im;
            let (pr, pq) = (w * re / r, -w * im / r);
            let zero = (w / theta.cos()).powi(2);
            let (c1, c0) = (-2.0 * pr, pr * pr + pq * pq);
            // Bilinear transform, scaled to unit gain at 0 Hz.
            let d0 = 1.0 + c1 + c0;
            let gain = c0 / zero / d0;
            Biquad {
                b0: (1.0 + zero) * gain,
                b1: 2.0 * (zero - 1.0) * gain,
                b2: (1.0 + zero) * gain,
                a1: 2.0 * (c0 - 1.0) / d0,
                a2: (1.0 - c1 + c0) / d0,
            }
        })
        .collect()
}

/// One of the taps set aside for guests, given back when the tap is freed.
struct GuestTap(Arc<AtomicUsize>);

impl GuestTap {
    fn take(taken: &Arc<AtomicUsize>) -> Option<Self> {
        let more = |n: usize| (n < GUEST_TAPS).then_some(n + 1);
        (taken.try_update(Ordering::AcqRel, Ordering::Acquire, more)).ok()?;
        Some(Self(Arc::clone(taken)))
    }
}

impl Drop for GuestTap {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One voice's share of the input: device channels `first..first + channels` (0-based),
/// resampled and interleaved into `producer`.
pub struct Tap {
    producer: Producer<f32>,
    first: usize,
    channels: usize,
    /// Output rate over input rate.
    ratio: f64,
    /// The last [`HISTORY`] input frames of the tap's channels before the piece being read.
    history: Vec<f32>,
    /// Where the next output frame is read, in input frames from the first of `history`.
    pos: f64,
    /// The correction now (a fraction: at 0.001 each input frame makes 1000 ppm more output
    /// frames).
    correction: f64,
    /// The drift last measured: the fraction of the input's frames, at the output's rate, the
    /// voice reads fewer (more, when negative). Kept when tracking starts again.
    drift: f64,
    /// Output frames the input's clock has given since tracking began, and how many of them the
    /// voice has not read: the lead, which moves with the two clocks alone, never with what the
    /// tap writes.
    clock: f64,
    lead: f64,
    /// The lead's highest and lowest corners.
    high: Edge,
    low: Edge,
    /// The smoothed fill when the corners began to count.
    reference: Option<f64>,
    /// The ring's fill before a callback writes, smoothed; `None` until the voice reads.
    fill: Option<f64>,
    /// Frames the ring held after the last callback wrote (a fall since: the voice reads).
    after: usize,
    /// Silence still to write ahead of the input: the cushion of a new tap.
    cushion: usize,
    /// The fill the ring is held at; `None` before the first callback.
    target: Option<f64>,
    /// The output's block changed: the fill goes to the new cushion before it steers again.
    resync: bool,
    /// What this callback does with its frames.
    mode: Mode,
    /// A plain copy for a reader ([`InputTaps::tap_plain`]): no cushion and no steering.
    plain: bool,
    /// The low-pass (empty: none), its state (`alias.len()` sections a channel), and the
    /// piece it gives.
    alias: Vec<Biquad>,
    alias_state: Vec<[f64; 2]>,
    filtered: Vec<f32>,
    /// It is a guest's, in the host's slots for guests.
    guest: Option<GuestTap>,
}

/// What a callback does with its frames in one tap. `counted`: drift the correction could not
/// follow (logged); otherwise the start of a voice or a change of the output's block.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Write,
    /// The ring nearly ran dry: written twice.
    Twice {
        counted: bool,
    },
    /// Not written: the ring is overfull, or its voice has not read yet.
    Skip {
        counted: bool,
    },
}

/// One side of the lead's envelope. The voice reads whole output blocks, so the lead stays within
/// a block below its highest line (above its lowest): it steps to a new high (low) where the
/// output's block falls past an input callback, and those corners lie on a straight line whose
/// slope is the drift. Between corners the ring's fill says nothing more about the clocks.
#[derive(Clone, Copy)]
struct Edge {
    /// The highest (lowest) lead so far.
    at: f64,
    /// Corners counted, the first and the last (clock, lead), and their sums.
    count: u32,
    first: (f64, f64),
    last: (f64, f64),
    sum: (f64, f64),
}

impl Edge {
    fn new() -> Edge {
        Edge {
            at: 0.0,
            count: 0,
            first: (0.0, 0.0),
            last: (0.0, 0.0),
            sum: (0.0, 0.0),
        }
    }

    /// Takes the lead at `clock`; `sign` 1 for the high edge, -1 for the low. Until `counts`, a
    /// new high (low) only moves the edge.
    fn see(&mut self, clock: f64, lead: f64, sign: f64, counts: bool) {
        if sign * (lead - self.at) <= 0.0 {
            return;
        }
        self.at = lead;
        if !counts {
            return;
        }
        if self.count == 0 {
            self.first = (clock, lead);
        }
        self.last = (clock, lead);
        self.count = self.count.saturating_add(1);
        self.sum = (self.sum.0 + clock, self.sum.1 + lead);
    }

    /// How far the corners have moved, once they have moved at least `least`.
    fn moved(&self, least: f64) -> Option<f64> {
        let lead = self.last.1 - self.first.1;
        (self.count >= 2 && self.last.0 > self.first.0 && lead.abs() >= least).then_some(lead)
    }

    /// The drift the corners show, and the line through them at `clock`.
    fn line(&self, clock: f64) -> (f64, f64) {
        let drift = (self.last.1 - self.first.1) / (self.last.0 - self.first.0);
        let offset = (self.sum.1 - drift * self.sum.0) / f64::from(self.count.max(1));
        (drift, offset + drift * clock)
    }
}

impl Tap {
    /// Frames the ring holds now.
    fn held(&self) -> usize {
        (self.producer.buffer().capacity() - self.producer.slots()) / self.channels.max(1)
    }

    /// Decides what this callback of `frames` input frames does, the output reading blocks of
    /// `block` frames (0: not known, taken as the callback): steers the correction.
    fn plan(&mut self, frames: usize, block: usize) {
        if self.plain {
            self.mode = Mode::Write;
            return;
        }
        let held = self.held() as f64;
        let c = frames as f64 * self.ratio;
        let b = if block == 0 { c } else { block as f64 }.max(1.0);
        let wide = b.max(c);
        let target = b + wide;
        let band = RESYNC * wide;
        if self.target.is_none() {
            // A new tap: the cushion, as silence, and nothing more until its voice reads.
            self.cushion = target as usize;
            self.target = Some(target);
            self.after = self.cushion;
            self.mode = Mode::Skip { counted: false };
            return;
        }
        if self.fill.is_none() {
            if held >= self.after as f64 {
                self.mode = Mode::Skip { counted: false };
                return;
            }
            // The voice has read: what it took is made up with more silence (it is still
            // playing the cushion), so it starts a cushion ahead whether its first block came
            // just before this callback or just after the last.
            let short = (target - held).max(0.0);
            self.cushion = short as usize;
            self.fill = Some(held + short);
            self.target = Some(target);
            self.track();
            self.mode = Mode::Write;
            return;
        }
        if held == 0.0 || self.target.is_some_and(|t| (t - target).abs() > band) {
            // The ring ran dry (the input stopped a while: the voice played silence), or the
            // output's block changed: the cushion is made up again at once. What is written
            // twice or dropped meanwhile is that, not drift: drift empties a ring by a frame
            // or two a callback, and is caught before it runs dry.
            self.resync = true;
        }
        self.target = Some(target);
        if self.resync {
            self.track();
            if held < target - band {
                self.mode = Mode::Twice { counted: false };
                return;
            }
            if held > target + band + c {
                self.mode = Mode::Skip { counted: false };
                return;
            }
            self.resync = false;
            self.fill = Some(held);
        }
        if self.clock > TRACK_LIMIT {
            self.track();
        }
        // What the voice read since the last callback moves the lead; what the tap writes
        // does not.
        let read = (self.after as f64 - held).max(0.0);
        self.clock += c;
        self.lead += c - read;
        let warm = WARM * wide;
        let counts = self.clock >= warm;
        self.high.see(self.clock, self.lead, 1.0, counts);
        self.low.see(self.clock, self.lead, -1.0, counts);
        let fill = self.fill.unwrap_or(held);
        let fill = fill + (held - fill) * (c / (SMOOTHING_BLOCKS * b)).min(1.0);
        self.fill = Some(fill);
        // The edge whose corners have moved furthest, half a block at least, measures the drift.
        let high = self.high.moved(b / 2.0).map(|m| (m.abs(), &self.high, 1.0));
        let low = self.low.moved(b / 2.0).map(|m| (m.abs(), &self.low, -1.0));
        let edge = match (high, low) {
            (Some(h), Some(l)) => Some(if h.0 >= l.0 { h } else { l }),
            (h, l) => h.or(l),
        };
        let centre = if let Some((_, edge, sign)) = edge {
            // The ring's mean fill, free of the whole-block steps: what the tap wrote less the
            // input's frames (the fill less the lead), plus the lead's line half a block in.
            let (drift, line) = edge.line(self.clock);
            self.drift = drift;
            let mean = held - self.lead + line - sign * b / 2.0;
            KF * (mean - target) / b
        } else if counts {
            // Not measured yet: a step of the fill since tracking began is drift (or the start
            // of the steps), and the next step is at least as far off as the time it took.
            let reference = *self.reference.get_or_insert(fill);
            RECOVER * (fill - reference) / (self.clock - warm).max(b)
        } else {
            0.0
        };
        // Past one block from the cushion (below one block, the voice's next read) the strong
        // pull.
        let off = fill - target;
        let outside = if off > wide {
            (off - wide) / b
        } else if off < -wide {
            (off + wide) / b
        } else {
            0.0
        };
        let want = (-self.drift - centre - KP * outside).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let step = SLEW * c / b;
        self.correction = want.clamp(self.correction - step, self.correction + step);
        self.mode = if held > target + 2.0 * wide + b {
            Mode::Skip { counted: true }
        } else if held < b / 8.0 {
            Mode::Twice { counted: true }
        } else {
            Mode::Write
        };
    }

    /// Starts tracking the drift afresh (the drift measured so far is kept).
    fn track(&mut self) {
        self.clock = 0.0;
        self.lead = 0.0;
        self.high = Edge::new();
        self.low = Edge::new();
        self.reference = None;
    }

    /// Writes `n` frames of `block` (`ch` channels a frame) as this callback's plan says.
    /// Returns the frames dropped, repeated and with no room.
    fn feed(&mut self, block: &[f32], ch: usize, n: usize) -> (usize, usize, usize) {
        // Read at a lower rate, the tap's channels go through the low-pass first; the history
        // is then of what it gave.
        let mut filtered = std::mem::take(&mut self.filtered);
        let piece = if self.alias.is_empty() {
            Piece {
                block,
                ch,
                first: self.first,
            }
        } else {
            self.lowpass(block, ch, n, &mut filtered);
            let width = self.channels;
            Piece {
                block: filtered.get(..n * width).unwrap_or_default(),
                ch: width,
                first: 0,
            }
        };
        let step = 1.0 / (self.ratio * (1.0 + self.correction));
        let t0 = self.pos;
        let end = (n + 1) as f64;
        let m = if t0 < end {
            ((end - t0) / step).ceil() as usize
        } else {
            0
        };
        let silence = std::mem::take(&mut self.cushion);
        let mut short = self.push(piece, t0, step, 0, silence);
        let (mut dropped, mut repeated) = (0, 0);
        match self.mode {
            Mode::Skip { counted } => {
                if counted {
                    dropped = m;
                }
            }
            Mode::Write => short += self.push(piece, t0, step, m, 0),
            Mode::Twice { counted } => {
                short += self.push(piece, t0, step, m, 0);
                short += self.push(piece, t0, step, m, 0);
                if counted {
                    repeated = m;
                }
            }
        }
        // The read position and the history move on through the piece whatever was written.
        self.pos = t0 + m as f64 * step - n as f64;
        // In order: each frame kept is read from where it is at or after the one written.
        let width = self.channels;
        for i in 0..HISTORY {
            for c in 0..width {
                let src = Source {
                    history: &self.history,
                    block: piece.block,
                    ch: piece.ch,
                    first: piece.first,
                    width,
                };
                let v = src.sample(n + i, c);
                if let Some(h) = self.history.get_mut(i * width + c) {
                    *h = v;
                }
            }
        }
        self.filtered = filtered;
        if self.plain {
            // No fill is steered: what found no room is dropped, as for an overfull ring.
            return (short, 0, 0);
        }
        (dropped, repeated, short)
    }

    /// Writes `n` frames of the tap's channels of `block` through the low-pass into `out`.
    fn lowpass(&mut self, block: &[f32], ch: usize, n: usize, out: &mut [f32]) {
        let width = self.channels.max(1);
        let sections = self.alias.len().max(1);
        for (j, frame) in out.chunks_exact_mut(width).take(n).enumerate() {
            for (c, (v, state)) in frame
                .iter_mut()
                .zip(self.alias_state.chunks_exact_mut(sections))
                .enumerate()
            {
                let d = self.first + c;
                let mut x = if d < ch {
                    f64::from(block.get(j * ch + d).copied().unwrap_or(0.0))
                } else {
                    0.0
                };
                for (k, z) in self.alias.iter().zip(state.iter_mut()) {
                    let y = k.b0 * x + z[0];
                    z[0] = k.b1 * x - k.a1 * y + z[1];
                    z[1] = k.b2 * x - k.a2 * y;
                    x = y;
                }
                *v = x as f32;
            }
        }
        // A decaying tail is cut before it turns subnormal (slow on some processors).
        for z in &mut self.alias_state {
            for v in z.iter_mut() {
                if v.abs() < 1e-30 {
                    *v = 0.0;
                }
            }
        }
    }

    /// Pushes `m` output frames read from `t0` at `step` (or, with `silence`, that many frames
    /// of silence). Returns the frames there was no room for.
    fn push(&mut self, piece: Piece, t0: f64, step: f64, m: usize, silence: usize) -> usize {
        let want = m.max(silence);
        let width = self.channels.max(1);
        let fit = want.min(self.producer.slots() / width);
        let src = Source {
            history: &self.history,
            block: piece.block,
            ch: piece.ch,
            first: piece.first,
            width,
        };
        if let Ok(chunk) = self.producer.write_chunk_uninit(fit * width) {
            if silence > 0 {
                chunk.fill_from_iter(std::iter::repeat_n(0.0, fit * width));
            } else {
                let samples = (0..fit)
                    .flat_map(|j| (0..width).map(move |c| src.frame(t0 + j as f64 * step, c)));
                chunk.fill_from_iter(samples);
            }
        }
        want - fit
    }

    fn done(&mut self) {
        self.after = self.held();
    }
}

/// A piece of input as a tap reads it: `ch` channels a frame, its own from `first`.
#[derive(Clone, Copy)]
struct Piece<'a> {
    block: &'a [f32],
    ch: usize,
    first: usize,
}

/// What a tap reads one piece of input from: its history, then the piece.
#[derive(Clone, Copy)]
struct Source<'a> {
    history: &'a [f32],
    /// The piece, `ch` channels a frame.
    block: &'a [f32],
    ch: usize,
    first: usize,
    width: usize,
}

impl Source<'_> {
    /// Input frame `i` (from the first of the history) of the tap's channel `c`; a channel past
    /// the device's is silent.
    fn sample(&self, i: usize, c: usize) -> f32 {
        if i < HISTORY {
            return self.history.get(i * self.width + c).copied().unwrap_or(0.0);
        }
        let d = self.first + c;
        if d >= self.ch {
            return 0.0;
        }
        self.block
            .get((i - HISTORY) * self.ch + d)
            .copied()
            .unwrap_or(0.0)
    }

    /// Channel `c` at `t` input frames from the first of the history: Catmull-Rom between the
    /// two frames it lies between (exactly the frame on a whole `t`).
    fn frame(&self, t: f64, c: usize) -> f32 {
        let k = t as usize;
        let f = (t - k as f64) as f32;
        let p1 = self.sample(k, c);
        if f == 0.0 {
            return p1;
        }
        let (p0, p2, p3) = (
            self.sample(k.saturating_sub(1), c),
            self.sample(k + 1, c),
            self.sample(k + 2, c),
        );
        p1 + 0.5
            * f
            * (p2 - p0
                + f * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + f * (3.0 * (p1 - p2) + p3 - p0)))
    }
}

/// Counts the host keeps beside the device counters ([`DeviceMonitor`]).
#[derive(Debug, Default)]
struct InputCounts {
    /// Frames dropped because a tap's ring was overfull: an input clock faster than the
    /// output's by more than the correction can follow, or a voice that stopped reading.
    dropped_frames: AtomicU64,
    /// Frames written twice because a tap's ring nearly ran dry: an input clock slower than the
    /// output's by more than the correction can follow.
    repeated_frames: AtomicU64,
    /// The correction of the tap that wrote last, in parts per million (for the log).
    correction_ppm: std::sync::atomic::AtomicI64,
    /// Frames a tap's ring had no room for after the fill check (expected 0).
    overflow_frames: AtomicU64,
    /// Taps refused because every slot was taken (sent back at once).
    refused_taps: AtomicU64,
    /// Taps that could not be sent back and were leaked rather than freed here (expected 0).
    leaked_taps: AtomicU64,
    /// The block the voices' output devices read in, in frames (the control thread sets it as
    /// it changes; 0: not known): what sizes each tap's cushion.
    block: AtomicUsize,
}

/// The audio-thread side of one input stream: the device callback calls [`InputHost::write`].
pub struct InputHost {
    channels: usize,
    adds: Consumer<Box<Tap>>,
    back: Producer<Box<Tap>>,
    taps: Vec<Option<Box<Tap>>>,
    scratch: Vec<f32>,
    device: Arc<DeviceShared>,
    counts: Arc<InputCounts>,
    #[cfg(test)]
    panic_next: bool,
}

/// The control-thread end of an [`InputHost`]: new taps, freed taps and the stream's health.
/// Cheap to clone; every clone talks to the same host.
#[derive(Clone)]
pub struct InputTaps {
    inner: Arc<Mutex<TapQueues>>,
    channels: u16,
    device: Arc<DeviceShared>,
    counts: Arc<InputCounts>,
    /// Guests' taps made and not freed yet.
    guests: Arc<AtomicUsize>,
}

struct TapQueues {
    adds: Producer<Box<Tap>>,
    back: Consumer<Box<Tap>>,
}

/// Why a tap could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapError {
    /// No channel, or a first channel past the device's.
    Channels,
    /// The host's queue of new taps is full (the stream has stopped calling back).
    Full,
    /// The output's rate is further from the input's than [`MAX_RATE_RATIO`].
    Rate,
}

impl InputHost {
    /// A host for a stream of `channels` interleaved channels (1 to [`MAX_INPUT_CHANNELS`] are
    /// read). Allocates everything; call on the control thread.
    /// `channels`: the stream's channels a frame, all of them; only the first
    /// [`MAX_INPUT_CHANNELS`] can be tapped.
    pub fn new(channels: u16) -> (InputHost, InputTaps) {
        let stride = channels.max(1);
        let channels = stride.min(MAX_INPUT_CHANNELS as u16);
        let (adds_tx, adds_rx) = RingBuffer::new(MAX_TAPS + GUEST_TAPS);
        // Every tap the host can hold, plus every one waiting to be taken in.
        let (back_tx, back_rx) = RingBuffer::new(2 * (MAX_TAPS + GUEST_TAPS));
        let device = Arc::new(DeviceShared::new());
        let counts = Arc::new(InputCounts::default());
        let host = InputHost {
            channels: usize::from(stride),
            adds: adds_rx,
            back: back_tx,
            taps: (0..MAX_TAPS + GUEST_TAPS).map(|_| None).collect(),
            scratch: vec![0.0; INPUT_SCRATCH_FRAMES * usize::from(stride)],
            device: Arc::clone(&device),
            counts: Arc::clone(&counts),
            #[cfg(test)]
            panic_next: false,
        };
        let taps = InputTaps {
            inner: Arc::new(Mutex::new(TapQueues {
                adds: adds_tx,
                back: back_rx,
            })),
            channels,
            device,
            counts,
            guests: Arc::new(AtomicUsize::new(0)),
        };
        (host, taps)
    }

    /// Channels per frame of the buffers [`Self::write`] takes.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Takes one host buffer of interleaved frames, `channels` per frame (a ragged tail is
    /// ignored and counted as a bad buffer). Real-time safe; debug builds run it under
    /// `assert_no_alloc`. Never panics: a panic is caught and counted as a callback fault.
    pub fn write<S: InputSample>(&mut self, data: &[S]) {
        #[cfg(debug_assertions)]
        let before = assert_no_alloc::violation_count();
        let ok = no_alloc_in_debug(|| catch_unwind(AssertUnwindSafe(|| self.write_inner(data))));
        if ok.is_err() {
            self.device.callback_faults.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(debug_assertions)]
        {
            let caught = assert_no_alloc::violation_count().wrapping_sub(before);
            if caught > 0 {
                self.device
                    .alloc_violations
                    .fetch_add(u64::from(caught), Ordering::Relaxed);
            }
        }
    }

    /// Reports a buffer delivered in a format the stream was not opened with.
    pub fn reject_buffer(&self) {
        self.device.count(HostError::BadBuffer);
    }

    fn write_inner<S: InputSample>(&mut self, data: &[S]) {
        self.device.callbacks.fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        if std::mem::take(&mut self.panic_next) {
            panic!("injected input fault");
        }
        self.take_taps();
        let ch = self.channels;
        let frames = data.len() / ch;
        if !data.len().is_multiple_of(ch) {
            self.reject_buffer();
        }
        self.device
            .frames_delivered
            .fetch_add(frames as u64, Ordering::Relaxed);
        self.device
            .last_frames
            .store(u32::try_from(frames).unwrap_or(u32::MAX), Ordering::Relaxed);
        // Each tap decides once per callback, before any of it is written, so a callback is
        // written, dropped or repeated whole.
        let block = self.counts.block.load(Ordering::Relaxed);
        for tap in self.taps.iter_mut().flatten() {
            tap.plan(frames, block);
        }
        let (mut dropped, mut repeated, mut short) = (0usize, 0usize, 0usize);
        for piece in data.chunks(INPUT_SCRATCH_FRAMES * ch) {
            let n = piece.len() / ch;
            let Some(scratch) = self.scratch.get_mut(..n * ch) else {
                break;
            };
            for (d, s) in scratch.iter_mut().zip(piece) {
                let v = s.to_f32();
                *d = if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
            for tap in self.taps.iter_mut().flatten() {
                let (d, r, sh) = tap.feed(scratch, ch, n);
                dropped += d;
                repeated += r;
                short += sh;
            }
        }
        for tap in self.taps.iter_mut().flatten() {
            tap.done();
            if tap.plain {
                continue;
            }
            let ppm = (tap.correction * 1e6) as i64;
            self.counts.correction_ppm.store(ppm, Ordering::Relaxed);
        }
        let add = |c: &AtomicU64, n: usize| {
            if n > 0 {
                c.fetch_add(n as u64, Ordering::Relaxed);
            }
        };
        add(&self.counts.dropped_frames, dropped);
        add(&self.counts.repeated_frames, repeated);
        add(&self.counts.overflow_frames, short);
    }

    /// Takes in new taps and sends back those whose voice has gone.
    fn take_taps(&mut self) {
        for slot in &mut self.taps {
            if slot.as_ref().is_some_and(|t| t.producer.is_abandoned())
                && let Some(tap) = slot.take()
            {
                give_back(&mut self.back, tap, &self.counts);
            }
        }
        while let Ok(tap) = self.adds.pop() {
            let (first, count) = match tap.guest {
                Some(_) => (MAX_TAPS, GUEST_TAPS),
                None => (0, MAX_TAPS),
            };
            let mut part = self.taps.iter_mut().skip(first).take(count);
            match part.find(|s| s.is_none()) {
                Some(free) => *free = Some(tap),
                None => {
                    self.counts.refused_taps.fetch_add(1, Ordering::Relaxed);
                    give_back(&mut self.back, tap, &self.counts);
                }
            }
        }
    }
}

/// Sends a tap back to the control thread to be freed; never frees it here.
fn give_back(back: &mut Producer<Box<Tap>>, tap: Box<Tap>, counts: &InputCounts) {
    if let Err(rtrb::PushError::Full(tap)) = back.push(tap) {
        // Cannot happen: the queue holds every tap there can be. Never free here.
        std::mem::forget(tap);
        counts.leaked_taps.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for InputHost {
    fn drop(&mut self) {
        // Wherever the host library drops the callback: the taps go back to be freed by the
        // control thread (their producers dropped there end their voices' streams).
        for slot in &mut self.taps {
            if let Some(tap) = slot.take() {
                give_back(&mut self.back, tap, &self.counts);
            }
        }
        while let Ok(tap) = self.adds.pop() {
            give_back(&mut self.back, tap, &self.counts);
        }
    }
}

impl InputTaps {
    /// Device channels that can be tapped: the stream's, at most [`MAX_INPUT_CHANNELS`].
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// A new tap of device channels `first..first + channels` (0-based; channels past the
    /// device's are silent), resampled to `ratio` times the input's rate (the output device's
    /// rate over the input's). Returns the ring the voice reads. Frees the taps that came back
    /// first.
    pub fn tap(&self, first: u16, channels: u16, ratio: f64) -> Result<Consumer<f32>, TapError> {
        self.make_tap(first, channels, ratio, false, None)
    }

    /// [`Self::tap`] for a guest: in the part set aside for them ([`GUEST_TAPS`]), refused
    /// (`Full`) while they have all of it.
    pub fn tap_guest(
        &self,
        first: u16,
        channels: u16,
        ratio: f64,
    ) -> Result<Consumer<f32>, TapError> {
        self.collect();
        let guest = GuestTap::take(&self.guests).ok_or(TapError::Full)?;
        self.make_tap(first, channels, ratio, false, Some(guest))
    }

    /// A plain tap of device channel `channel` (0-based), for a reader on the control thread
    /// rather than a voice: each callback's frames are copied as they came, at the input's own
    /// rate, with no cushion, resampling or steering. Frames that find the ring full are
    /// dropped and counted ([`InputMonitor::dropped_frames`]); the ring holds a few callbacks.
    pub fn tap_plain(&self, channel: u16) -> Result<Consumer<f32>, TapError> {
        self.make_tap(channel, 1, 1.0, true, None)
    }

    fn make_tap(
        &self,
        first: u16,
        channels: u16,
        ratio: f64,
        plain: bool,
        guest: Option<GuestTap>,
    ) -> Result<Consumer<f32>, TapError> {
        if channels == 0 || first >= self.channels {
            return Err(TapError::Channels);
        }
        if !(1.0 / MAX_RATE_RATIO..=MAX_RATE_RATIO).contains(&ratio) {
            return Err(TapError::Rate);
        }
        let width = usize::from(channels);
        let frames = (RING_CALLBACKS * MAX_CALLBACK_FRAMES as f64 * ratio.max(1.0)).ceil() as usize;
        let (producer, consumer) = RingBuffer::new(frames * width);
        let alias = if plain { Vec::new() } else { anti_alias(ratio) };
        let filtering = !alias.is_empty();
        let tap = Box::new(Tap {
            producer,
            first: usize::from(first),
            channels: width,
            ratio,
            history: vec![0.0; HISTORY * width],
            pos: 1.0,
            correction: 0.0,
            drift: 0.0,
            clock: 0.0,
            lead: 0.0,
            high: Edge::new(),
            low: Edge::new(),
            reference: None,
            fill: None,
            after: 0,
            cushion: 0,
            target: None,
            resync: false,
            mode: Mode::Write,
            plain,
            alias_state: vec![[0.0; 2]; alias.len() * width],
            alias,
            filtered: if filtering {
                vec![0.0; INPUT_SCRATCH_FRAMES * width]
            } else {
                Vec::new()
            },
            guest,
        });
        let mut q = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        while q.back.pop().is_ok() {}
        q.adds.push(tap).map_err(|_| TapError::Full)?;
        Ok(consumer)
    }

    /// The block, in frames, the output devices of the voices it feeds read in now.
    pub fn set_block(&self, frames: usize) {
        self.counts.block.store(frames, Ordering::Relaxed);
    }

    /// Whether `other` is a handle on the same stream.
    pub fn same_stream(&self, other: &InputTaps) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Frees the taps the host has sent back (their voices ended, or the stream closed).
    pub fn collect(&self) {
        let mut q = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        while q.back.pop().is_ok() {}
    }

    /// The stream's health: callbacks, frames, errors, faults, allocation violations.
    pub fn monitor(&self) -> DeviceMonitor {
        DeviceMonitor::of(Arc::clone(&self.device))
    }

    /// What the host's counters say about the taps.
    pub fn input_monitor(&self) -> InputMonitor {
        InputMonitor {
            counts: Arc::clone(&self.counts),
        }
    }

    /// For the stream's error callback.
    pub fn reporter(&self) -> InputReporter {
        InputReporter {
            device: Arc::clone(&self.device),
        }
    }
}

/// Records an input stream's host errors from any thread: one or two atomic writes.
#[derive(Clone)]
pub struct InputReporter {
    device: Arc<DeviceShared>,
}

impl InputReporter {
    pub fn report(&self, error: HostError) {
        self.device.count(error);
    }
}

/// Control-thread view of the taps' counters.
#[derive(Clone)]
pub struct InputMonitor {
    counts: Arc<InputCounts>,
}

impl InputMonitor {
    /// Frames of input dropped to keep the delay bounded (an input clock too fast to follow).
    pub fn dropped_frames(&self) -> u64 {
        self.counts.dropped_frames.load(Ordering::Relaxed)
    }

    /// Frames written twice to keep a voice from running dry (a slow input clock).
    pub fn repeated_frames(&self) -> u64 {
        self.counts.repeated_frames.load(Ordering::Relaxed)
    }

    /// How far the tap that wrote last moves its rate to follow the clocks, parts per million.
    pub fn correction_ppm(&self) -> i64 {
        self.counts.correction_ppm.load(Ordering::Relaxed)
    }

    /// Frames a ring had no room for (expected 0).
    pub fn overflow_frames(&self) -> u64 {
        self.counts.overflow_frames.load(Ordering::Relaxed)
    }

    /// Taps refused because every slot was taken.
    pub fn refused_taps(&self) -> u64 {
        self.counts.refused_taps.load(Ordering::Relaxed)
    }

    /// Taps leaked rather than freed on the audio thread (expected 0).
    pub fn leaked_taps(&self) -> u64 {
        self.counts.leaked_taps.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter(frames: usize, channels: usize, from: usize) -> Vec<f32> {
        (0..frames * channels)
            .map(|k| ((from * channels + k) as f32) / 100_000.0)
            .collect()
    }

    /// Takes up to `frames` frames of `width` channels from `ring`, as a voice's block would.
    fn take(ring: &mut Consumer<f32>, frames: usize, width: usize) -> Vec<f32> {
        let n = ring.slots().min(frames * width);
        (0..n).filter_map(|_| ring.pop().ok()).collect()
    }

    /// Each of `blocks` written, then a block of `frames` read: what the voice plays.
    fn play<S: InputSample>(
        host: &mut InputHost,
        ring: &mut Consumer<f32>,
        blocks: &[Vec<S>],
        frames: usize,
        width: usize,
    ) -> Vec<f32> {
        let mut out = Vec::new();
        for b in blocks {
            crate::no_alloc_for_tests(|| host.write(b));
            out.extend(take(ring, frames, width));
        }
        out
    }

    #[test]
    fn a_tap_takes_its_channels_from_each_block_after_a_cushion_of_silence() {
        let (mut host, taps) = InputHost::new(4);
        taps.set_block(64);
        let mut ring = taps.tap(1, 2, 1.0).unwrap();
        let blocks: Vec<Vec<f32>> = (0..6).map(|b| counter(64, 4, b * 64)).collect();
        let got = play(&mut host, &mut ring, &blocks, 64, 2);
        // The first callback writes the cushion (the block plus the larger of the block and
        // the callback) in place of its own frames, the next what the voice has read of it
        // since; then the input plays on from two frames before that callback's (the
        // interpolation's history).
        let (cushion, input) = got.split_at(192 * 2);
        assert!(cushion.iter().all(|&v| v == 0.0));
        assert_eq!(input.len(), 3 * 64 * 2);
        for (f, pair) in input.chunks(2).enumerate() {
            let frame = 62 + f;
            for (c, &v) in pair.iter().enumerate() {
                let want = blocks[frame / 64][(frame % 64) * 4 + 1 + c];
                assert!(
                    (v - want).abs() < 1e-6,
                    "frame {f} channel {c}: {v} for {want}"
                );
            }
        }
    }

    #[test]
    fn a_plain_tap_copies_its_channel_as_it_came_and_drops_what_finds_no_room() {
        let (mut host, taps) = InputHost::new(4);
        taps.set_block(64);
        let mut ring = taps.tap_plain(2).unwrap();
        let blocks: Vec<Vec<f32>> = (0..4).map(|b| counter(256, 4, b * 256)).collect();
        // Read only after every callback, as a reader on a slow tick would: nothing is padded,
        // resampled or repeated, and each frame comes once, two frames late (the history).
        let mut got = Vec::new();
        for b in &blocks {
            crate::no_alloc_for_tests(|| host.write(b));
        }
        got.extend(take(&mut ring, 4096, 1));
        assert_eq!(got.len(), 4 * 256);
        for (f, &v) in got.iter().enumerate().skip(2) {
            let frame = f - 2;
            let want = blocks[frame / 256][(frame % 256) * 4 + 2];
            assert!((v - want).abs() < 1e-6, "frame {f}: {v} for {want}");
        }
        assert_eq!(taps.input_monitor().repeated_frames(), 0);
        // Never read: the ring fills, the rest is dropped and counted, nothing is written twice.
        let callbacks = 2 * RING_CALLBACKS as usize * MAX_CALLBACK_FRAMES / 256;
        for _ in 0..callbacks {
            host.write(&blocks[0]);
        }
        assert!(taps.input_monitor().dropped_frames() > 0);
        assert_eq!(taps.input_monitor().overflow_frames(), 0);
        assert_eq!(taps.tap_plain(4), Err(TapError::Channels));
    }

    #[test]
    fn channels_past_the_device_are_silent_and_a_tap_past_it_is_refused() {
        let (mut host, taps) = InputHost::new(2);
        assert_eq!(taps.tap(2, 1, 1.0).err(), Some(TapError::Channels));
        assert_eq!(taps.tap(0, 0, 1.0).err(), Some(TapError::Channels));
        assert_eq!(taps.tap(0, 1, 9.0).err(), Some(TapError::Rate));
        assert_eq!(taps.tap(0, 1, 0.1).err(), Some(TapError::Rate));
        let mut ring = taps.tap(1, 2, 1.0).unwrap();
        let block: Vec<f32> = (0..64).flat_map(|_| [0.1f32, 0.2]).collect();
        let got = play(&mut host, &mut ring, &vec![block; 4], 64, 2);
        assert!(got.chunks(2).any(|f| (f[0] - 0.2).abs() < 1e-6));
        assert!(got.chunks(2).all(|f| f[1] == 0.0));
    }

    /// One input callback of `frames` frames, then output blocks of `frames` read at an output
    /// clock `ppm` parts per million slower than the input's (faster when negative): the
    /// frames dropped and repeated, and the correction at the end.
    fn drift(ppm: f64, seconds: usize) -> (u64, u64, i64) {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(64);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        let block = vec![0.25f32; 64];
        let mut due = 0.0;
        for _ in 0..seconds * 48_000 / 64 {
            host.write(&block);
            due += 64.0 / (1.0 + ppm / 1e6);
            while due >= 64.0 {
                due -= 64.0;
                take(&mut ring, 64, 1);
            }
        }
        let m = taps.input_monitor();
        (m.dropped_frames(), m.repeated_frames(), m.correction_ppm())
    }

    #[test]
    fn a_tap_follows_a_clock_within_its_bound_and_counts_what_it_cannot_follow() {
        for ppm in [2000.0, -2000.0] {
            let (dropped, repeated, correction) = drift(ppm, 60);
            assert_eq!((dropped, repeated), (0, 0), "{ppm} ppm");
            // The correction learnt the drift: the output takes fewer (or more) frames.
            assert!(
                (correction as f64 + ppm).abs() < 300.0,
                "{ppm} ppm: corrected by {correction}"
            );
        }
        let (dropped, repeated, _) = drift(20_000.0, 10);
        assert!(dropped > 0 && repeated == 0, "{dropped} {repeated}");
        let (dropped, repeated, _) = drift(-20_000.0, 10);
        assert!(repeated > 0 && dropped == 0, "{dropped} {repeated}");
    }

    /// Input callbacks of `frames` frames and output blocks of `block` frames for `seconds` at
    /// 48 kHz, the output clock `ppm` parts per million slower than the input's, each callback
    /// up to `jitter` frames early or late (a fixed pseudo-random sequence): for each input
    /// callback, the correction after it and the frames the ring held before it; and the frames
    /// dropped and repeated.
    fn settle(
        ppm: f64,
        jitter: f64,
        frames: usize,
        block: usize,
        seconds: usize,
    ) -> (Vec<(i64, usize)>, u64, u64) {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(block);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        let input = vec![0.25f32; frames];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut jit = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ((seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * jitter
        };
        let period = block as f64 * (1.0 + ppm / 1e6);
        let (mut k, mut m) = (0usize, 1usize);
        let (mut t_in, mut t_out) = (jit(), period + jit());
        let end = (seconds * 48_000) as f64;
        let mut seen = Vec::new();
        while t_in < end {
            if t_in <= t_out {
                let held = ring.slots();
                host.write(&input);
                seen.push((taps.input_monitor().correction_ppm(), held));
                k += 1;
                t_in = (k * frames) as f64 + jit();
            } else {
                let n = ring.slots().min(block);
                if let Ok(chunk) = ring.read_chunk(n) {
                    chunk.commit_all();
                }
                m += 1;
                t_out = m as f64 * period + jit();
            }
        }
        let mon = taps.input_monitor();
        (seen, mon.dropped_frames(), mon.repeated_frames())
    }

    #[test]
    fn a_tap_settles_on_a_steady_drift_without_wobbling() {
        // Two 512-frame clocks 100 ppm apart, each callback up to 1 ms off its time, starting in
        // step: the output's block falls past an input callback only every 107 s, the only
        // moments the ring's fill says anything about the drift.
        for ppm in [100.0, -100.0] {
            let (seen, dropped, repeated) = settle(ppm, 48.0, 512, 512, 600);
            // The last five minutes: the correction holds the drift, the ring its cushion.
            let late = &seen[seen.len() / 2..];
            let want = -ppm / (1.0 + ppm / 1e6);
            let (lo, hi) = late.iter().fold((i64::MAX, i64::MIN), |(lo, hi), s| {
                (lo.min(s.0), hi.max(s.0))
            });
            assert!(
                (lo as f64 - want).abs() <= 20.0 && (hi as f64 - want).abs() <= 20.0,
                "{ppm} ppm: corrected by {lo}..{hi}"
            );
            let (least, most) = late
                .iter()
                .fold((usize::MAX, 0), |(lo, hi), s| (lo.min(s.1), hi.max(s.1)));
            assert!(
                least >= 512 && most <= 1536 && most - least <= 768,
                "{ppm} ppm: held {least}..{most}"
            );
            assert_eq!((dropped, repeated), (0, 0), "{ppm} ppm");
        }
    }

    #[test]
    fn a_tap_resamples_to_its_output_rate() {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(128);
        let mut ring = taps.tap(0, 1, 2.0).unwrap();
        let sine = |k: usize| (k as f32 * 0.05).sin();
        let blocks: Vec<Vec<f32>> = (0..200)
            .map(|b| (0..64).map(|k| sine(b * 64 + k)).collect())
            .collect();
        let got = play(&mut host, &mut ring, &blocks, 128, 1);
        // Twice the frames, the sine at half its step: smooth, and as loud.
        let tail = &got[got.len() - 64 * 128..];
        let most = tail
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(most < 0.05 / 2.0 * 1.01, "{most}");
        assert!(tail.iter().fold(0.0f32, |a, &v| a.max(v)) > 0.99);
        assert_eq!(taps.input_monitor().dropped_frames(), 0);
        assert_eq!(taps.input_monitor().repeated_frames(), 0);
    }

    /// The level, in dB, of a tone of `hz` at 96 kHz read by a tap into 48 kHz.
    fn level_at_half_rate(hz: f64) -> f64 {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(256);
        let mut ring = taps.tap(0, 1, 0.5).unwrap();
        let tone = |k: usize| 0.5 * (2.0 * std::f64::consts::PI * hz * k as f64 / 96_000.0).sin();
        let mut out = Vec::new();
        for b in 0..400 {
            let block: Vec<f32> = (0..512).map(|k| tone(b * 512 + k) as f32).collect();
            crate::no_alloc_for_tests(|| host.write(&block));
            out.extend(take(&mut ring, 256, 1));
        }
        let tail = &out[out.len() / 2..];
        let rms =
            (tail.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
        20.0 * (rms / (0.5 / 2f64.sqrt())).log10()
    }

    #[test]
    fn a_tap_read_at_a_lower_rate_filters_out_what_would_fold_back() {
        let pass = level_at_half_rate(1_000.0);
        assert!(pass.abs() < 0.5, "1 kHz at {pass:.2} dB");
        // Above the output's 24 kHz each tone would fold back into the band.
        for hz in [24_500.0, 30_000.0, 40_000.0, 47_000.0] {
            let folded = level_at_half_rate(hz);
            assert!(folded < -40.0, "{hz} Hz folds back at {folded:.1} dB");
        }
        // 48 kHz into 44.1 is filtered too; the same rate, a higher one or one a hair lower
        // (nothing worth folding) are read as they come.
        assert_eq!(anti_alias(44_100.0 / 48_000.0).len(), ALIAS_ORDER / 2);
        for ratio in [1.0, 2.0, 0.995] {
            assert!(anti_alias(ratio).is_empty(), "{ratio}");
        }
    }

    #[test]
    fn a_new_tap_drops_nothing_counted_before_its_voice_reads() {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(64);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        for _ in 0..100 {
            host.write(&[0.5f32; 64]);
        }
        assert_eq!(ring.slots(), 128, "the cushion only");
        assert_eq!(taps.input_monitor().dropped_frames(), 0);
        let got = play(&mut host, &mut ring, &vec![vec![0.5f32; 64]; 4], 64, 1);
        assert!(got.contains(&0.5));
    }

    #[test]
    fn a_voice_whose_first_block_follows_a_skipped_callback_still_starts_a_cushion_ahead() {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(64);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        // The cushion, then a callback before the voice's first block (written as nothing).
        host.write(&[0.5f32; 64]);
        host.write(&[0.5f32; 64]);
        // Two streams on one clock: the voice's block and the callback trade places, the
        // voice's first block just before the next callback.
        let mut least = usize::MAX;
        for i in 0..200 {
            if i % 2 == 0 {
                take(&mut ring, 64, 1);
            }
            least = least.min(ring.slots());
            crate::no_alloc_for_tests(|| host.write(&[0.5f32; 64]));
            if i % 2 == 1 {
                take(&mut ring, 64, 1);
            }
        }
        assert!(
            least >= 64,
            "the voice's next block is always there: {least}"
        );
        assert_eq!(taps.input_monitor().repeated_frames(), 0);
        assert_eq!(taps.input_monitor().dropped_frames(), 0);
    }

    #[test]
    fn a_change_of_the_output_block_moves_the_cushion_without_counting_drift() {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(64);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        play(&mut host, &mut ring, &vec![vec![0.5f32; 64]; 100], 64, 1);
        taps.set_block(256);
        // Four callbacks to each output block now.
        for _ in 0..100 {
            for _ in 0..4 {
                host.write(&[0.5f32; 64]);
            }
            let got = take(&mut ring, 256, 1);
            assert_eq!(got.len(), 256, "the ring never runs dry");
        }
        assert_eq!(taps.input_monitor().repeated_frames(), 0);
        assert_eq!(taps.input_monitor().dropped_frames(), 0);
    }

    #[test]
    fn a_stream_wider_than_can_be_tapped_is_read_at_its_own_width() {
        let (mut host, taps) = InputHost::new(128);
        assert_eq!(taps.channels(), MAX_INPUT_CHANNELS as u16);
        assert_eq!(taps.tap(64, 1, 1.0).err(), Some(TapError::Channels));
        taps.set_block(4);
        let mut ring = taps.tap(63, 1, 1.0).unwrap();
        // Channel 63 of each frame holds the frame's number: read 128 samples a frame apart.
        let block = |b: usize| -> Vec<f32> {
            (0..4 * 128)
                .map(|k| {
                    if k % 128 == 63 {
                        (b * 4 + k / 128) as f32 / 100.0
                    } else {
                        -1.0
                    }
                })
                .collect()
        };
        let blocks = [block(0), block(1), block(2), block(3)];
        let got = play(&mut host, &mut ring, &blocks, 4, 1);
        // After the cushion: frames 2, 3, 4 ... from two before the second callback.
        assert_eq!(got.len(), 16);
        for (i, &v) in got[12..].iter().enumerate() {
            assert!((v - (i + 2) as f32 / 100.0).abs() < 1e-5, "{got:?}");
        }
    }

    #[test]
    fn integers_are_scaled_and_bad_values_silenced() {
        let (mut host, taps) = InputHost::new(1);
        taps.set_block(3);
        let mut ring = taps.tap(0, 1, 1.0).unwrap();
        let got = play(
            &mut host,
            &mut ring,
            &[
                vec![0i16; 3],
                vec![i16::MIN, 0, 16_384],
                vec![0; 3],
                vec![0; 3],
                vec![0; 3],
            ],
            3,
            1,
        );
        assert!(got.iter().any(|&v| (v + 1.0).abs() < 1e-3), "{got:?}");
        assert!(got.iter().any(|&v| (v - 0.5).abs() < 1e-3), "{got:?}");
        let got = play(
            &mut host,
            &mut ring,
            &[
                vec![f32::NAN, 2.0, -3.0],
                vec![0.0; 3],
                vec![0.0; 3],
                vec![0.0; 3],
            ],
            3,
            1,
        );
        assert!(
            got.iter().all(|v| v.is_finite() && v.abs() <= 1.0 + 1e-3),
            "{got:?}"
        );
        assert!(got.iter().any(|&v| (v - 1.0).abs() < 1e-3), "{got:?}");
        let got = play(
            &mut host,
            &mut ring,
            &[
                vec![0u16, 32_768, 32_768],
                vec![32_768; 3],
                vec![32_768; 3],
                vec![32_768; 3],
            ],
            3,
            1,
        );
        assert!(got.iter().any(|&v| (v + 1.0).abs() < 1e-3), "{got:?}");
    }

    #[test]
    fn a_ragged_buffer_is_counted_and_a_panic_is_caught() {
        let (mut host, taps) = InputHost::new(2);
        host.write(&[0.0f32; 5]);
        assert_eq!(taps.monitor().take_errors().bad_buffer, 1);
        host.panic_next = true;
        host.write(&[0.0f32; 4]);
        assert_eq!(taps.monitor().callback_faults(), 1);
        assert_eq!(taps.monitor().callbacks(), 2);
    }

    #[test]
    fn taps_of_gone_voices_and_of_a_dropped_host_come_back_without_freeing_on_the_audio_thread() {
        let (mut host, taps) = InputHost::new(1);
        let a = taps.tap(0, 1, 1.0).unwrap();
        let b = taps.tap(0, 1, 1.0).unwrap();
        host.write(&[0.0f32; 8]);
        drop(a);
        // The gone voice's tap is sent back on the next callback, not freed there.
        crate::no_alloc_for_tests(|| host.write(&[0.0f32; 8]));
        taps.collect();
        // The host's own buffers are freed where the stream is dropped (the input thread); the
        // taps it holds go back, so a voice reading one sees its stream end once collected.
        drop(host);
        assert!(!b.is_abandoned());
        taps.collect();
        assert!(b.is_abandoned());
        assert_eq!(taps.input_monitor().leaked_taps(), 0);
    }

    #[test]
    fn more_taps_than_slots_are_refused_and_counted() {
        let (mut host, taps) = InputHost::new(1);
        let mut rings = Vec::new();
        for _ in 0..MAX_TAPS {
            rings.push(taps.tap(0, 1, 1.0).unwrap());
        }
        host.write(&[0.0f32; 4]);
        let extra = taps.tap(0, 1, 1.0).unwrap();
        crate::no_alloc_for_tests(|| host.write(&[0.0f32; 4]));
        assert_eq!(taps.input_monitor().refused_taps(), 1);
        // The guests' part is theirs alone, whichever comes first.
        let guests: Vec<_> = (0..GUEST_TAPS)
            .map(|_| taps.tap_guest(0, 1, 1.0).unwrap())
            .collect();
        assert_eq!(taps.tap_guest(0, 1, 1.0).err(), Some(TapError::Full));
        rings.pop();
        host.write(&[0.0f32; 4]);
        rings.push(taps.tap(0, 1, 1.0).unwrap());
        host.write(&[0.0f32; 4]);
        assert_eq!(taps.input_monitor().refused_taps(), 1);
        drop(guests);
        host.write(&[0.0f32; 4]);
        assert!(taps.tap_guest(0, 1, 1.0).is_ok());
        // The refused tap's producer went back: its ring reads as ended once collected.
        taps.collect();
        assert!(extra.is_abandoned());
    }
}
