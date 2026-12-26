// SPDX-License-Identifier: GPL-3.0-or-later

//! The delay: one delay line per channel, fed back through a one-pole low-pass, so each echo is
//! duller than the one before. A new time is reached by moving the read position (see [`Tap`]).
//!
//! Ping-pong (two channels) sends the middle of the input to the left line and each line's echo to the
//! other one, so the echoes alternate, left first.

use super::filter::one_pole;
use super::line::{Ring, Tap};
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, Rise, flush};
use super::{BuildError, MAX_CHANNELS, filled};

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

    pub(super) fn snap(&mut self) {
        self.tap.snap();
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

    pub(super) fn process(&mut self, block: &mut [Channel], frames: usize) {
        let stereo = self.echoes.len() == 2;
        let silent = self.set.rests_at_zero_wet();
        for f in 0..frames {
            let at = self.tap.next();
            let [dry, wet, feedback, cut, ping_pong] = self.set.next().map(|v| v as f32);
            let rise = self.rise.next();
            // What goes into the lines this frame.
            let mut frame = [0.0f32; MAX_CHANNELS];
            for (lane, ((channel, echo), to)) in block
                .iter_mut()
                .zip(&mut self.echoes)
                .zip(&mut frame)
                .enumerate()
            {
                let Some(x) = channel.get_mut(f) else {
                    continue;
                };
                let input = flush(*x);
                *echo = flush(*echo + cut * (self.ring.read_smooth(lane, at) - *echo));
                let recorded = input * rise;
                *to = flush(recorded + feedback * *echo);
                if !silent {
                    *x = input * dry + *echo * wet;
                }
                if stereo && ping_pong > 0.0 {
                    // Held until both channels are known.
                    *to = recorded;
                }
            }
            if stereo && ping_pong > 0.0 {
                cross(&mut frame, &self.echoes, feedback, ping_pong);
            }
            self.ring.write(&frame);
        }
    }
}

/// Turns the two inputs in `frame` into what the two lines take: `amount` of the way from each line
/// feeding itself to each feeding the other.
fn cross(frame: &mut [f32; MAX_CHANNELS], echoes: &[f32], feedback: f32, amount: f32) {
    let (&[left, right], [to_left, to_right, ..]) = (echoes, frame) else {
        return;
    };
    let (a, b) = (*to_left, *to_right);
    let own = 1.0 - amount;
    let middle = (a + b) * 0.5;
    *to_left = flush(own * (a + feedback * left) + amount * (middle + feedback * right));
    *to_right = flush(own * (b + feedback * right) + amount * feedback * left);
}

impl Lines<5> {
    /// Whether no echo is heard: the input then passes through unchanged (the lines still fill).
    fn rests_at_zero_wet(&self) -> bool {
        let [_, wet, ..] = self.now;
        !self.moving() && wet == 0.0
    }
}
