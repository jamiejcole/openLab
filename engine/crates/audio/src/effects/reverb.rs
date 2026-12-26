// SPDX-License-Identifier: GPL-3.0-or-later

//! The reverb: a feedback delay network. For each pair of channels (1 and 2, 3 and 4, and so on; a
//! last odd one alone) the input goes through a high-pass, a pre-delay and three Schroeder all-pass
//! filters into eight delay lines, whose outputs are mixed by a Hadamard matrix and fed back.
//!
//! The matrix keeps the energy it is given and every line's gain is below 1, so the network dies away
//! at every setting. Each line's gain and low-pass (Jot's absorbent filters) follow from its length,
//! so that all of them lose 60 dB in the decay time, and high frequencies sooner with damping.

use std::f64::consts::PI;

use super::BuildError;
use super::delay::mix_levels;
use super::filter::{BUTTERWORTH, Shape, Svf, flush_states, high_pass, usable};
use super::line::{Lanes, Tap};
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, Rise, TICK_FRAMES, flush};

pub(super) const PARAMS: [ParamSpec; 7] = [
    ParamSpec::even("size", 0.0, 100.0, 50.0),
    ParamSpec::ratio("decay", 0.2, 20.0, 2.0),
    ParamSpec::even("pre_delay", 0.0, 200.0, 20.0),
    ParamSpec::even("damping", 0.0, 100.0, 50.0),
    ParamSpec::cut("low_cut", 20.0, 1_000.0, 100.0),
    ParamSpec::even("width", 0.0, 100.0, 100.0),
    ParamSpec::even("mix", 0.0, 100.0, 20.0),
];

const SIZE: usize = 0;
const DECAY: usize = 1;
const PRE_DELAY: usize = 2;
const DAMPING: usize = 3;
const LOW_CUT: usize = 4;
const WIDTH: usize = 5;
const MIX: usize = 6;

const LINES: usize = 8;

/// The lines' lengths at the largest size, with no common rhythm; the smallest is 15 % of it.
const LINE_MS: [f64; LINES] = [61.3, 68.9, 75.1, 82.7, 89.9, 96.7, 104.3, 113.9];
const SMALLEST: f64 = 0.15;

/// The all-pass filters of the two channels, and their gain.
const DIFFUSER_MS: [[f64; DIFFUSERS]; 2] = [[1.9, 3.1, 5.3], [2.1, 3.5, 4.9]];
const DIFFUSERS: usize = 3;
const DIFFUSION: f32 = 0.6;

/// Which way round each line takes a channel in and gives it out: patterns that share nothing, so
/// left and right sound apart, and none of them a row of the matrix.
const IN: [[f32; LINES]; 2] = [
    [1.0, 1.0, 1.0, -1.0, 1.0, -1.0, -1.0, -1.0],
    [1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, 1.0],
];
const OUT: [[f32; LINES]; 2] = [
    [1.0, -1.0, -1.0, -1.0, 1.0, 1.0, 1.0, -1.0],
    [1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, -1.0],
];

/// Damping is stated at this frequency: at 100 % it is to die ten times as fast as the lowest ones,
/// as far as [`DECAY_HZ`] lets it.
const DAMPED_HZ: f64 = 5_000.0;

/// The decay time is stated here, and damping may shorten it by a tenth at most: a one-pole filter
/// steep enough to kill the highs of a short decay at once would take the middle with them.
const DECAY_HZ: f64 = 500.0;

/// How fast the read positions move while the size or the pre-delay changes, in eighths of a frame
/// per frame. Sound going round bends by an eighth each time, so a tail in a room that shrinks a lot
/// rises by an octave or two.
const TAP_SPEED: u32 = 1;

/// A line never holds more than this, whatever is fed in (inputs stop at 16).
const LINE_LIMIT: f32 = 256.0;

/// What moves frame by frame.
#[derive(Clone, Copy)]
struct Moving {
    /// Dry level, wet level, width, the network's input level.
    levels: Lines<4>,
    /// Each line's gain, and its low-pass's memory (0 is no low-pass).
    gains: Lines<LINES>,
    memory: Lines<LINES>,
    low_cut: Svf,
    pre_delay: Tap,
    taps: [Tap; LINES],
    rise: Rise,
}

