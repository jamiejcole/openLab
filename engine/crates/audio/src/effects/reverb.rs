// SPDX-License-Identifier: GPL-3.0-or-later

//! The reverb: a feedback delay network. For each pair of channels (1 and 2, 3 and 4, and so on; a
//! last odd one alone) the input goes through a high-pass, a pre-delay and three Schroeder all-pass
//! filters into eight delay lines, whose outputs are mixed by a Hadamard matrix and fed back.
//!
//! The matrix keeps the energy it is given and every line's gain is below 1, so the network dies away
//! at every setting. Each line's gain and low-pass (Jot's absorbent filters) follow from its length,
//! so that all of them lose 60 dB in the decay time, and high frequencies sooner with damping.

use std::f64::consts::PI;

use super::delay::mix_levels;
use super::filter::{BUTTERWORTH, Shape, Svf, flush_states, high_pass, usable};
use super::line::{Ring, Tap};
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, Rise, TICK_FRAMES, flush};
use super::{BuildError, filled};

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

/// How fast the read positions move while the size or the pre-delay changes. Sound going round bends
/// by an eighth each time, so a tail in a room that shrinks a lot rises by an octave or two.
const TAP_SPEED: f64 = 0.125;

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

/// One pair of channels.
struct Net {
    pre_delay: Ring,
    diffusers: Ring,
    lines: Ring,
    damped: [f32; LINES],
}

pub(super) struct Reverb {
    rate: f64,
    moving: Moving,
    diffusers: [[usize; DIFFUSERS]; 2],
    nets: Vec<Net>,
    /// Each channel's low-cut state.
    states: Vec<[f64; 2]>,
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

/// The memory `p` of the low-pass `y = (1 − p)·x + p·y` whose level at `w` radians per frame is `r`.
fn low_pass_memory(r: f64, w: f64) -> f64 {
    let r2 = r * r;
    if r2 > 1.0 - 1e-9 {
        return 0.0;
    }
    let b = (1.0 - r2 * w.cos()) / (1.0 - r2);
    1.0 / (b + (b * b - 1.0).max(0.0).sqrt())
}

struct Settings {
    levels: [f64; 4],
    gains: [f64; LINES],
    memory: [f64; LINES],
}

fn settings(p: &Params, rate: f64) -> Settings {
    let (dry, wet) = mix_levels(p.value(MIX));
    let lengths = lengths(p.value(SIZE), rate).map(|n| n as f64);
    // 60 dB (a factor of 10^3) over the decay time.
    let gains = lengths.map(|n| 10f64.powf(-3.0 * n / (p.value(DECAY) * rate)));
    let sooner = 1.0 / (1.0 - 0.9 * p.value(DAMPING) / 100.0) - 1.0;
    let [damped, kept] = [DAMPED_HZ, DECAY_HZ].map(|f| 2.0 * PI * usable(f, rate) / rate);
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
        memory: gains.map(|g| {
            low_pass_memory(g.powf(sooner), damped).min(low_pass_memory(g.powf(0.1), kept))
        }),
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
            pre_delay: Ring::new(2, pre_delay)?,
            diffusers: Ring::new(2 * DIFFUSERS, longest(DIFFUSER_MS.as_flattened()))?,
            lines: Ring::new(LINES, longest(&LINE_MS))?,
            damped: [0.0; LINES],
        })
    }

    /// One frame: the pair's high-passed input in, its reverb out.
    #[inline]
    fn frame(
        &mut self,
        input: [f32; 2],
        m: &mut Moving,
        diffusers: &[[usize; DIFFUSERS]; 2],
    ) -> [f32; 2] {
        let [_, _, width, level] = m.levels.now.map(|v| v as f32);
        self.pre_delay.write(&input.map(flush));
        let at = m.pre_delay.next();
        let mut spread = [
            self.pre_delay.read_between(0, at),
            self.pre_delay.read_between(1, at),
        ];

        // Schroeder's all-pass, three in a row for each channel.
        let mut stored = [[0.0f32; DIFFUSERS]; 2];
        for (side, ((x, stored), delays)) in spread
            .iter_mut()
            .zip(&mut stored)
            .zip(diffusers)
            .enumerate()
        {
            for (i, (stored, delay)) in stored.iter_mut().zip(delays).enumerate() {
                let old = self.diffusers.read(side * DIFFUSERS + i, *delay);
                *stored = flush(*x + DIFFUSION * old);
                *x = old - DIFFUSION * *stored;
            }
        }
        self.diffusers.write(stored.as_flattened());

        let gains = m.gains.next();
        let memory = m.memory.next();
        let [mut left, mut right] = [0.0f32; 2];
        let mut back = [0.0f32; LINES];
        for (lane, ((((tap, damped), back), gain), p)) in m
            .taps
            .iter_mut()
            .zip(&mut self.damped)
            .zip(&mut back)
            .zip(gains)
            .zip(memory)
            .enumerate()
        {
            let x = self.lines.read_between(lane, tap.next());
            *damped = flush(x + (*damped - x) * p as f32);
            *back = *damped * gain as f32;
        }
        for ((x, l), r) in back.iter().zip(OUT[0]).zip(OUT[1]) {
            left += x * l;
            right += x * r;
        }

        hadamard(&mut back);
        let [a, b] = spread.map(|x| x * level);
        for ((x, l), r) in back.iter_mut().zip(IN[0]).zip(IN[1]) {
            *x = flush((*x + a * l + b * r).clamp(-LINE_LIMIT, LINE_LIMIT));
        }
        self.lines.write(&back);

        let (middle, side) = ((left + right) * 0.5, (left - right) * 0.5 * width);
        [middle + side, middle - side]
    }
}

