// SPDX-License-Identifier: GPL-3.0-or-later

//! Playing a slice table at a rate other than 1 (AUD-13), on the disk threads: the table's file
//! frames are read in the order they play, loops unrolled, and made into played frames either
//! by resampling (the pitch follows the rate) or by stretching (the pitch is kept).
//!
//! A [`Feed`] is one unbroken run of the table from one point of it. What it reads is spliced
//! at loop and slice boundaries before it is resampled or stretched, so a loop wraps without a
//! seam, and each pass maps its whole number of file frames onto its whole number of played
//! frames, so loops never drift. A run started at a point gives the same frames as one that
//! came there from earlier, except for its phases when the pitch is kept: whoever joins two
//! runs crossfades them over [`blend_frames`].

use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

use openlab_core::RateLine;
use signalsmith_stretch::Stretch;

use crate::decode::MediaError;
use crate::gain::Fade;
use crate::mixer::{FadeEnvelope, fades_at};
use crate::plan::{Plays, Slice};
use crate::resample::Pipeline;
use crate::speed::{Speed, round_frames};
use crate::stream::{Budget, LoopCache};

/// Most file frames read in one step.
const READ_FRAMES: usize = 4096;
/// Played frames made in one step, at most.
const HOP_FRAMES: usize = 1024;
/// Most multiplications in one step of the resampler, which bounds a step of many channels at a
/// high rate (its filter is as many times longer).
const STEP_WORK: usize = 1 << 21;

/// Zero crossings each side of the resampler's filter, and table points per crossing.
const CROSSINGS: usize = 32;
const PER_CROSSING: usize = 512;
/// The filter's cutoff as a share of the lower of the two Nyquist frequencies.
const CUTOFF: f64 = 0.91;
/// Shape of the filter's Kaiser window: about 90 dB down in the stop band.
const KAISER_BETA: f64 = 9.0;

/// Added to what is stretched (-140 dB): the stretcher treats exact silence specially and, when
/// it plays faster than 2, would hold back the end of the sound before it.
const NOT_SILENT: f32 = 1e-7;

/// Frames over which two runs that meet are crossfaded: 5 ms when the pitch is kept, 0 when no
/// crossfade is needed.
pub(crate) fn blend_frames(speed: Speed, device_rate: u32) -> usize {
    if speed.is_one() || !speed.preserve_pitch() {
        0
    } else {
        usize::try_from(device_rate / 200).unwrap_or(0)
    }
}

/// A place in the table unrolled: entry, plays of it done, played frames into the current play.
pub(crate) type Place = (usize, u32, u64);

/// What a step reads from: the stream's decoder and table, and the memory a run may take.
pub(crate) struct Source<'a> {
    pub(crate) pipe: &'a mut Pipeline,
    pub(crate) slices: &'a [Slice],
    /// Most source frames decoded towards a seek in one step.
    pub(crate) step_frames: u64,
    pub(crate) budget: &'a Arc<Budget>,
    pub(crate) cache_cap: usize,
}

/// The pass after play `play` of entry `entry`; `None` after the table's last.
fn next_pass(slices: &[Slice], entry: usize, play: u32) -> Option<(usize, u32)> {
    let s = slices.get(entry)?;
    let again = match s.plays {
        Plays::Infinite => true,
        Plays::Times(n) => play.saturating_add(1) < n,
    };
    if again {
        return Some((entry, play.saturating_add(1)));
    }
    slices.get(entry + 1).map(|_| (entry + 1, 0))
}

/// The file frames one play of `s` reads, of a file `total` long: never none, so every pass
/// moves on.
fn span(s: &Slice, rate: f64, total: u64) -> (u64, u64) {
    let at = |p: u64| round_frames(p as f64 * rate).min(total);
    let from = at(s.start);
    (from, at(s.start.saturating_add(s.frames)).max(from + 1))
}

