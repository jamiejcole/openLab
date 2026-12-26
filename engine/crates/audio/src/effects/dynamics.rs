// SPDX-License-Identifier: GPL-3.0-or-later

//! The compressor and the limiter after it: feed-forward, one gain for all channels, no look-ahead
//! (so no delay).
//!
//! The compressor works on the gain reduction in dB (the log-domain design with a soft knee and a
//! decoupled peak detector, as Giannoulis, Massberg and Reiss describe it): the curve gives the
//! reduction the loudest channel's sample asks for, a peak detector holds it and lets it go with the
//! release time, and the reduction applied approaches that with the attack time. Both times are the
//! time constant: 63 % of the way.

use super::filter::gain;
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, TICK_FRAMES, flush};

pub(super) const PARAMS: [ParamSpec; 8] = [
    ParamSpec::even("threshold", -60.0, 0.0, -18.0),
    ParamSpec::even("ratio", 1.0, 20.0, 3.0),
    ParamSpec::ratio("attack", 0.1, 200.0, 10.0),
    ParamSpec::ratio("release", 5.0, 2_000.0, 120.0),
    ParamSpec::even("knee", 0.0, 24.0, 6.0),
    ParamSpec::even("makeup", 0.0, 24.0, 0.0),
    ParamSpec::switch("limiter_on"),
    ParamSpec::even("ceiling", -24.0, 0.0, -1.0),
];

const THRESHOLD: usize = 0;
const RATIO: usize = 1;
const ATTACK: usize = 2;
const RELEASE: usize = 3;
const KNEE: usize = 4;
const MAKEUP: usize = 5;
const LIMITER_ON: usize = 6;
const CEILING: usize = 7;

/// The limiter's release (its attack is immediate, or a peak would pass).
const LIMITER_RELEASE_SECONDS: f64 = 0.1;

pub(super) struct Dynamics {
    rate: f64,
    /// Threshold, slope (`1 − 1/ratio`), half the knee, make-up in dB, limiter amount, ceiling
    /// (linear), and the step towards a target per frame of the attack and of the release.
    set: Lines<8>,
    limiter_step: f64,
    /// The peak detector's reduction, and the one applied (dB, 0 or more).
    held: f64,
    reduction: f64,
    /// The limiter's gain.
    limit: f64,
    /// No peak up to this one is reduced on this tick. A little less than the least there is, so that
    /// no rounding matters.
    untouched: f64,
    /// The last level in dB and its gain: at rest it is the same frame after frame.
    level: (f64, f64),
}

/// The highest peak that is certainly under the knee from the values `now` until `end`.
fn untouched(now: &[f64; 8], end: &[f64; 8]) -> f64 {
    // Both ends of a straight line are its extremes. A millionth is far more than any rounding.
    let [a, b] = [now, end].map(|[threshold, _, half_knee, ..]| threshold - half_knee);
    gain(a.min(b)) * (1.0 - 1e-6)
}

/// The step per frame of a one-pole approach with this time constant.
fn approach(seconds: f64, rate: f64) -> f64 {
    -(-1.0 / (seconds * rate)).exp_m1()
}

fn settings(p: &Params, rate: f64) -> [f64; 8] {
    [
        p.value(THRESHOLD),
        1.0 - 1.0 / p.value(RATIO),
        p.value(KNEE) * 0.5,
        p.value(MAKEUP),
        p.value(LIMITER_ON),
        gain(p.value(CEILING)),
        approach(p.value(ATTACK) / 1000.0, rate),
        approach(p.value(RELEASE) / 1000.0, rate),
    ]
}

/// How far (in dB) a level `over` dB above the threshold is reduced: nothing below the knee, a
/// parabola inside it, `slope` dB per dB above.
fn curve(over: f64, slope: f64, half_knee: f64) -> f64 {
    if over <= -half_knee {
        0.0
    } else if over < half_knee {
        let into = over + half_knee;
        slope * into * into / (4.0 * half_knee)
    } else {
        slope * over
    }
}