/// One pair of channels. The last one's second is silent when their number is odd.
struct Net {
    /// Each channel's low-cut state.
    states: [[f64; 2]; 2],
    pre_delay: Lanes,
    diffusers: Lanes,
    lines: Lanes,
    damped: [f32; LINES],
}

pub(super) struct Reverb {
    rate: f64,
    moving: Moving,
    diffusers: [[usize; DIFFUSERS]; 2],
    /// The most frames worked on at once: no line may be read before it is written. Less than a tick
    /// only at sample rates far below any device's.
    at_once: usize,
    nets: Vec<Net>,
}

fn frames(ms: f64, rate: f64) -> usize {
    ((ms * rate / 1000.0).round() as usize).max(1)
}

fn lengths(size: f64, rate: f64) -> [usize; LINES] {
    LINE_MS.map(|ms| frames(ms * (SMALLEST + (1.0 - SMALLEST) * size / 100.0), rate))
}

/// The pre-delay line is written before it is read, so its positions are one frame further.
fn pre_delay_frames(ms: f64, rate: f64) -> usize {
    (ms * rate / 1000.0).round() as usize + 1
}

/// The memory `p` of the low-pass `y = (1 − p)·x + p·y` whose power is `e^r2` at the frequency whose
/// radians per frame have the cosine `cos`.
fn low_pass_memory(r2: f64, cos: f64) -> f64 {
    let r2 = r2.exp();
    if r2 > 1.0 - 1e-9 {
        return 0.0;
    }
    let b = (1.0 - r2 * cos) / (1.0 - r2);
    1.0 / (b + (b * b - 1.0).max(0.0).sqrt())
}

struct Settings {
    levels: [f64; 4],
    gains: [f64; LINES],
    memory: [f64; LINES],
}

fn settings(p: &Params, rate: f64) -> Settings {
    let (dry, wet) = mix_levels(p.value(MIX));
    // 60 dB (a factor of 10^3) over the decay time, as the logarithm of each line's gain.
    let per_frame = -3.0 * std::f64::consts::LN_10 / (p.value(DECAY) * rate);
    let gains = lengths(p.value(SIZE), rate).map(|n| per_frame * n as f64);
    let sooner = 1.0 / (1.0 - 0.9 * p.value(DAMPING) / 100.0) - 1.0;
    let [damped, kept] = [DAMPED_HZ, DECAY_HZ].map(|f| (2.0 * PI * usable(f, rate) / rate).cos());
    let memory = gains.map(|g| {
        let (damped, kept) = (
            low_pass_memory(2.0 * g * sooner, damped),
            low_pass_memory(2.0 * g * 0.1, kept),
        );
        damped.min(kept)
    });
    let gains = gains.map(f64::exp);
    // A long decay stores more sound; taking in less keeps the reverb about as loud.
    let loss = 1.0 - gains.iter().map(|g| g * g).sum::<f64>() / LINES as f64;
    Settings {
        levels: [
            dry,
            wet,
            p.value(WIDTH) / 100.0,
            (loss / 2.0 / LINES as f64).sqrt(),
        ],
        gains,
        memory,
    }
}

fn low_cut(p: &Params, rate: f64) -> Shape {
    high_pass(p.value(LOW_CUT), BUTTERWORTH, rate)
}

impl Net {
    fn new(rate: f64) -> Result<Self, BuildError> {
        let longest = |ms: &[f64]| ms.iter().map(|ms| frames(*ms, rate)).max().unwrap_or(1);
        let pre_delay = pre_delay_frames(f64::from(PARAMS[PRE_DELAY].max), rate);
        Ok(Net {
            states: [[0.0; 2]; 2],
            pre_delay: Lanes::new(2, pre_delay)?,
            diffusers: Lanes::new(2 * DIFFUSERS, longest(DIFFUSER_MS.as_flattened()))?,
            lines: Lanes::new(LINES, longest(&LINE_MS))?,
            damped: [0.0; LINES],
        })
    }

