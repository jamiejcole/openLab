// SPDX-License-Identifier: GPL-3.0-or-later

//! The delay: one delay line per channel, fed back through a one-pole low-pass, so each echo is
//! duller than the one before. A new time is reached by moving the read position (see [`Tap`]).
//!
//! Ping-pong (two channels) sends the middle of the input to the left line and each line's echo to the
//! other one, so the echoes alternate, left first.

use super::filter::one_pole;
use super::line::{Ring, Tap};
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, Rise, TICK_FRAMES, flush};
use super::{BuildError, filled};

pub(super) const PARAMS: [ParamSpec; 5] = [
    ParamSpec::even("time", 1.0, 2_000.0, 350.0),
    ParamSpec::even("feedback", 0.0, 95.0, 30.0),
    ParamSpec::ratio("high_cut", 1_000.0, 20_000.0, 8_000.0),
    ParamSpec::switch("ping_pong"),
    ParamSpec::even("mix", 0.0, 100.0, 25.0),
];

const TIME: usize = 0;
const FEEDBACK: usize = 1;
const HIGH_CUT: usize = 2;
const PING_PONG: usize = 3;
const MIX: usize = 4;

/// How fast the read position moves while the time changes, in eighths of a frame per frame: the
/// echoes sound up to a fifth higher or an octave lower meanwhile.
const TAP_SPEED: u32 = 4;

pub(super) struct Delay {
    rate: f64,
    ring: Ring,
    tap: Tap,
    /// Dry level, wet level, feedback, low-pass coefficient, ping-pong amount.
    set: Lines<5>,
    /// Each channel's low-pass state: its latest echo.
    echoes: Vec<f32>,
    rise: Rise,
}

/// The dry and wet levels for a mix in per cent: the dry sound stays full up to 50 %.
pub(super) fn mix_levels(percent: f64) -> (f64, f64) {
    let m = percent / 50.0;
    ((2.0 - m).min(1.0), m.min(1.0))
}

fn settings(p: &Params, rate: f64) -> [f64; 5] {
    let (dry, wet) = mix_levels(p.value(MIX));
    [
        dry,
        wet,
        p.value(FEEDBACK) / 100.0,
        one_pole(p.value(HIGH_CUT), rate),
        p.value(PING_PONG),
    ]
}

/// The time in whole frames; at least 2, as the gliding read needs.
fn time_frames(ms: f64, rate: f64) -> usize {
    ((ms * rate / 1000.0).round() as usize).max(2)
}

impl Delay {
    pub(super) fn new(rate: f64, channels: usize, params: &Params) -> Result<Self, BuildError> {
        let longest = time_frames(f64::from(PARAMS[TIME].max), rate);
        Ok(Delay {
            rate,
            ring: Ring::new(channels, longest)?,
            tap: Tap::new(time_frames(params.target(TIME), rate), TAP_SPEED),
            set: Lines::new(settings(params, rate)),
            echoes: filled(channels, 0.0)?,
            rise: Rise::DONE,
        })
    }

    pub(super) fn aim(&mut self, params: &Params) {
        self.tap.aim(time_frames(params.target(TIME), self.rate));
        self.set.aim(settings(params, self.rate));
    }

    pub(super) fn jump(&mut self, params: &Params) {
        self.tap = Tap::new(time_frames(params.target(TIME), self.rate), TAP_SPEED);
        self.set = Lines::new(settings(params, self.rate));
    }

    pub(super) fn clear(&mut self) {
        self.ring.empty();
        self.echoes.fill(0.0);
        self.rise = Rise::DONE;
    }

    /// See [`Rise`].
    pub(super) fn begin_softly(&mut self, frames: u32) {
        self.rise = Rise::over(frames);
    }

    pub(super) fn longest(&self) -> usize {
        self.tap.longest()
    }

    pub(super) fn process(&mut self, block: &mut [Channel], n: usize) {
        let mut done = 0;
        while done < n {
            // No frame is read before it is written.
            let part = (n - done).min(self.tap.readable());
            // The arrays it works in are as long as the part, near enough.
            match part {
                0..=2 => self.run::<2>(block, done, part),
                3..=16 => self.run::<16>(block, done, part),
                17..=32 => self.run::<32>(block, done, part),
                _ => self.run::<TICK_FRAMES>(block, done, part),
            }
            done += part;
        }
    }