/// Multiplies by the 8 by 8 Hadamard matrix, scaled to keep the energy.
#[inline]
fn hadamard(x: &mut [f32; LINES]) {
    let [a, b, c, d, e, f, g, h] = *x;
    let [a, b, c, d, e, f, g, h] = [a + b, a - b, c + d, c - d, e + f, e - f, g + h, g - h];
    let [a, b, c, d, e, f, g, h] = [a + c, b + d, a - c, b - d, e + g, f + h, e - g, f - h];
    *x = [a + e, b + f, c + g, d + h, a - e, b - f, c - g, d - h]
        .map(|v| v * (std::f32::consts::FRAC_1_SQRT_2 * 0.5));
}

impl Reverb {
    pub(super) fn new(rate: f64, channels: usize, params: &Params) -> Result<Self, BuildError> {
        let s = settings(params, rate);
        let mut nets = Vec::new();
        nets.try_reserve_exact(channels.div_ceil(2))
            .map_err(|_| BuildError::OutOfMemory)?;
        for _ in 0..channels.div_ceil(2) {
            nets.push(Net::new(rate)?);
        }
        Ok(Reverb {
            rate,
            moving: Moving {
                levels: Lines::new(s.levels),
                gains: Lines::new(s.gains),
                memory: Lines::new(s.memory),
                low_cut: Svf::new(low_cut(params, rate)),
                pre_delay: Tap::new(pre_delay_frames(params.target(PRE_DELAY), rate), TAP_SPEED),
                taps: lengths(params.target(SIZE), rate).map(|n| Tap::new(n, TAP_SPEED)),
                rise: Rise::DONE,
            },
            diffusers: DIFFUSER_MS.map(|side| side.map(|ms| frames(ms, rate))),
            nets,
            states: filled(channels, [0.0; 2])?,
        })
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
    }

    pub(super) fn snap(&mut self) {
        self.moving.pre_delay.snap();
        self.moving.taps.iter_mut().for_each(Tap::snap);
    }

    pub(super) fn clear(&mut self) {
        for net in &mut self.nets {
            net.pre_delay.empty();
            net.diffusers.empty();
            net.lines.empty();
            net.damped = [0.0; LINES];
        }
        self.states.fill([0.0; 2]);
        self.moving.rise = Rise::DONE;
    }

    /// See [`Rise`].
    pub(super) fn begin_softly(&mut self, frames: u32) {
        self.moving.rise = Rise::over(frames);
    }

    pub(super) fn tick(&mut self) {
        flush_states(&mut self.states);
    }

    pub(super) fn longest(&self) -> usize {
        let lines = self.moving.taps.iter().map(Tap::longest).max();
        self.moving.pre_delay.longest() + lines.unwrap_or(0)
    }

    pub(super) fn process(&mut self, block: &mut [Channel], n: usize) {
        let start = self.moving;
        let [_, wet, ..] = start.levels.now;
        let silent = !start.levels.moving() && wet == 0.0;
        for ((pair, states), net) in block
            .chunks_mut(2)
            .zip(self.states.chunks_mut(2))
            .zip(&mut self.nets)
        {
            // Every pair starts from the same place.
            let mut m = start;
            let mut inputs = [[0.0f64; TICK_FRAMES]; 2];
            for ((channel, state), input) in pair.iter().zip(states).zip(&mut inputs) {
                for (to, x) in input.iter_mut().zip(channel).take(n) {
                    *to = f64::from(flush(*x));
                }
                m.low_cut = start
                    .low_cut
                    .run(input.get_mut(..n).unwrap_or(&mut []), state);
            }
            let Some((left, right)) = pair.split_first_mut() else {
                return;
            };
            let mut right = right.first_mut().map(|r| r.iter_mut());
            let [a, b] = &inputs;
            for ((l, a), b) in left.iter_mut().zip(a).zip(b).take(n) {
                let [dry, wet, ..] = m.levels.next().map(|v| v as f32);
                let rise = m.rise.next();
                let input = [*a as f32 * rise, *b as f32 * rise];
                let out = net.frame(input, &mut m, &self.diffusers);
                let r = right.as_mut().and_then(Iterator::next);
                if silent {
                    continue;
                }
                *l = flush(*l) * dry + out[0] * wet;
                if let Some(r) = r {
                    *r = flush(*r) * dry + out[1] * wet;
                }
            }
            self.moving = m;
        }
    }
}
