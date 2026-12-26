// SPDX-License-Identifier: GPL-3.0-or-later

//! Values that move without clicks. A parameter glides in steps of [`TICK_FRAMES`]; what an effect
//! computes from it (a gain, a coefficient) moves in a straight line, frame by frame, between the
//! steps. Both follow the voice's own frame count, never the block size.

/// Frames between two parameter updates, counted from the start of the voice.
pub const TICK_FRAMES: usize = 64;

/// One channel's frames of a tick, or the first of them.
pub(super) type Channel = [f32; TICK_FRAMES];

/// How long a parameter takes to reach a new value. Much less, and an equaliser's gain at a low
/// frequency changes within one wave, which overshoots.
const GLIDE_SECONDS: f64 = 0.05;

/// The most the period of a [`Path::Period`] parameter changes per second: a high-pass that drops
/// faster keeps part of the wave it was following, and lets it out as a thump.
const PERIOD_SPEED: f64 = 0.2;

/// [`GLIDE_SECONDS`] in ticks at `rate`.
pub(super) fn glide_ticks(rate: f64) -> u32 {
    (GLIDE_SECONDS * rate / TICK_FRAMES as f64).ceil().max(1.0) as u32
}

/// Below this (-400 dB) a sample is silence: far under anything audible, far over the subnormal
/// numbers some processors handle slowly.
const TINY: f32 = 1e-20;

/// `x`, or 0 when it is under [`TINY`]. Compared as an integer, so a subnormal `x` costs nothing.
#[inline]
pub(super) fn flush(x: f32) -> f32 {
    if x.to_bits() & 0x7fff_ffff < TINY.to_bits() {
        0.0
    } else {
        x
    }
}

/// [`flush`] for the filters' wider state.
#[inline]
pub(super) fn flush_wide(x: f64) -> f64 {
    if x.abs() < f64::from(TINY) { 0.0 } else { x }
}

/// The scale a parameter moves evenly on. All but the first need values above 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Path {
    #[default]
    Even,
    /// Equal ratios take equal time.
    Ratio,
    /// A cut-off frequency: its period moves evenly, and takes longer when it has far to go.
    Period,
}

/// One parameter on its way to its target, one step per tick.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Glide {
    target: f32,
    value: f64,
    /// The value on the scale it moves on, and its step.
    at: f64,
    step: f64,
    left: u32,
    path: Path,
}

impl Glide {
    pub(super) fn new(value: f32, path: Path) -> Self {
        let mut g = Glide {
            target: value,
            path,
            ..Glide::default()
        };
        g.snap();
        g
    }

    fn scaled(&self, v: f64) -> f64 {
        match self.path {
            Path::Even => v,
            Path::Ratio => v.ln(),
            Path::Period => 1.0 / v,
        }
    }

    /// `ticks` is [`glide_ticks`].
    pub(super) fn aim(&mut self, target: f32, ticks: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        let ticks = ticks.max(1);
        let way = self.scaled(f64::from(target)) - self.at;
        self.left = match self.path {
            Path::Even | Path::Ratio => ticks,
            Path::Period => {
                let per_tick = PERIOD_SPEED * GLIDE_SECONDS / f64::from(ticks);
                ticks.max((way.abs() / per_tick).ceil() as u32)
            }
        };
        self.step = way / f64::from(self.left);
    }

    /// Goes to the target at once.
    pub(super) fn snap(&mut self) {
        self.left = 0;
        self.value = f64::from(self.target);
        self.at = self.scaled(self.value);
    }

    /// One step; whether the value moved.
    pub(super) fn tick(&mut self) -> bool {
        match self.left {
            0 => return false,
            1 => self.snap(),
            _ => {
                self.left -= 1;
                self.at += self.step;
                self.value = match self.path {
                    Path::Even => self.at,
                    Path::Ratio => self.at.exp(),
                    Path::Period => 1.0 / self.at,
                };
            }
        }
        true
    }

    pub(super) fn value(&self) -> f64 {
        self.value
    }

    pub(super) fn target(&self) -> f64 {
        f64::from(self.target)
    }
}

/// `N` values each moving in a straight line over one tick. [`Lines::aim`] is called on ticks only,
/// and once more after the last move, which leaves the values exactly on their targets.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lines<const N: usize> {
    pub(super) now: [f64; N],
    pub(super) inc: [f64; N],
    end: [f64; N],
    moving: bool,
}

impl<const N: usize> Lines<N> {
    pub(super) fn new(v: [f64; N]) -> Self {
        Lines {
            now: v,
            inc: [0.0; N],
            end: v,
            moving: false,
        }
    }

    pub(super) fn aim(&mut self, end: [f64; N]) {
        self.now = self.end;
        self.end = end;
        for ((inc, now), end) in self.inc.iter_mut().zip(self.now).zip(end) {
            *inc = (end - now) / TICK_FRAMES as f64;
        }
        self.moving = self.now != end;
    }

    /// The values of the next frame.
    #[inline]
    pub(super) fn next(&mut self) -> [f64; N] {
        if self.moving {
            for (now, inc) in self.now.iter_mut().zip(self.inc) {
                *now += inc;
            }
        }
        self.now
    }

    pub(super) fn moving(&self) -> bool {
        self.moving
    }

    /// Whether the values are `v` and stay so.
    pub(super) fn rests_at(&self, v: [f64; N]) -> bool {
        !self.moving && self.now == v
    }
}

/// The level at which a delay line records: 1, but for a line that begins empty in the middle of a
/// sound. It would record a step there, and play it back as a click when the crossfade that
/// brought it in is long over; so it begins at 0 and rises in a straight line.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rise {
    left: u32,
    frames: u32,
}

impl Rise {
    /// Recording at its full level.
    pub(super) const DONE: Self = Rise { left: 0, frames: 1 };

    pub(super) fn over(frames: u32) -> Self {
        Rise {
            left: frames,
            frames: frames.max(1),
        }
    }

    /// The level of the next frame.
    #[inline]
    pub(super) fn next(&mut self) -> f32 {
        if self.left == 0 {
            return 1.0;
        }
        let level = 1.0 - self.left as f32 / self.frames as f32;
        self.left -= 1;
        level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_ends_exactly_on_its_target() {
        for path in [Path::Even, Path::Ratio, Path::Period] {
            let mut g = Glide::new(100.0, path);
            g.aim(3_000.3, 38);
            let mut last = g.value();
            for _ in 0..38 {
                assert!(g.tick());
                assert!(g.value() > last);
                last = g.value();
            }
            assert_eq!(g.value(), f64::from(3_000.3f32));
            assert!(!g.tick());
        }
    }

    #[test]
    fn values_too_small_to_hear_become_silence() {
        for x in [1e-21f32, -1e-30, 1e-40, -0.0] {
            assert_eq!(flush(x), 0.0);
            assert_eq!(flush_wide(f64::from(x)), 0.0);
        }
        assert_eq!(flush(-1e-10), -1e-10);
    }
}