    /// `n` frames of `block` from `at` on, at most `N`.
    fn run<const N: usize>(&mut self, block: &mut [Channel], at: usize, n: usize) {
        let silent = self.set.rests_at_zero_wet();
        let mut set = Set {
            dry: [0.0; N],
            wet: [0.0; N],
            feedback: [0.0; N],
            cut: [0.0; N],
            ping_pong: [0.0; N],
            rise: [0.0; N],
        };
        for f in 0..n {
            let values = self.set.next().map(|v| v as f32);
            let Set {
                dry,
                wet,
                feedback,
                cut,
                ping_pong,
                rise,
            } = &mut set;
            let to = [dry, wet, feedback, cut, ping_pong];
            for (to, v) in to.into_iter().zip(values) {
                if let Some(to) = to.get_mut(f) {
                    *to = v;
                }
            }
            if let Some(to) = rise.get_mut(f) {
                *to = self.rise.next();
            }
        }
        let crossing = block.len() == 2 && set.ping_pong.iter().any(|v| *v > 0.0);
        for (i, channels) in block.chunks_mut(2).enumerate() {
            let lane = 2 * i;
            match channels {
                [a, b] => {
                    let [mut left, mut right] = self.run_lanes([a, b], lane, (at, n), &set, silent);
                    if crossing {
                        cross(&mut left, &mut right, &set);
                    }
                    self.ring.write(lane, first(&left.to, n));
                    self.ring.write(lane + 1, first(&right.to, n));
                }
                [a] => {
                    let [only] = self.run_lanes([a], lane, (at, n), &set, silent);
                    self.ring.write(lane, first(&only.to, n));
                }
                _ => {}
            }
        }
        self.ring.advance(n);
        self.tap.advance(n);
    }

    /// Plays `C` channels' echoes, and returns what goes into their lines.
    #[inline]
    fn run_lanes<const C: usize, const N: usize>(
        &mut self,
        channels: [&mut Channel; C],
        lane: usize,
        (at, n): (usize, usize),
        set: &Set<N>,
        silent: bool,
    ) -> [Lane<N>; C] {
        let mut read = [[0.0f32; C]; N];
        let read = read.get_mut(..n).unwrap_or_default();
        self.ring.read_smooth(lane, &self.tap, read);
        let mut lanes = [Lane {
            echo: [0.0; N],
            recorded: [0.0; N],
            to: [0.0; N],
        }; C];
        let held = self.echoes.get_mut(lane..lane + C);
        let Some(held) = held.and_then(|held| held.first_chunk_mut::<C>()) else {
            return lanes;
        };
        let mut now = *held;
        for (f, (read, cut)) in read.iter().zip(&set.cut).enumerate() {
            for ((now, x), lane) in now.iter_mut().zip(read).zip(&mut lanes) {
                *now = flush(*now + cut * (x - *now));
                if let Some(echo) = lane.echo.get_mut(f) {
                    *echo = *now;
                }
            }
        }
        *held = now;
        for (channel, lane) in channels.into_iter().zip(&mut lanes) {
            let x = channel.get_mut(at..at + n).unwrap_or_default();
            let mut input = [0.0; N];
            for (to, x) in input.iter_mut().zip(&*x) {
                *to = flush(*x);
            }
            let recorded = lane.recorded.iter_mut().zip(&input).zip(&set.rise);
            for ((recorded, x), rise) in recorded {
                *recorded = x * rise;
            }
            let back = lane.echo.iter().zip(&set.feedback);
            for ((to, recorded), (echo, feedback)) in
                lane.to.iter_mut().zip(&lane.recorded).zip(back)
            {
                *to = flush(recorded + feedback * echo);
            }
            if silent {
                continue;
            }
            let levels = set.dry.iter().zip(&set.wet);
            for (((x, input), echo), (dry, wet)) in
                x.iter_mut().zip(&input).zip(&lane.echo).zip(levels)
            {
                *x = input * dry + echo * wet;
            }
        }
        lanes
    }
}

/// What the parameters give for each frame of a part.
struct Set<const N: usize> {
    dry: [f32; N],
    wet: [f32; N],
    feedback: [f32; N],
    cut: [f32; N],
    ping_pong: [f32; N],
    rise: [f32; N],
}

/// One channel of a part: its echoes, its input as it is recorded, and what its line takes.
#[derive(Clone, Copy)]
struct Lane<const N: usize> {
    echo: [f32; N],
    recorded: [f32; N],
    to: [f32; N],
}

fn first<const N: usize>(x: &[f32; N], n: usize) -> &[f32] {
    x.get(..n).unwrap_or(x)
}

/// Sets what two lines take to `ping_pong` of the way from each feeding itself to each feeding the
/// other.
fn cross<const N: usize>(left: &mut Lane<N>, right: &mut Lane<N>, set: &Set<N>) {
    let amounts = set.feedback.iter().zip(&set.ping_pong);
    let left = left.recorded.iter().zip(&left.echo).zip(&mut left.to);
    let right = right.recorded.iter().zip(&right.echo).zip(&mut right.to);
    for ((((a, left), to_left), ((b, right), to_right)), (feedback, amount)) in
        left.zip(right).zip(amounts)
    {
        let amount = amount.max(0.0);
        let own = 1.0 - amount;
        let middle = (a + b) * 0.5;
        *to_left = flush(own * (a + feedback * left) + amount * (middle + feedback * right));
        *to_right = flush(own * (b + feedback * right) + amount * feedback * left);
    }
}

impl Lines<5> {
    /// Whether no echo is heard: the input then passes through unchanged (the lines still fill).
    fn rests_at_zero_wet(&self) -> bool {
        let [_, wet, ..] = self.now;
        !self.moving() && wet == 0.0
    }
}
