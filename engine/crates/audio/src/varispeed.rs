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
/// The rate above which the filter grows no longer. Faster, a filter of all its crossings would
/// grow with the rate, and so would its cost per played frame (at 33 it took eight times the
/// work it takes at 4: enough for one or two voices to make every stream on a slow Mac's disk
/// worker underrun). Above it the filter keeps the same window over fewer crossings: its
/// transition from pass to stop band widens with the rate, and its cutoff comes down to keep
/// the stop band where it was (90 dB down from the played band's top), but never below
/// [`LEAST_CUTOFF`].
const LONGEST_AT: f64 = 4.0;
/// Lowest cutoff, as a share of the played band, at rates far above [`LONGEST_AT`] (from about
/// 15): there the stop band moves up past the band's top instead, so what folds back into the
/// top of the band is less far down. At 33 (48 kHz played) the sound is 2.3 dB down at 12 kHz
/// and 6 dB at 16 kHz, and what folds back to 15 kHz or below is 88 dB down or more (17 kHz:
/// 67 dB). Up to 4 nothing changes; at 8 it is 0.6 dB down at 18 kHz and all of the fold-back
/// is 90 dB down.
const LEAST_CUTOFF: f64 = 2.0 / 3.0;
/// Where the filter's stop band begins, as a share of the played band.
const STOP: f64 = 0.99;
/// Half the width of the filter's transition band, in cycles per frame, times its half length
/// in frames: with all its crossings it is `STOP - CUTOFF` of the played band.
const TRANSITION: f64 = (STOP - CUTOFF) * 0.5 * CROSSINGS as f64 / CUTOFF;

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
    /// The error a read met (the file cut short or unreadable): the frames before it were
    /// given, and silence is given after them, never the file again (a loop would read its
    /// good part on), so the run can be made up to the damage before it fails there.
    failed: Option<MediaError>,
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
        if self.failed.is_some() {
            out.resize(out.len() + want.min(READ_FRAMES) * ch, 0.0);
            return Ok(());
        }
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
        // The loop's cache holds one pass: what is read past the last one's end (its end may still
        // move, and the filters look ahead) is the file's.
        let cached = (self.cache.as_ref())
            .filter(|c| self.start.is_none() && c.complete)
            .and_then(|c| c.samples.get(in_pass..))
            .filter(|c| !c.is_empty());
        if let Some(cached) = cached {
            n = n.min(cached.len() / ch);
            out.extend_from_slice(cached.get(..n * ch).ok_or(MediaError::Worker)?);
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
                let got = match src.pipe.read(buf) {
                    Ok(got) => got,
                    Err(e) => {
                        self.failed = Some(e);
                        0
                    }
                };
                if got < n {
                    // What was read before the damage is kept; the feed fails where it is
                    // played up to.
                    if self.failed.is_none() {
                        self.failed = Some(src.pipe.short_read());
                    }
                    self.cache = None;
                    n = got;
                    out.truncate(before + n * ch);
                }
                for x in out.get_mut(before..).unwrap_or_default() {
                    // One bad sample would stay in the stretcher's state for good.
                    *x = if x.is_finite() {
                        x.clamp(-1e6, 1e6)
                    } else {
                        0.0
                    };
                }
            }
            if self.start.is_none()
                && self.failed.is_none()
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
    /// The input frame the walk's read failed on, once it has: played frames up to it are
    /// made (from silence after it), and the run fails on the first played frame on or past it.
    damage: Option<i64>,
    /// Where played frames lie in what is read, asked only to find the damage's played frame.
    check: Map,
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
                failed: None,
            },
            engine,
            input: Vec::new(),
            first,
            made,
            wanted: as_frame(skip),
            ready: Vec::new(),
            read: 0,
            damage: None,
            check: map,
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
        if let Some(d) = self.damage
            && self.check.at(src.slices, self.pace.table(self.made)) >= d as f64
        {
            return Err(self.walk.failed.clone().unwrap_or(MediaError::Changed));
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
            self.walk.pull(src, &mut self.input, short)?;
            if self.damage.is_none() && self.walk.failed.is_some() {
                self.damage = Some(self.first + as_frame((self.input.len() / ch) as u64));
            }
            return Ok(());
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
        if let Some(d) = self.damage {
            // Only frames before the damage are given; those after it were made from silence.
            let good = (self.made - made..self.made)
                .take_while(|&n| self.check.at(src.slices, self.pace.table(n)) < d as f64)
                .count();
            self.ready.truncate((good * ch).max(self.read));
        }
        if self.ready() > 0 {
            self.wanted = self.made;
        }
        Ok(())
    }
}

/// Frames of input each side of a played one the resampler's filter takes at `rate`: all its
/// crossings up to [`LONGEST_AT`], as many as there then.
fn half(rate: f64) -> usize {
    let full = |rate: f64| (CROSSINGS as f64 * rate.max(1.0) / CUTOFF).ceil() as usize;
    full(rate.min(LONGEST_AT))
}

/// The filter's cutoff at `rate`, as a share of the input's band.
fn cutoff(rate: f64) -> f64 {
    let rate = rate.max(1.0);
    if rate <= LONGEST_AT {
        return CUTOFF / rate;
    }
    let band = STOP - TRANSITION / half(rate) as f64 * 2.0 * rate;
    band.clamp(LEAST_CUTOFF, CUTOFF) / rate
}