/// Where played frames lie in what is read: a run's input frames are counted from the frame its
/// first played frame is on.
#[derive(Clone, Copy, Debug)]
struct Map {
    rate: f64,
    total: u64,
    entry: usize,
    play: u32,
    /// The current pass: its first played frame, its length, the input frame it starts on, the
    /// input frames it takes, and input frames per played frame.
    played: i64,
    frames: u64,
    input: i64,
    takes: u64,
    ratio: f64,
    /// The file frame the current pass starts on.
    from: u64,
}

impl Map {
    /// A run from `place`, and the file frame it starts on.
    fn new(slices: &[Slice], (entry, play, off): Place, rate: f64, total: u64) -> (Self, u64) {
        let mut map = Map {
            rate,
            total,
            entry,
            play,
            played: 0,
            frames: u64::MAX,
            input: 0,
            takes: u64::MAX,
            ratio: rate,
            from: 0,
        };
        let from = map.pass(slices, entry, play);
        let into = ((off as f64 * map.ratio) as u64).min(map.takes);
        map.played = -i64::try_from(off).unwrap_or(i64::MAX);
        map.input = -i64::try_from(into).unwrap_or(i64::MAX);
        (map, from.saturating_add(into))
    }

    /// Takes in pass `play` of `entry`; returns the file frame it starts on.
    fn pass(&mut self, slices: &[Slice], entry: usize, play: u32) -> u64 {
        let Some(s) = slices.get(entry) else { return 0 };
        let (from, to) = span(s, self.rate, self.total);
        (self.entry, self.play, self.from) = (entry, play, from);
        self.frames = s.frames;
        self.takes = to - from;
        // The last pass may have its end moved while it plays, so it keeps to the rate itself.
        self.ratio = match next_pass(slices, entry, play) {
            Some(_) => self.takes as f64 / s.frames.max(1) as f64,
            None => self.rate,
        };
        from
    }

    /// Goes on to the pass that plays frame `n` of the table; returns how far into it that is.
    fn enter(&mut self, slices: &[Slice], n: f64) -> f64 {
        let frames = |m: &Self| i64::try_from(m.frames).unwrap_or(i64::MAX);
        while n >= self.played.saturating_add(frames(self)) as f64 {
            let Some((entry, play)) = next_pass(slices, self.entry, self.play) else {
                break;
            };
            self.played = self.played.saturating_add(frames(self));
            self.input = self
                .input
                .saturating_add(i64::try_from(self.takes).unwrap_or(i64::MAX));
            self.pass(slices, entry, play);
        }
        n - self.played as f64
    }

    /// The input frame that frame `n` of the table is on. Asked in rising order.
    fn at(&mut self, slices: &[Slice], n: f64) -> f64 {
        let into = self.enter(slices, n);
        self.input as f64 + into * self.ratio
    }

    /// The file frame that frame `n` of the table is. Asked in rising order.
    fn file(&mut self, slices: &[Slice], n: f64) -> u64 {
        let into = self.enter(slices, n);
        self.from.saturating_add((into * self.ratio) as u64)
    }
}

/// How fast a run goes along its table as a Fade cue moves its rate, and the cue's built-in
/// fades, which lie on the file and so cannot be the mixer's (it does not know where in the file
/// such a voice is).
#[derive(Debug)]
pub struct Gliding {
    /// From the run's first frame.
    pub line: RateLine,
    pub fade_in: Fade,
    pub fade_out: Fade,
    /// As a voice's, in frames of the table.
    pub envelope: FadeEnvelope,
}

/// Which frame of its table a run plays when.
#[derive(Clone)]
struct Pace {
    device_rate: f64,
    gliding: Option<Arc<Gliding>>,
}

impl Pace {
    /// The table frame played frame `n` is on.
    fn table(&self, n: i64) -> f64 {
        match &self.gliding {
            None => n as f64,
            // Before the run's start (what its filters look back on) at the rate it starts at.
            Some(g) if n < 0 => n as f64 * g.line.rate_at(0.0),
            Some(g) => g.line.plan_at(n as f64 / self.device_rate) * self.device_rate,
        }
    }

