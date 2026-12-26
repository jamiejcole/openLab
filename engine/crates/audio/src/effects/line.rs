// SPDX-License-Identifier: GPL-3.0-or-later

//! Delay lines, and read positions that glide along them.

use super::smoothing::TICK_FRAMES;
use super::{BuildError, filled};

/// Several lanes of delay sharing one write position, a frame of all of them side by side: a voice's
/// channels are in the same few cache lines, which counts when many voices wait for memory.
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
    fn read(&self, lane: usize, delay: usize) -> f32 {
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

    /// The frames from `back` frames before the write position on, `n` of them, if they were all
    /// written and lie in one piece.
    #[inline]
    fn piece(&self, back: usize, n: usize) -> Option<&[f32]> {
        if back > self.written {
            return None;
        }
        let from = if self.at >= back {
            self.at - back
        } else {
            self.at + self.frames - back
        };
        (from + n <= self.frames)
            .then(|| self.data.get(from * self.lanes..(from + n) * self.lanes))?
    }

    /// The frames that `C` lanes from `lane` on read next where `tap` is, `tap` moving on by a
    /// frame for each. None of them may be written yet, so there are at most
    /// [`Tap::readable`]. Between two frames it is on the cubic through the four nearest ones
    /// (Catmull-Rom), which keeps the high frequencies a straight line dulls.
    #[inline]
    pub(super) fn read_smooth<const C: usize>(&self, lane: usize, tap: &Tap, to: &mut [[f32; C]]) {
        let n = to.len();
        // From the oldest frame needed to the newest: two before the first one read, one after the last.
        let (oldest, newest) = (tap.whole(1) + 2, tap.whole(n).saturating_sub(n));
        if newest > self.written {
            to.fill([0.0; C]);
            return;
        }
        let near = self.piece(oldest, (oldest + 1).saturating_sub(newest.max(1)));
        if !tap.moving() {
            let near = near.and_then(|near| near.get(2 * self.lanes..));
            for (f, to) in to.iter_mut().enumerate() {
                *to = match near {
                    Some(near) => frame(near, f * self.lanes + lane),
                    None => std::array::from_fn(|c| self.read_ahead(lane + c, oldest - 2, f)),
                };
            }
            return;
        }
        for (f, to) in to.iter_mut().enumerate() {
            let delay = tap.after(f + 1);
            let whole = (delay / PARTS) as usize;
            let t = (delay % PARTS) as f32 / PARTS as f32;
            // Oldest first.
            let [d, c, b, a] = match near {
                Some(near) => {
                    let at = (oldest + f - whole - 2) * self.lanes + lane;
                    [0, 1, 2, 3].map(|k| frame::<C>(near, at + k * self.lanes))
                }
                None => [whole + 2, whole + 1, whole, whole - 1]
                    .map(|delay| std::array::from_fn(|c| self.read_ahead(lane + c, delay, f))),
            };
            if t == 0.0 {
                *to = b;
                continue;
            }
            for ((((to, a), b), c), d) in to.iter_mut().zip(a).zip(b).zip(c).zip(d) {
                let (p, q) = (c - a, 2.0 * a - 5.0 * b + 4.0 * c - d);
                let r = 3.0 * (b - c) + d - a;
                *to = b + 0.5 * t * (p + t * (q + t * r));
            }
        }
    }

    /// What was written to `lane` `delay` frames before the frame `ahead` frames after the next one
    /// to be written.
    fn read_ahead(&self, lane: usize, delay: usize, ahead: usize) -> f32 {
        self.read(lane, delay.saturating_sub(ahead))
    }

    /// Writes the next frames of `lane`, at most as many as the ring has; [`Ring::advance`] then
    /// passes them.
    #[inline]
    pub(super) fn write(&mut self, lane: usize, from: &[f32]) {
        let (first, rest) = from.split_at(from.len().min(self.frames - self.at));
        for (from, at) in [(first, self.at), (rest, 0)] {
            let to = self.data.get_mut(at * self.lanes + lane..);
            let to = to.unwrap_or_default().iter_mut().step_by(self.lanes);
            to.zip(from).for_each(|(to, x)| *to = *x);
        }
    }

    /// Moves the write position on by `n` frames.
    pub(super) fn advance(&mut self, n: usize) {
        self.at += n;
        if self.at >= self.frames {
            self.at -= self.frames;
        }
        self.written = (self.written + n).min(self.frames);
    }
}