    /// The next `n` frames, at most `N`: the pair's input in, its reverb out. They go through each
    /// stage together, not one by one, which takes about half the time; so no line may be shorter
    /// than `n` ([`Reverb::at_once`]).
    fn run<const N: usize>(
        &mut self,
        io: &mut [[f32; N]; 2],
        n: usize,
        m: &mut Moving,
        diffusers: &[[usize; DIFFUSERS]; 2],
        [width, level]: [&[f32; N]; 2],
    ) {
        self.cut_low(io, n, m);
        for (side, x) in io.iter().enumerate() {
            self.pre_delay.write::<N>(side, first(x, n));
        }
        self.pre_delay.advance(n);
        for (side, x) in io.iter_mut().enumerate() {
            // Written before it is read: a delay of 1 is the frame itself.
            let x = first_mut(x, n);
            self.pre_delay.read_at::<N>(side, &m.pre_delay, n - 1, x);
        }
        m.pre_delay.advance(n);
        self.diffuse(io, n, diffusers);

        let mut back = [[0.0f32; N]; LINES];
        for (lane, (tap, back)) in m.taps.iter_mut().zip(&mut back).enumerate() {
            self.lines.read_at::<N>(lane, tap, 0, first_mut(back, n));
            tap.advance(n);
        }
        damp(&mut back, &mut self.damped, n, m);

        let mut out = [[0.0f32; N]; 2];
        for (lane, back) in back.iter().enumerate() {
            for (out, signs) in out.iter_mut().zip(&OUT) {
                let sign = signs.get(lane).copied().unwrap_or(0.0);
                out.iter_mut().zip(back).for_each(|(o, x)| *o += x * sign);
            }
        }

        hadamard(&mut back);
        for x in io.iter_mut() {
            x.iter_mut().zip(level).for_each(|(x, level)| *x *= level);
        }
        let [a, b] = &*io;
        for (lane, ((back, l), r)) in back.iter_mut().zip(IN[0]).zip(IN[1]).enumerate() {
            for ((x, a), b) in back.iter_mut().zip(a).zip(b) {
                *x = flush((*x + a * l + b * r).clamp(-LINE_LIMIT, LINE_LIMIT));
            }
            self.lines.write::<N>(lane, first(back, n));
        }
        self.lines.advance(n);

        let [l, r] = io;
        let [left, right] = &out;
        for ((((l, r), left), right), width) in l.iter_mut().zip(r).zip(left).zip(right).zip(width)
        {
            let (middle, side) = ((left + right) * 0.5, (left - right) * 0.5 * width);
            (*l, *r) = (middle + side, middle - side);
        }
    }

    /// The low cut, and the rise of a network that begins in the middle of a sound.
    fn cut_low<const N: usize>(&mut self, io: &mut [[f32; N]; 2], n: usize, m: &mut Moving) {
        let [l, r] = io;
        let mut x = [[0.0f64; 2]; N];
        for ((x, l), r) in x.iter_mut().zip(&*l).zip(&*r).take(n) {
            *x = [f64::from(flush(*l)), f64::from(flush(*r))];
        }
        m.low_cut = m
            .low_cut
            .run_pair(x.get_mut(..n).unwrap_or_default(), &mut self.states);
        for (([a, b], l), r) in x.iter().zip(l).zip(r).take(n) {
            let rise = m.rise.next();
            (*l, *r) = (flush(*a as f32 * rise), flush(*b as f32 * rise));
        }
    }

    /// Schroeder's all-pass, three in a row for each channel.
    fn diffuse<const N: usize>(
        &mut self,
        io: &mut [[f32; N]; 2],
        n: usize,
        diffusers: &[[usize; DIFFUSERS]; 2],
    ) {
        for (side, (x, delays)) in io.iter_mut().zip(diffusers).enumerate() {
            for (i, delay) in delays.iter().enumerate() {
                let lane = side * DIFFUSERS + i;
                let (mut old, mut stored) = ([0.0f32; N], [0.0f32; N]);
                self.diffusers
                    .read::<N>(lane, *delay, first_mut(&mut old, n));
                for ((x, old), stored) in x.iter_mut().zip(&old).zip(&mut stored) {
                    *stored = flush(*x + DIFFUSION * old);
                    *x = old - DIFFUSION * *stored;
                }
                self.diffusers.write::<N>(lane, first(&stored, n));
            }
        }
        self.diffusers.advance(n);
    }
}