    /// File frames to each played one on played frame `n`, of a run at `rate`.
    fn rate(&self, n: i64, rate: f64) -> f64 {
        match &self.gliding {
            None => rate,
            Some(g) => g.line.rate_at(n as f64 / self.device_rate),
        }
    }
}

/// Reads a run's input: the file before its start, then the table's passes in the order they
/// play, then on past the last one (its end may still move), silence where there is no file.
struct Walk {
    rate: f64,
    total: u64,
    channels: usize,
    entry: usize,
    play: u32,
    /// The file frame read next; before the start of the file, negative.
    pos: i64,
    /// Where the run starts, until it is reached.
    start: Option<i64>,
    cache: Option<LoopCache>,
}

impl Walk {
    /// Appends up to `want` frames to `out`; none while the decoder still seeks.
    fn pull(
        &mut self,
        src: &mut Source<'_>,
        out: &mut Vec<f32>,
        want: usize,
    ) -> Result<(), MediaError> {
        let ch = self.channels;
        if self.start.is_some_and(|s| self.pos >= s) {
            self.start = None;
        }
        let pass = src.slices.get(self.entry).map(|s| {
            let (from, to) = span(s, self.rate, self.total);
            (as_frame(from), as_frame(to))
        });
        let next = next_pass(src.slices, self.entry, self.play);
        // Where this stretch of the file ends: the run's start, the end of a pass another
        // follows, or nowhere.
        let until = match (self.start, pass, next) {
            (Some(start), ..) => start,
            (None, Some((_, to)), Some(_)) => to,
            _ => i64::MAX,
        };
        let left = usize::try_from(until.saturating_sub(self.pos)).unwrap_or(0);
        let mut n = want.min(READ_FRAMES).min(left);
        let again = next.is_some_and(|(entry, _)| entry == self.entry);
        if self.cache.as_ref().is_some_and(|c| c.entry != self.entry) {
            self.cache = None;
        }
        let in_pass = match (self.start, pass) {
            (None, Some((from, _))) => {
                usize::try_from(self.pos.saturating_sub(from)).unwrap_or(0) * ch
            }
            _ => 0,
        };
        if self.start.is_none() && self.cache.as_ref().is_some_and(|c| c.complete) {
            let cached = (self.cache.as_ref())
                .and_then(|c| c.samples.get(in_pass..in_pass + n * ch))
                .ok_or(MediaError::Worker)?;
            out.extend_from_slice(cached);
        } else if self.pos < 0 {
            n = n.min(usize::try_from(self.pos.unsigned_abs()).unwrap_or(usize::MAX));
            out.resize(out.len() + n * ch, 0.0);
        } else {
            let at = self.pos.unsigned_abs();
            let held = usize::try_from(self.total.saturating_sub(at)).unwrap_or(usize::MAX);
            let before = out.len();
            if held == 0 {
                out.resize(before + n * ch, 0.0);
            } else {
                n = n.min(held);
                if src.pipe.position() != at {
                    src.pipe.seek(at)?;
                }
                // A long seek goes on over several steps, between the other streams' turns.
                if !src.pipe.prepare(src.step_frames)? {
                    return Ok(());
                }
                out.resize(before + n * ch, 0.0);
                let buf = out.get_mut(before..).ok_or(MediaError::Worker)?;
                if src.pipe.read(buf)? < n {
                    return Err(MediaError::Changed);
                }
                for x in buf {
                    // One bad sample would stay in the stretcher's state for good.
                    *x = if x.is_finite() {
                        x.clamp(-1e6, 1e6)
                    } else {
                        0.0
                    };
                }
            }
            if self.start.is_none()
                && let Some((from, to)) = pass
            {
                let frames = u64::try_from(to - from).unwrap_or(0);
                if in_pass == 0 && again && self.cache.is_none() {
                    self.cache =
                        LoopCache::start(self.entry, frames, ch, src.cache_cap, src.budget);
                }
                let read = out.get(before..).unwrap_or_default();
                if self
                    .cache
                    .as_mut()
                    .is_some_and(|c| !c.record(in_pass, read))
                {
                    self.cache = None;
                }
            }
        }
        self.pos = self.pos.saturating_add(as_frame(n as u64));
        if self.start.is_none()
            && self.pos >= until
            && let Some((entry, play)) = next
            && let Some(s) = src.slices.get(entry)
        {
            (self.entry, self.play) = (entry, play);
            self.pos = as_frame(span(s, self.rate, self.total).0);
        }
        Ok(())
    }
}