/// The `C` samples of `near` from `at` on.
#[inline]
fn frame<const C: usize>(near: &[f32], at: usize) -> [f32; C] {
    let frame = near.get(at..at + C).and_then(|x| x.first_chunk());
    frame.copied().unwrap_or([0.0; C])
}

/// Delay lines written and read many frames at a time. Each has a stretch of memory to itself, so a
/// read waits for the few cache lines it is in, not for those of the other lanes as well.
pub(super) struct Lanes {
    data: Vec<f32>,
    frames: usize,
    at: usize,
    /// As in [`Ring`].
    written: usize,
}

impl Lanes {
    /// Room to read `longest` frames back, and the frame before that one, from any of the last
    /// [`TICK_FRAMES`] written.
    pub(super) fn new(lanes: usize, longest: usize) -> Result<Self, BuildError> {
        let frames = longest + TICK_FRAMES + 1;
        Ok(Lanes {
            data: filled(lanes * frames, 0.0)?,
            frames,
            at: 0,
            written: 0,
        })
    }

    pub(super) fn empty(&mut self) {
        self.at = 0;
        self.written = 0;
    }

    /// Writes the frames that [`Lanes::advance`] then passes, at most [`TICK_FRAMES`]; quickest when
    /// they are `N`.
    #[inline]
    pub(super) fn write<const N: usize>(&mut self, lane: usize, from: &[f32]) {
        let start = lane * self.frames;
        let Some(lane) = self.data.get_mut(start..start + self.frames) else {
            return;
        };
        let (first, rest) = from.split_at(from.len().min(self.frames - self.at));
        copy::<N>(lane.get_mut(self.at..).unwrap_or_default(), first);
        if !rest.is_empty() {
            copy::<N>(lane, rest);
        }
    }

    /// Moves the write position of every lane on by `n` frames, at most [`TICK_FRAMES`].
    #[inline]
    pub(super) fn advance(&mut self, n: usize) {
        self.at += n;
        if self.at >= self.frames {
            self.at -= self.frames;
        }
        self.written = (self.written + n).min(self.frames);
    }

    /// The `n` frames of `lane` from the one `back` frames before the write position on, if they were
    /// all written and lie in one piece.
    #[inline]
    fn piece(&self, lane: usize, back: usize, n: usize) -> Option<&[f32]> {
        if back > self.written {
            return None;
        }
        let from = self.place(back);
        let start = lane * self.frames + from;
        (from + n <= self.frames).then(|| self.data.get(start..start + n))?
    }

    /// The frame `back` frames before the write position, at most [`Lanes::written`] of them.
    #[inline]
    fn place(&self, back: usize) -> usize {
        if self.at >= back {
            self.at - back
        } else {
            self.at + self.frames - back
        }
    }

    /// The frames of `lane` from the one `back` frames before the write position on; quickest when
    /// they are `N`.
    #[inline]
    pub(super) fn read<const N: usize>(&self, lane: usize, back: usize, to: &mut [f32]) {
        match self.piece(lane, back, to.len()) {
            Some(from) => copy::<N>(to, from),
            None => self.read_pieces(lane, back, to),
        }
    }

    fn read_pieces(&self, lane: usize, back: usize, to: &mut [f32]) {
        let (silent, to) = to.split_at_mut(back.saturating_sub(self.written).min(to.len()));
        silent.fill(0.0);
        if to.is_empty() {
            return;
        }
        let from = self.place(back - silent.len());
        let start = lane * self.frames;
        let lane = self.data.get(start..start + self.frames);
        let lane = lane.unwrap_or_default();
        let (first, rest) = to.split_at_mut(to.len().min(self.frames - from));
        copy::<0>(first, lane.get(from..).unwrap_or_default());
        copy::<0>(rest, lane);
    }