fn first<const N: usize>(x: &[f32; N], n: usize) -> &[f32] {
    x.get(..n).unwrap_or(x)
}

fn first_mut<const N: usize>(x: &mut [f32; N], n: usize) -> &mut [f32] {
    x.get_mut(..n).unwrap_or_default()
}

/// Each line's low-pass and gain. A frame needs the one before, so the lines go side by side.
fn damp<const N: usize>(
    back: &mut [[f32; N]; LINES],
    damped: &mut [f32; LINES],
    n: usize,
    m: &mut Moving,
) {
    let mut now = *damped;
    let [a, b, c, d, e, f, g, h] = back;
    let lines = a
        .iter_mut()
        .zip(b)
        .zip(c)
        .zip(d)
        .zip(e)
        .zip(f)
        .zip(g)
        .zip(h);
    for (((((((a, b), c), d), e), f), g), h) in lines.take(n) {
        let gains = m.gains.next();
        let memory = m.memory.next();
        let mut x = [*a, *b, *c, *d, *e, *f, *g, *h];
        for (((x, now), gain), p) in x.iter_mut().zip(&mut now).zip(gains).zip(memory) {
            *now = flush(*x + (*now - *x) * p as f32);
            *x = *now * gain as f32;
        }
        [*a, *b, *c, *d, *e, *f, *g, *h] = x;
    }
    *damped = now;
}

/// Multiplies each frame by the 8 by 8 Hadamard matrix, scaled to keep the energy.
fn hadamard<const N: usize>(x: &mut [[f32; N]; LINES]) {
    let [a, b, c, d, e, f, g, h] = x;
    for (a, b) in [(&mut *a, &mut *b), (c, d), (e, f), (g, h)] {
        sum_and_difference(a, b);
    }
    let [a, b, c, d, e, f, g, h] = x;
    for (a, b) in [(&mut *a, &mut *c), (b, d), (e, g), (f, h)] {
        sum_and_difference(a, b);
    }
    let [a, b, c, d, e, f, g, h] = x;
    for (a, b) in [(&mut *a, &mut *e), (b, f), (c, g), (d, h)] {
        sum_and_difference(a, b);
    }
    for x in x.as_flattened_mut() {
        *x *= std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    }
}

fn sum_and_difference<const N: usize>(a: &mut [f32; N], b: &mut [f32; N]) {
    for (a, b) in a.iter_mut().zip(b) {
        (*a, *b) = (*a + *b, *a - *b);
    }
}

impl Moving {
    /// At rest where the parameters lead to.
    fn new(params: &Params, rate: f64) -> Self {
        let s = settings(params, rate);
        Moving {
            levels: Lines::new(s.levels),
            gains: Lines::new(s.gains),
            memory: Lines::new(s.memory),
            low_cut: Svf::new(low_cut(params, rate)),
            pre_delay: Tap::new(pre_delay_frames(params.target(PRE_DELAY), rate), TAP_SPEED),
            taps: lengths(params.target(SIZE), rate).map(|n| Tap::new(n, TAP_SPEED)),
            rise: Rise::DONE,
        }
    }
}

impl Reverb {
    pub(super) fn new(rate: f64, channels: usize, params: &Params) -> Result<Self, BuildError> {
        let mut nets = Vec::new();
        nets.try_reserve_exact(channels.div_ceil(2))
            .map_err(|_| BuildError::OutOfMemory)?;
        for _ in 0..channels.div_ceil(2) {
            nets.push(Net::new(rate)?);
        }
        let mut reverb = Reverb {
            rate,
            moving: Moving::new(params, rate),
            diffusers: DIFFUSER_MS.map(|side| side.map(|ms| frames(ms, rate))),
            at_once: 1,
            nets,
        };
        reverb.fit();
        Ok(reverb)
    }