/// How far a compressor and its limiter hold the sound down: [`Dynamics`]' peak detector, the
/// reduction applied (dB) and the limiter's gain.
pub(super) type Held = [f64; 3];

/// Not at all.
pub(super) const LET_GO: Held = [0.0, 0.0, 1.0];

impl Dynamics {
    pub(super) fn new(rate: f64, params: &Params) -> Self {
        let set = settings(params, rate);
        Dynamics {
            rate,
            set: Lines::new(set),
            limiter_step: approach(LIMITER_RELEASE_SECONDS, rate),
            held: 0.0,
            reduction: 0.0,
            limit: 1.0,
            untouched: untouched(&set, &set),
            level: (0.0, 1.0),
        }
    }

    pub(super) fn aim(&mut self, params: &Params) {
        let end = settings(params, self.rate);
        self.set.aim(end);
        self.untouched = untouched(&self.set.now, &end);
    }

    pub(super) fn jump(&mut self, params: &Params) {
        let set = settings(params, self.rate);
        self.set = Lines::new(set);
        self.untouched = untouched(&set, &set);
    }

    pub(super) fn clear(&mut self) {
        self.hold(LET_GO);
    }

    pub(super) fn held(&self) -> Held {
        [self.held, self.reduction, self.limit]
    }

    pub(super) fn hold(&mut self, held: Held) {
        [self.held, self.reduction, self.limit] = held;
    }

    pub(super) fn process(&mut self, block: &mut [Channel], frames: usize) {
        let mut peaks = [0.0f32; TICK_FRAMES];
        for channel in block.iter() {
            for (peak, x) in peaks.iter_mut().zip(channel) {
                *peak = peak.max(x.abs());
            }
        }
        // The gain of each frame, and the most a sample may be after it.
        let mut gains = [(1.0f32, f32::MAX); TICK_FRAMES];
        let mut unity = true;
        for (out, peak) in gains.iter_mut().zip(peaks).take(frames) {
            *out = self.frame(f64::from(flush(peak)));
            unity &= *out == (1.0, f32::MAX);
        }
        if unity {
            return;
        }
        for channel in block.iter_mut() {
            for (x, (gain, most)) in channel.iter_mut().zip(gains).take(frames) {
                *x = flush(flush(*x) * gain).clamp(-most, most);
            }
        }
    }

    #[inline]
    fn frame(&mut self, peak: f64) -> (f32, f32) {
        let [
            threshold,
            slope,
            half_knee,
            makeup,
            limiting,
            ceiling,
            attack,
            release,
        ] = self.set.next();
        let wanted = if slope > 0.0 && peak > self.untouched {
            curve(20.0 * peak.log10() - threshold, slope, half_knee)
        } else {
            0.0
        };
        self.held = wanted.max(self.held + (wanted - self.held) * release);
        // Far under what 32 bits can show: finish the approach to no reduction at all.
        if self.held < 1e-7 {
            self.held = 0.0;
        }
        let nearer = self.reduction + (self.held - self.reduction) * attack;
        self.reduction = nearer.min(self.held);
        let db = makeup - self.reduction;
        if db != self.level.0 {
            self.level = (db, gain(db));
        }
        let (_, mut g) = self.level;
        let mut most = f32::MAX;
        if limiting > 0.0 {
            self.limit += (1.0 - self.limit) * self.limiter_step;
            if peak * g * self.limit > ceiling {
                self.limit = ceiling / (peak * g);
            }
            if self.limit > 1.0 - 1e-9 {
                self.limit = 1.0;
            }
            g *= 1.0 + (self.limit - 1.0) * limiting;
            // Rounding alone could pass the ceiling now.
            if limiting >= 1.0 {
                most = ceiling as f32;
            }
        } else {
            self.limit = 1.0;
        }
        (g as f32, most)
    }
}