    /// Reads where `tap` is, frame by frame, the first of them written `ahead` frames before the write
    /// position (0: about to be). Between two frames it is on the straight line joining them, never
    /// louder than the louder one. `to` has at most `N` frames, and `tap` has the lowest speed.
    #[inline]
    pub(super) fn read_at<const N: usize>(
        &self,
        lane: usize,
        tap: &Tap,
        ahead: usize,
        to: &mut [f32],
    ) {
        let n = to.len();
        if !tap.moving() {
            self.read::<N>(lane, ahead + tap.whole(0), to);
            return;
        }
        // The delay changes by less than a frame per frame, so the frames read follow one another.
        let first = tap.whole(1);
        // One more than the frames asked for, and one for every eight of a delay that gets shorter.
        let span = (n + 1 + first).saturating_sub(tap.whole(n));
        let mut pieces = [[0.0f32; N]; 2];
        let near = match self.piece(lane, ahead + first + 1, span) {
            Some(near) => near,
            None => {
                let near = pieces.as_flattened_mut().get_mut(..span);
                let near = near.unwrap_or_default();
                self.read_pieces(lane, ahead + first + 1, near);
                near
            }
        };
        for (f, to) in to.iter_mut().enumerate() {
            let delay = tap.after(f + 1);
            let i = f + first - (delay / PARTS) as usize;
            if let Some([before, x]) = near.get(i..i + 2) {
                *to = x + (before - x) * ((delay % PARTS) as f32 / PARTS as f32);
            }
        }
    }
}

/// As much of `from` as there is room for. `N` frames are copied without a call.
#[inline]
fn copy<const N: usize>(to: &mut [f32], from: &[f32]) {
    if let (Some(to), Ok(from)) = (to.first_chunk_mut::<N>(), <&[f32; N]>::try_from(from)) {
        *to = *from;
        return;
    }
    to.iter_mut().zip(from).for_each(|(to, x)| *to = *x);
}

/// The steps a [`Tap`] moves in, per frame of delay. A power of two: no position is ever rounded.
const PARTS: u32 = 8;

/// A read position: a whole number of frames at rest, moving to a new one at a steady speed, as the
/// head of a tape echo does (the pitch bends meanwhile, and nothing clicks).
#[derive(Clone, Copy, Debug)]
pub(super) struct Tap {
    /// Both in [`PARTS`] of a frame.
    now: u32,
    target: u32,
    /// Parts gained or lost per frame, below [`PARTS`].
    speed: u32,
}

impl Tap {
    /// `speed` in eighths of a frame per frame, 1 to 7.
    pub(super) fn new(frames: usize, speed: u32) -> Self {
        let now = frames as u32 * PARTS;
        Tap {
            now,
            target: now,
            speed,
        }
    }

    pub(super) fn aim(&mut self, frames: usize) {
        self.target = frames as u32 * PARTS;
    }

    pub(super) fn moving(&self) -> bool {
        self.now != self.target
    }

    /// The delay `n` frames on, in [`PARTS`] of a frame.
    #[inline]
    fn after(&self, n: usize) -> u32 {
        let way = n as u32 * self.speed;
        if self.target > self.now {
            self.now + way.min(self.target - self.now)
        } else {
            self.now - way.min(self.now - self.target)
        }
    }

    /// The whole frames of the delay `n` frames on.
    #[inline]
    fn whole(&self, n: usize) -> usize {
        (self.after(n) / PARTS) as usize
    }

    /// `n` frames pass.
    #[inline]
    pub(super) fn advance(&mut self, n: usize) {
        self.now = self.after(n);
    }

    /// The longest delay it has on the way.
    pub(super) fn longest(&self) -> usize {
        self.now.max(self.target).div_ceil(PARTS) as usize
    }

    /// How many of the next frames [`Ring::read_smooth`] can read before any is written.
    pub(super) fn readable(&self) -> usize {
        // On the way it needs the frame after the one it reads as well.
        self.shortest()
            .saturating_sub(usize::from(self.moving()))
            .max(1)
    }

    /// The whole frames of the shortest delay it has on the way.
    pub(super) fn shortest(&self) -> usize {
        (self.now.min(self.target) / PARTS) as usize
    }
}