fn as_frame(x: u64) -> i64 {
    i64::try_from(x).unwrap_or(i64::MAX)
}

enum Engine {
    /// `half`: frames of input either side of a played frame. `weights`: scratch.
    Resample { half: usize, weights: Vec<f32> },
    /// `before`: frames of input up to the centre of what the stretcher works on, `after`: played
    /// frames from there to its output.
    Stretch {
        stretch: Box<Stretch>,
        before: i64,
        after: i64,
        /// Input frames before the run's start it is given first: what follows the start, turned
        /// round, so the sound is there at once and nothing cut off by the start bleeds in.
        /// `None` once given.
        lead: Option<usize>,
    },
}

/// One unbroken run of a table at a speed (see the module).
pub(crate) struct Feed {
    channels: usize,
    pace: Pace,
    map: Map,
    /// While the rate glides: where what is made lies in the file, for the built-in fades.
    heard: Map,
    walk: Walk,
    engine: Engine,
    /// Input read and not used up, interleaved, its first frame being input frame `first`.
    input: Vec<f32>,
    first: i64,
    /// The next played frame to be made, counted from the run's start (negative while the
    /// stretcher warms up), and the one the next read gives.
    made: i64,
    wanted: i64,
    /// Played frames made and not yet read: the last of them is `made - 1`.
    ready: Vec<f32>,
    read: usize,
}

impl Feed {
    /// A run of `slices` from `place`, whose first `skip` played frames are not given: it goes
    /// on where another run from the same place has got to.
    pub(crate) fn new(
        slices: &[Slice],
        place: Place,
        skip: u64,
        speed: Speed,
        gliding: Option<&Arc<Gliding>>,
        pipe: &Pipeline,
        device_rate: u32,
    ) -> Self {
        let channels = pipe.channels().max(1);
        let (map, from) = Map::new(slices, place, speed.rate(), pipe.total());
        let pace = Pace {
            device_rate: f64::from(device_rate),
            gliding: gliding.cloned(),
        };
        let (engine, first, made) = if speed.preserve_pitch() {
            let stretch = Box::new(Stretch::preset_default(
                u32::try_from(channels).unwrap_or(1),
                device_rate,
            ));
            let before = as_frame(stretch.input_latency() as u64);
            let after = as_frame(stretch.output_latency() as u64);
            // A block and a quarter is all it looks back on.
            let lead = usize::try_from((before + after) * 5 / 4 + 2).ok();
            let engine = Engine::Stretch {
                stretch,
                before,
                after,
                lead,
            };
            // Every frame given has the whole overlap of the stretcher's windows behind it.
            (engine, 0, -2 * after)
        } else {
            let fastest = gliding.map_or(speed.rate(), |g| g.line.fastest());
            let half = half(fastest);
            let weights = Vec::with_capacity(2 * half);
            let engine = Engine::Resample { half, weights };
            (engine, -as_frame(half as u64), 0)
        };
        let from = as_frame(from);
        Feed {
            channels,
            pace,
            map,
            heard: map,
            walk: Walk {
                rate: speed.rate(),
                total: pipe.total(),
                channels,
                entry: place.0,
                play: place.1,
                pos: from.saturating_add(first),
                start: Some(from),
                cache: None,
            },
            engine,
            input: Vec::new(),
            first,
            made,
            wanted: as_frame(skip),
            ready: Vec::new(),
            read: 0,
        }
    }

    /// Bytes held for a loop's input.
    pub(crate) fn cache_bytes(&self) -> usize {
        self.walk.cache.as_ref().map_or(0, LoopCache::bytes)
    }