/// The resampler's filter for `n` input frames, the first `x` frames from the played one, with
/// cutoff `cut`. When `n` frames hold fewer than all its crossings (above [`LONGEST_AT`]), its
/// window is as long as they are.
fn fill_weights(weights: &mut Vec<f32>, n: usize, x: f64, cut: f64) {
    let lerp = |table: &[f32], t: f64| {
        let k = t as usize;
        let f = (t - k as f64) as f32;
        let a = table.get(k).copied().unwrap_or(0.0);
        let b = table.get(k + 1).copied().unwrap_or(0.0);
        a + (b - a) * f
    };
    let side = n as f64 / 2.0;
    weights.clear();
    if side * cut >= CROSSINGS as f64 {
        let table = kernel();
        weights.extend((0..n).map(|j| {
            let t = (x + j as f64).abs() * cut * PER_CROSSING as f64;
            lerp(table, t) * cut as f32
        }));
    } else {
        let (sinc, window) = (sinc(), window());
        let to_window = (CROSSINGS * PER_CROSSING) as f64 / side;
        weights.extend((0..n).map(|j| {
            let d = (x + j as f64).abs();
            let t = d * cut * PER_CROSSING as f64;
            lerp(sinc, t) * lerp(window, d * to_window) * cut as f32
        }));
    }
}

/// One side of the filter at full band: a sinc under a Kaiser window.
fn kernel() -> &'static [f32] {
    static KERNEL: OnceLock<Vec<f32>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        (0..=CROSSINGS * PER_CROSSING)
            .map(|k| {
                let t = k as f64 / PER_CROSSING as f64;
                (sinc_at(t) * window_at(t / CROSSINGS as f64)) as f32
            })
            .collect()
    })
}

/// The sinc alone, over as many crossings as the kernel, as finely.
fn sinc() -> &'static [f32] {
    static SINC: OnceLock<Vec<f32>> = OnceLock::new();
    SINC.get_or_init(|| {
        (0..=CROSSINGS * PER_CROSSING)
            .map(|k| sinc_at(k as f64 / PER_CROSSING as f64) as f32)
            .collect()
    })
}

/// One side of the Kaiser window alone, from its middle to its edge, as finely as the kernel.
fn window() -> &'static [f32] {
    static WINDOW: OnceLock<Vec<f32>> = OnceLock::new();
    WINDOW.get_or_init(|| {
        let points = CROSSINGS * PER_CROSSING;
        (0..=points)
            .map(|k| window_at(k as f64 / points as f64) as f32)
            .collect()
    })
}

fn sinc_at(t: f64) -> f64 {
    if t == 0.0 {
        1.0
    } else {
        (PI * t).sin() / (PI * t)
    }
}

/// The Kaiser window `r` of the way from its middle to its edge.
fn window_at(r: f64) -> f64 {
    bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(KAISER_BETA)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::decode::{Media, Preloaded, Seeking, open_source};

    const SR: u32 = 48_000;

    /// `frames` played frames of a 0.5 tone at `hz` played at `rate`, pitch following, and the
    /// most filter taps (multiply-adds per channel) one of them took.
    fn resampled(rate: f64, hz: f64, frames: usize) -> (Vec<f32>, usize) {
        let len = (frames as f64 * rate) as u64 + 48_000;
        let tone = (0..len)
            .map(|i| (0.5 * (2.0 * PI * hz * i as f64 / f64::from(SR)).sin()) as f32)
            .collect();
        let pre = Preloaded::from_samples(1, SR, tone);
        let src = open_source(Media::Preloaded(pre), Seeking::Direct).unwrap();
        let mut pipe = Pipeline::new(src, len, SR).unwrap();
        let speed = Speed::new(rate, false);
        let played = (len as f64 / speed.rate()).round() as u64;
        let slices = crate::plan(0..played, &[], &[], 0).unwrap();
        let mut feed = Feed::new(&slices, (0, 0, 0), 0, speed, None, &pipe, SR);
        let budget = Arc::new(Budget::new(0));
        let (mut out, mut taps) = (Vec::new(), 0);
        while out.len() < frames {
            feed.step(&mut Source {
                pipe: &mut pipe,
                slices: &slices,
                step_frames: 1 << 20,
                budget: &budget,
                cache_cap: 0,
            })
            .unwrap();
            let mut buf = vec![0.0; feed.ready()];
            feed.take(&mut buf);
            out.extend(buf);
            if let Engine::Resample { weights, .. } = &feed.engine {
                taps = taps.max(weights.len());
            }
        }
        out.truncate(frames);
        (out, taps)
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// Review M1: the filter's work per played frame stops growing at 4, so at 33 a voice
    /// costs the disk worker no more than at 4; and what it then keeps: a tone heard at 10 kHz
    /// is nearly whole, one above the played band that would fold back to 12 kHz is gone.
    #[test]
    fn the_resampler_does_no_more_work_at_33_than_at_4() {
        let (_, at_4) = resampled(4.0, 440.0, 4_800);
        assert_eq!(at_4, 2 * half(4.0));
        for rate in [8.0, 33.0] {
            let (_, taps) = resampled(rate, 440.0, 4_800);
            assert_eq!(taps, at_4, "{rate}");
        }
        // 300 Hz at 33 is 9.9 kHz.
        let (kept, _) = resampled(33.0, 300.0, 9_600);
        let level = rms(&kept[2_400..]) / (0.5 / 2f64.sqrt());
        assert!(level > 0.8, "{level}");
        // 1100 Hz at 33 is 36.3 kHz, which would fold back to 11.7 kHz.
        let (folded, _) = resampled(33.0, 1_100.0, 9_600);
        let level = rms(&folded[2_400..]) / (0.5 / 2f64.sqrt());
        assert!(level < 1e-4, "{level}");
    }
}