    /// Works out [`Reverb::at_once`], which then holds until a tap gets a new target.
    fn fit(&mut self) {
        let taps = self.moving.taps.iter().map(Tap::shortest);
        let diffusers = self.diffusers.as_flattened().iter().copied();
        let shortest = taps.chain(diffusers).min().unwrap_or(1);
        self.at_once = shortest.clamp(1, TICK_FRAMES);
    }

    pub(super) fn aim(&mut self, params: &Params) {
        let s = settings(params, self.rate);
        let m = &mut self.moving;
        m.levels.aim(s.levels);
        m.gains.aim(s.gains);
        m.memory.aim(s.memory);
        m.low_cut.aim(low_cut(params, self.rate));
        m.pre_delay
            .aim(pre_delay_frames(params.target(PRE_DELAY), self.rate));
        for (tap, n) in m
            .taps
            .iter_mut()
            .zip(lengths(params.target(SIZE), self.rate))
        {
            tap.aim(n);
        }
        self.fit();
    }

    pub(super) fn jump(&mut self, params: &Params) {
        let rise = self.moving.rise;
        self.moving = Moving::new(params, self.rate);
        self.moving.rise = rise;
        self.fit();
    }

    pub(super) fn clear(&mut self) {
        for net in &mut self.nets {
            net.states = [[0.0; 2]; 2];
            net.pre_delay.empty();
            net.diffusers.empty();
            net.lines.empty();
            net.damped = [0.0; LINES];
        }
        self.moving.rise = Rise::DONE;
    }

    /// See [`Rise`].
    pub(super) fn begin_softly(&mut self, frames: u32) {
        self.moving.rise = Rise::over(frames);
    }

    pub(super) fn tick(&mut self) {
        for net in &mut self.nets {
            flush_states(&mut net.states);
        }
    }

    pub(super) fn longest(&self) -> usize {
        let lines = self.moving.taps.iter().map(Tap::longest).max();
        self.moving.pre_delay.longest() + lines.unwrap_or(0)
    }

    pub(super) fn process(&mut self, block: &mut [Channel], n: usize) {
        let mut done = 0;
        while done < n {
            let part = (n - done).min(self.at_once);
            // The arrays it works in are as long as the part, near enough: short blocks, and a tick
            // cut into many parts by commands, cost little more than whole ticks.
            match part {
                0..=2 => self.run::<2>(block, done, part),
                3..=8 => self.run::<8>(block, done, part),
                9..=16 => self.run::<16>(block, done, part),
                17..=32 => self.run::<32>(block, done, part),
                _ => self.run::<TICK_FRAMES>(block, done, part),
            }
            done += part;
        }
    }

    /// `n` frames of `block` from `at` on, at most `N`.
    fn run<const N: usize>(&mut self, block: &mut [Channel], at: usize, n: usize) {
        let moving = &mut self.moving;
        let [_, wet, ..] = moving.levels.now;
        let silent = !moving.levels.moving() && wet == 0.0;
        let [mut dry, mut wet, mut width, mut level] = [[0.0f32; N]; 4];
        let levels = dry.iter_mut().zip(&mut wet).zip(&mut width).zip(&mut level);
        for (((dry, wet), width), level) in levels.take(n) {
            [*dry, *wet, *width, *level] = moving.levels.next().map(|v| v as f32);
        }
        let last = self.nets.len().saturating_sub(1);
        for (i, (pair, net)) in block.chunks_mut(2).zip(&mut self.nets).enumerate() {
            // Every pair starts from the same place; the last one moves it on.
            let mut copy;
            let m = if i < last {
                copy = *moving;
                &mut copy
            } else {
                &mut *moving
            };
            let mut io = [[0.0f32; N]; 2];
            for (channel, io) in pair.iter().zip(&mut io) {
                let from = channel.iter().skip(at).take(n);
                io.iter_mut().zip(from).for_each(|(to, x)| *to = *x);
            }
            net.run(&mut io, n, m, &self.diffusers, [&width, &level]);
            if silent {
                continue;
            }
            for (channel, out) in pair.iter_mut().zip(&io) {
                let x = channel.iter_mut().skip(at).take(n);
                for (((x, out), dry), wet) in x.zip(out).zip(&dry).zip(&wet) {
                    *x = flush(*x) * dry + out * wet;
                }
            }
        }
    }
}