    /// Played frames that can be read now.
    pub(crate) fn ready(&self) -> usize {
        (self.ready.len() - self.read) / self.channels
    }

    /// Copies ready frames into `out` (whole frames); returns how many.
    pub(crate) fn take(&mut self, out: &mut [f32]) -> usize {
        let n = out.len().min(self.ready.len() - self.read);
        let to = self.read + n;
        if let (Some(a), Some(b)) = (out.get_mut(..n), self.ready.get(self.read..to)) {
            a.copy_from_slice(b);
        }
        self.read = to;
        n / self.channels
    }

    /// The input frame the stretcher works on up to when it makes played frame `n`.
    fn reach(
        (map, pace): (&mut Map, &Pace),
        slices: &[Slice],
        n: i64,
        before: i64,
        after: i64,
    ) -> i64 {
        let centre = n.saturating_add(after);
        let at = if centre < 0 {
            centre as f64 * pace.rate(0, map.rate).min(1.0)
        } else {
            map.at(slices, pace.table(centre))
        };
        (at.floor() as i64).saturating_add(before)
    }

    /// The cue's built-in fades on the frames just made, the first of them played frame `first`,
    /// while the rate glides.
    fn fade(&mut self, slices: &[Slice], first: i64) {
        let Some(g) = &self.pace.gliding else { return };
        if g.fade_in.frames == 0 && g.fade_out.frames == 0 {
            return;
        }
        let (Some(top), Some(last)) = (slices.first(), slices.last()) else {
            return;
        };
        let end = Some(last.start.saturating_add(last.frames));
        let fades = (g.fade_in, g.fade_out, &g.envelope);
        for (n, out) in (first..).zip(self.ready.chunks_exact_mut(self.channels)) {
            if n < 0 {
                continue;
            }
            let file = self.heard.file(slices, self.pace.table(n));
            let gain = fades_at(fades, file, top.start, end);
            for x in out {
                *x *= gain;
            }
        }
    }

