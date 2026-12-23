// SPDX-License-Identifier: GPL-3.0-or-later

//! Delay lines, and read positions that glide along them.

use super::{BuildError, filled};

/// Several lanes of delay sharing one write position.
pub(super) struct Ring {
    data: Vec<f32>,
    lanes: usize,
    frames: usize,
    at: usize,
    /// Frames written since the ring was emptied: older ones read as silence, so emptying it never
    /// has to clear memory on the audio thread.
    written: usize,
}

impl Ring {
    /// Room to read `longest` frames back, and the frame before that one.
    pub(super) fn new(lanes: usize, longest: usize) -> Result<Self, BuildError> {
        let frames = longest + 2;
        Ok(Ring {
            data: filled(lanes * frames, 0.0)?,
            lanes,
            frames,
            at: 0,
            written: 0,
        })
    }

    pub(super) fn empty(&mut self) {
        self.at = 0;
        self.written = 0;
    }

    /// What was written to `lane` `delay` frames ago; 1 is the last frame written.
    #[inline]
    pub(super) fn read(&self, lane: usize, delay: usize) -> f32 {
        if delay > self.written || delay > self.frames {
            return 0.0;
        }
        let frame = if self.at >= delay {
            self.at - delay
        } else {
            self.at + self.frames - delay
        };
        let i = frame * self.lanes + lane;
        self.data.get(i).copied().unwrap_or(0.0)
    }

    /// [`Ring::read`] between two frames, on the straight line joining them (never louder than the
    /// louder one).
    #[inline]
    pub(super) fn read_between(&self, lane: usize, delay: f64) -> f32 {
        let whole = delay as usize;
        let part = (delay - whole as f64) as f32;
        let a = self.read(lane, whole);
        if part == 0.0 {
            return a;
        }
        a + (self.read(lane, whole + 1) - a) * part
    }

    /// [`Ring::read_between`] on the cubic through the four nearest frames (Catmull-Rom), which
    /// keeps the high frequencies a straight line dulls. `delay` is at least 2.
    #[inline]
    pub(super) fn read_smooth(&self, lane: usize, delay: f64) -> f32 {
        let whole = delay as usize;
        let t = (delay - whole as f64) as f32;
        let b = self.read(lane, whole);
        if t == 0.0 {
            return b;
        }
        let a = self.read(lane, whole.saturating_sub(1));
        let c = self.read(lane, whole + 1);
        let d = self.read(lane, whole + 2);
        let (p, q) = (c - a, 2.0 * a - 5.0 * b + 4.0 * c - d);
        let r = 3.0 * (b - c) + d - a;
        b + 0.5 * t * (p + t * (q + t * r))
    }

    /// Writes one frame, a value per lane.
    #[inline]
    pub(super) fn write(&mut self, frame: &[f32]) {
        let start = self.at * self.lanes;
        if let Some(to) = self.data.get_mut(start..start + self.lanes) {
            for (to, x) in to.iter_mut().zip(frame) {
                *to = *x;
            }
        }
        self.at += 1;
        if self.at >= self.frames {
            self.at = 0;
        }
        self.written = (self.written + 1).min(self.frames);
    }
}

/// A read position: a whole number of frames at rest, moving to a new one at a steady speed, as the
/// head of a tape echo does (the pitch bends meanwhile, and nothing clicks).
#[derive(Clone, Copy, Debug)]
pub(super) struct Tap {
    now: f64,
    target: f64,
    /// Frames of delay gained or lost per frame, below 1.
    speed: f64,
}

impl Tap {
    pub(super) fn new(frames: usize, speed: f64) -> Self {
        Tap {
            now: frames as f64,
            target: frames as f64,
            speed,
        }
    }

    pub(super) fn aim(&mut self, frames: usize) {
        self.target = frames as f64;
    }

    pub(super) fn snap(&mut self) {
        self.now = self.target;
    }

    #[inline]
    pub(super) fn next(&mut self) -> f64 {
        if self.now != self.target {
            self.now += (self.target - self.now).clamp(-self.speed, self.speed);
        }
        self.now
    }

    /// The longest delay it has on the way.
    pub(super) fn longest(&self) -> usize {
        self.now.max(self.target).ceil() as usize
    }
}
