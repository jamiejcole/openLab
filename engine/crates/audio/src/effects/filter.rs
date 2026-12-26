// SPDX-License-Identifier: GPL-3.0-or-later

//! The filters the effects share: a second-order state-variable filter and a one-pole low-pass.

use std::f64::consts::PI;

use super::smoothing::{Lines, flush_wide};

/// A Butterworth filter's Q.
pub(super) const BUTTERWORTH: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// `freq` as the filters take it: at most 0.45 of the sample rate.
pub(super) fn usable(freq: f64, rate: f64) -> f64 {
    freq.min(rate * 0.45)
}

/// `10^(db / 20)`; exactly 1 at 0 dB.
pub(super) fn gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// What a [`Svf`] is set to: its frequency `g`, its damping `k`, how much of the input drives it, and
/// how much of the input, the band-pass and the low-pass its output is made of.
pub(super) type Shape = [f64; 6];

fn warped(freq: f64, rate: f64) -> f64 {
    (PI * usable(freq, rate) / rate).tan()
}

/// Passes everything through.
pub(super) const OUT: Shape = [1.0, 1.0, 0.0, 1.0, 0.0, 0.0];

pub(super) fn low_pass(freq: f64, q: f64, rate: f64) -> Shape {
    [warped(freq, rate), 1.0 / q, 1.0, 0.0, 0.0, 1.0]
}

pub(super) fn high_pass(freq: f64, q: f64, rate: f64) -> Shape {
    let k = 1.0 / q;
    [warped(freq, rate), k, 1.0, 1.0, -k, -1.0]
}

/// The gain is in the drive, not in the output, so what the filter holds is already at the level it
/// is heard at. Scaling the output instead would multiply what a narrow band has stored by the
/// damping of a wide one when Q drops, a burst many times louder than either.
pub(super) fn bell(freq: f64, q: f64, db: f64, rate: f64) -> Shape {
    let a = gain(db * 0.5);
    let k = 1.0 / (q * a);
    [warped(freq, rate), k, k * (a * a - 1.0), 1.0, 1.0, 0.0]
}

/// Half the gain (in dB) at `freq`, all of it well below.
pub(super) fn low_shelf(freq: f64, db: f64, rate: f64) -> Shape {
    let a = gain(db * 0.5);
    let k = 1.0 / BUTTERWORTH;
    let g = warped(freq, rate) / a.sqrt();
    [g, k, 1.0, 1.0, k * (a - 1.0), a * a - 1.0]
}

/// Half the gain (in dB) at `freq`, all of it well above.
pub(super) fn high_shelf(freq: f64, db: f64, rate: f64) -> Shape {
    let a = gain(db * 0.5);
    let k = 1.0 / BUTTERWORTH;
    let g = warped(freq, rate) * a.sqrt();
    [g, k, 1.0, a * a, k * (1.0 - a) * a, 1.0 - a * a]
}

/// `shape` faded in by `amount`: 0 passes the input through, 1 is all of the filter.
pub(super) fn faded([g, k, drive, m0, m1, m2]: Shape, amount: f64) -> Shape {
    [
        g,
        k,
        drive,
        1.0 + (m0 - 1.0) * amount,
        m1 * amount,
        m2 * amount,
    ]
}

/// A second-order filter in the trapezoidal state-variable form ("topology-preserving transform").
/// With no input each step takes `4·g·k·band²` off the sum of its squared states, so for any `g`
/// and `k` above 0 it is stable however they move from one frame to the next, which a direct-form
/// biquad is not.
#[derive(Clone, Copy, Debug)]
pub(super) struct Svf(Lines<6>);

impl Svf {
    pub(super) fn new(shape: Shape) -> Self {
        Svf(Lines::new(shape))
    }

    pub(super) fn aim(&mut self, shape: Shape) {
        self.0.aim(shape);
    }

    /// Whether it passes its input through unchanged, now and for the rest of the tick, whatever it
    /// holds.
    pub(super) fn is_out(&self) -> bool {
        let [.., m0, m1, m2] = self.0.now;
        !self.0.moving() && [m0, m1, m2] == [1.0, 0.0, 0.0]
    }

    /// Whether nothing drives it, now and for the rest of the tick (a bell without gain): it passes
    /// its input through unchanged as soon as it holds nothing.
    pub(super) fn is_idle(&self) -> bool {
        let [_, _, drive, ..] = self.0.now;
        !self.0.moving() && drive == 0.0
    }