    /// One bounded step towards more ready frames: reads some input, or makes a hop from it.
    pub(crate) fn step(&mut self, src: &mut Source<'_>) -> Result<(), MediaError> {
        if self.ready() > 0 {
            return Ok(());
        }
        let ch = self.channels;
        let held = as_frame((self.input.len() / ch) as u64);
        let hop = match &self.engine {
            Engine::Resample { half, .. } => {
                (STEP_WORK / (2 * half * ch).max(1)).clamp(32, HOP_FRAMES)
            }
            Engine::Stretch { .. } => HOP_FRAMES,
        };
        let end = self.made + as_frame(hop as u64);
        // One past the last input frame the hop needs.
        let mut ahead = self.map;
        let need = match &self.engine {
            Engine::Resample { half, .. } => {
                ahead.at(src.slices, self.pace.table(end - 1)).floor() as i64
                    + as_frame(*half as u64)
                    + 1
            }
            Engine::Stretch {
                before,
                after,
                lead,
                ..
            } => {
                let n = if lead.is_none() { end } else { self.made };
                Self::reach((&mut ahead, &self.pace), src.slices, n, *before, *after)
            }
        };
        let least = match &self.engine {
            Engine::Stretch { lead: Some(l), .. } => as_frame(*l as u64) + 1,
            _ => 0,
        };
        let short = need.max(least) - self.first - held;
        if let Ok(short) = usize::try_from(short)
            && short > 0
        {
            return self.walk.pull(src, &mut self.input, short);
        }
        self.ready.clear();
        self.read = 0;
        self.ready.resize(hop * ch, 0.0);
        match &mut self.engine {
            Engine::Resample { half, weights } => {
                let half_i = as_frame(*half as u64);
                for (n, out) in (self.made..end).zip(self.ready.chunks_exact_mut(ch)) {
                    let at = self.map.at(src.slices, self.pace.table(n));
                    let rate = self.pace.rate(n, self.map.rate);
                    let side = self::half(rate).min(*half);
                    let from = at.floor() as i64 - as_frame(side as u64) + 1;
                    fill_weights(weights, 2 * side, from as f64 - at, cutoff(rate));
                    let from = usize::try_from(from - self.first).unwrap_or(0) * ch;
                    let frames = self.input.get(from..).unwrap_or_default();
                    for (x, w) in frames.chunks_exact(ch).zip(weights.iter()) {
                        for (o, x) in out.iter_mut().zip(x) {
                            *o += x * w;
                        }
                    }
                }
                let mut next = self.map;
                let keep = next.at(src.slices, self.pace.table(end)).floor() as i64 - half_i;
                let drop = usize::try_from(keep - self.first).unwrap_or(0) * ch;
                let drop = drop.min(self.input.len());
                self.input.drain(..drop);
                self.first += as_frame((drop / ch) as u64);
                self.made = end;
            }
            Engine::Stretch { stretch, lead, .. } => {
                let used = usize::try_from(need - self.first).unwrap_or(0) * ch;
                let used = used.min(self.input.len());
                let input = self.input.get_mut(..used).unwrap_or_default();
                for x in &mut *input {
                    *x += NOT_SILENT;
                }
                if let Some(lead) = lead.take() {
                    let mut sought = Vec::with_capacity(lead * ch + used);
                    let turned = self.input.get(ch..(lead + 1) * ch).unwrap_or_default();
                    sought.extend(turned.chunks_exact(ch).rev().flatten());
                    sought.extend(self.input.iter().take(used));
                    stretch.seek(&sought, self.pace.rate(0, self.map.rate).min(1.0));
                    self.ready.clear();
                } else {
                    stretch.process(input, &mut self.ready);
                    self.map = ahead;
                    self.made = end;
                }
                self.input.drain(..used);
                self.first = need;
            }
        }
        let made = as_frame(self.ready() as u64);
        self.fade(src.slices, self.made - made);
        // Not given: what comes before the run's first wanted frame.
        let early = (self.wanted - (self.made - made)).clamp(0, made);
        self.read = usize::try_from(early).unwrap_or(0) * ch;
        if self.ready() > 0 {
            self.wanted = self.made;
        }
        Ok(())
    }
}

/// Frames of input each side of a played one the resampler's filter takes at `rate`.
fn half(rate: f64) -> usize {
    (CROSSINGS as f64 / cutoff(rate)).ceil() as usize
}

fn cutoff(rate: f64) -> f64 {
    CUTOFF / rate.max(1.0)
}

/// The resampler's filter for `n` input frames, the first `x` frames from the played one.
fn fill_weights(weights: &mut Vec<f32>, n: usize, x: f64, cut: f64) {
    let table = kernel();
    weights.clear();
    weights.extend((0..n).map(|j| {
        let t = (x + j as f64).abs() * cut * PER_CROSSING as f64;
        let k = t as usize;
        let f = (t - k as f64) as f32;
        let a = table.get(k).copied().unwrap_or(0.0);
        let b = table.get(k + 1).copied().unwrap_or(0.0);
        (a + (b - a) * f) * cut as f32
    }));
}

/// One side of the filter at full band: a sinc under a Kaiser window.
fn kernel() -> &'static [f32] {
    static KERNEL: OnceLock<Vec<f32>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        let edge = bessel_i0(KAISER_BETA);
        (0..=CROSSINGS * PER_CROSSING)
            .map(|k| {
                let t = k as f64 / PER_CROSSING as f64;
                let r = t / CROSSINGS as f64;
                let window = bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / edge;
                let sinc = if k == 0 {
                    1.0
                } else {
                    (PI * t).sin() / (PI * t)
                };
                (sinc * window) as f32
            })
            .collect()
    })
}

/// The modified Bessel function of the first kind, order 0, by its series.
fn bessel_i0(x: f64) -> f64 {
    let q = x * x / 4.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..40 {
        term *= q / f64::from(k * k);
        sum += term;
    }
    sum
}