    /// The frames of `C` channels through two filters, one after the other; the filters as they are
    /// after them (all channels start from the same ones). `states` holds both numbers of each
    /// channel's state, for each filter.
    ///
    /// The second filter is one frame behind the first, so that the processor works on both at once,
    /// neither waiting for the other: it takes little longer than one filter would.
    pub(super) fn run_two<const C: usize>(
        [a, b]: [&Svf; 2],
        x: &mut [[f64; C]],
        states: &mut [[[f64; C]; 2]; 2],
    ) -> [Shape; 2] {
        let (mut a, mut b) = (Moment::new(a), Moment::new(b));
        let [mut first, mut second] = *states;
        let mut frames = x.iter_mut();
        let Some(mut last) = frames.next() else {
            return [a.shape, b.shape];
        };
        a.advance();
        let mut between = a.step(*last, &mut first);
        for x in frames {
            b.advance();
            *last = b.step(between, &mut second);
            a.advance();
            between = a.step(*x, &mut first);
            last = x;
        }
        b.advance();
        *last = b.step(between, &mut second);
        *states = [first, second];
        [a.shape, b.shape]
    }

    /// Moves it on to `shape`, which [`Svf::run_two`] gave.
    pub(super) fn go_to(&mut self, shape: Shape) {
        self.0.now = shape;
    }

    /// Two channels' frames through one filter; the filter as it is after them.
    pub(super) fn run_pair(mut self, x: &mut [[f64; 2]], states: &mut [[f64; 2]; 2]) -> Svf {
        let [[mut a1, mut a2], [mut b1, mut b2]] = *states;
        let mut shape = self.0.now;
        let mut a = solved(shape);
        for [l, r] in x {
            if self.0.moving() {
                shape = self.0.next();
                a = solved(shape);
            }
            *l = step(*l, shape, a, &mut a1, &mut a2);
            *r = step(*r, shape, a, &mut b1, &mut b2);
        }
        *states = [[a1, a2], [b1, b2]];
        self
    }
}

/// A filter on one frame.
struct Moment {
    shape: Shape,
    inc: Shape,
    solved: [f64; 3],
    moving: bool,
}

impl Moment {
    #[inline]
    fn new(Svf(lines): &Svf) -> Self {
        Moment {
            shape: lines.now,
            inc: lines.inc,
            solved: solved(lines.now),
            moving: lines.moving(),
        }
    }

    #[inline]
    fn advance(&mut self) {
        if self.moving {
            for (now, inc) in self.shape.iter_mut().zip(self.inc) {
                *now += inc;
            }
            self.solved = solved(self.shape);
        }
    }

    /// [`step`] for `C` channels.
    #[inline]
    fn step<const C: usize>(&self, x: [f64; C], [s1, s2]: &mut [[f64; C]; 2]) -> [f64; C] {
        let mut out = x;
        for ((x, s1), s2) in out.iter_mut().zip(s1).zip(s2) {
            *x = step(*x, self.shape, self.solved, s1, s2);
        }
        out
    }
}

#[inline]
fn solved([g, k, ..]: Shape) -> [f64; 3] {
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    [a1, a2, g * a2]
}

#[inline]
fn step(x: f64, [_, _, drive, m0, m1, m2]: Shape, a: [f64; 3], s1: &mut f64, s2: &mut f64) -> f64 {
    let v3 = drive * x - *s2;
    let band = a[0] * *s1 + a[1] * v3;
    let low = *s2 + a[1] * *s1 + a[2] * v3;
    *s1 = 2.0 * band - *s1;
    *s2 = 2.0 * low - *s2;
    m0 * x + m1 * band + m2 * low
}

/// Silences states too small to hear. Called on ticks, so it does not depend on the block size.
pub(super) fn flush_states(states: &mut [[f64; 2]]) {
    for s in states.iter_mut().flatten() {
        *s = flush_wide(*s);
    }
}

/// The coefficient `a` of the one-pole low-pass `y += a · (x − y)` that is 3 dB down at `freq`.
/// Between 0 and 1, so the filter never raises a level.
pub(super) fn one_pole(freq: f64, rate: f64) -> f64 {
    let c = 1.0 - (2.0 * PI * usable(freq, rate) / rate).cos();
    (c * c + 2.0 * c).sqrt() - c
}
