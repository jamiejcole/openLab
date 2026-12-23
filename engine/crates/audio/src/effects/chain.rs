// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects in a row on one voice's channels: bypass, faults, and when the tail is over.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::delay::Delay;
use super::dynamics::{Dynamics, Held, LET_GO};
use super::eq::Eq;
use super::filled;
use super::params::{EffectKind, EffectSpec, Params};
use super::reverb::Reverb;
use super::smoothing::{Channel, TICK_FRAMES, glide_ticks};
use crate::mixer::{MAX_SAMPLE_RATE, MAX_VOICE_CHANNELS};

pub const MAX_EFFECTS: usize = 8;

/// The widest voice there is.
pub const MAX_CHANNELS: usize = MAX_VOICE_CHANNELS;

/// The most memory one chain's delay lines may take: 24 channels of [`MAX_EFFECTS`] delays at 96 kHz
/// take 147 MB of it.
pub const MAX_LINE_BYTES: f64 = 256e6;

/// No sample leaves a chain further from 0 than this (+24 dB).
pub const OUTPUT_LIMIT: f32 = 16.0;

/// A tail counts as over this long after the input's end, however loud it still is.
pub const MAX_TAIL_SECONDS: u32 = 60;

/// How long an effect takes to come in or go out.
const SWITCH_SECONDS: f64 = 0.005;

/// -90 dB: what counts as quiet.
const QUIET: f32 = 3.162_277_6e-5;

/// The least time a tail is quiet before it is over: one period of the lowest frequency an effect
/// rings at (20 Hz), so a wave crossing 0 is not taken for the end.
const QUIET_SECONDS: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// 0, or above [`MAX_SAMPLE_RATE`](crate::MAX_SAMPLE_RATE).
    SampleRate,
    /// 0, or above [`MAX_CHANNELS`].
    Channels,
    /// More than [`MAX_EFFECTS`].
    TooManyEffects,
    /// Delay lines over [`MAX_LINE_BYTES`].
    TooMuchMemory,
    OutOfMemory,
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            BuildError::SampleRate => "unusable sample rate",
            BuildError::Channels => "unusable channel count",
            BuildError::TooManyEffects => "too many effects",
            BuildError::TooMuchMemory => "too much memory for the channels and the sample rate",
            BuildError::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for BuildError {}

// Boxing the larger ones would allocate in a way that aborts when there is no memory.
#[allow(clippy::large_enum_variant)]
enum Effect {
    Eq(Eq),
    Compressor(Dynamics),
    Delay(Delay),
    Reverb(Reverb),
}

impl Effect {
    fn new(kind: EffectKind, rate: f64, channels: usize, p: &Params) -> Result<Self, BuildError> {
        Ok(match kind {
            EffectKind::Eq => Effect::Eq(Eq::new(rate, channels, p)?),
            EffectKind::Compressor => Effect::Compressor(Dynamics::new(rate, p)),
            EffectKind::Delay => Effect::Delay(Delay::new(rate, channels, p)?),
            EffectKind::Reverb => Effect::Reverb(Reverb::new(rate, channels, p)?),
        })
    }

    /// Moves to the parameters' present values over the tick that starts now.
    fn aim(&mut self, p: &Params) {
        match self {
            Effect::Eq(e) => e.aim(p),
            Effect::Compressor(e) => e.aim(p),
            Effect::Delay(e) => e.aim(p),
            Effect::Reverb(e) => e.aim(p),
        }
    }

    /// Moves to the parameters' present values at once.
    fn jump(&mut self, p: &Params) {
        // The second call starts where the first one leads to.
        self.aim(p);
        self.aim(p);
        match self {
            Effect::Eq(_) | Effect::Compressor(_) => {}
            Effect::Delay(e) => e.snap(),
            Effect::Reverb(e) => e.snap(),
        }
    }

    /// Forgets all sound; the settings stay. Costs the same however long the delay lines are.
    fn clear(&mut self) {
        match self {
            Effect::Eq(e) => e.clear(),
            Effect::Compressor(e) => e.clear(),
            Effect::Delay(e) => e.clear(),
            Effect::Reverb(e) => e.clear(),
        }
    }

    /// Emptied while the sound goes on: a delay line rises over `frames` ([`super::smoothing::Rise`]).
    fn begin_softly(&mut self, frames: u32) {
        match self {
            Effect::Eq(_) | Effect::Compressor(_) => {}
            Effect::Delay(e) => e.begin_softly(frames),
            Effect::Reverb(e) => e.begin_softly(frames),
        }
    }

    fn tick(&mut self) {
        match self {
            Effect::Eq(e) => e.tick(),
            Effect::Reverb(e) => e.tick(),
            Effect::Compressor(_) | Effect::Delay(_) => {}
        }
    }

    /// The longest it can be silent and still hold sound, in frames.
    fn longest_delay(&self) -> usize {
        match self {
            Effect::Eq(_) | Effect::Compressor(_) => 0,
            Effect::Delay(e) => e.longest(),
            Effect::Reverb(e) => e.longest(),
        }
    }

    fn process(&mut self, block: &mut [Channel], frames: usize) {
        match self {
            Effect::Eq(e) => e.process(block, frames),
            Effect::Compressor(e) => e.process(block, frames),
            Effect::Delay(e) => e.process(block, frames),
            Effect::Reverb(e) => e.process(block, frames),
        }
    }
}

struct Slot {
    params: Params,
    /// Whether the parameters moved on the last tick: the effect is then told once more.
    moved: bool,
    on: bool,
    /// Frames into the crossfade: 0 is the input alone, [`Chain::switch_frames`] the effect alone.
    faded: u32,
    effect: Effect,
}

/// How far each compressor of a chain holds the sound down, for a chain that goes on from it
/// ([`Chain::follow`]), on whichever thread that plays.
#[derive(Clone, Debug)]
pub struct ChainState(Arc<[[AtomicU64; 3]; MAX_EFFECTS]>);

impl ChainState {
    fn new() -> Self {
        let state = ChainState(Arc::default());
        (0..MAX_EFFECTS).for_each(|place| state.store(place, LET_GO));
        state
    }

    fn store(&self, place: usize, held: Held) {
        let cells = self.0.get(place).into_iter().flatten();
        for (cell, x) in cells.zip(held) {
            cell.store(x.to_bits(), Ordering::Relaxed);
        }
    }

    fn load(&self, place: usize) -> Held {
        self.0.get(place).map_or(LET_GO, |cells| {
            cells
                .each_ref()
                .map(|c| f64::from_bits(c.load(Ordering::Relaxed)))
        })
    }
}

/// Up to [`MAX_EFFECTS`] effects, each fed by the one before. Everything but [`Chain::new`] is for the
/// audio thread: no allocation, no locks, a bounded cost.
///
/// What comes out depends only on the input and on the frames the calls fall between, never on how
/// the input is cut into blocks.
pub struct Chain {
    slots: Vec<Slot>,
    channels: usize,
    rate: f64,
    glide_ticks: u32,
    switch_frames: u32,
    /// Frames into the current tick.
    phase: usize,
    /// One tick of each channel, and the same before an effect.
    block: Vec<Channel>,
    before: Vec<Channel>,
    faults: u64,
    ended: bool,
    /// Frames since the input ended, and quiet ones in a row up to now.
    since_end: u64,
    quiet: u64,
    /// The most frames the effects can hold sound back, as of the last tick.
    held: u64,
    state: ChainState,
    /// The chain this one goes on from, and for each effect its place there.
    follows: Option<(ChainState, [Option<u8>; MAX_EFFECTS])>,
    #[cfg(test)]
    panics: bool,
}

#[cfg(test)]
pub(crate) enum Sabotage {
    Panic,
    NotFinite,
}

impl Chain {
    /// The memory the delay lines of such a chain take, in bytes: nearly all of what it takes.
    pub fn line_bytes(rate: u32, channels: usize, kinds: impl Iterator<Item = EffectKind>) -> f64 {
        // Seconds of delay line per channel, a little over what a reverb takes.
        let seconds = kinds.map(|kind| match kind {
            EffectKind::Eq | EffectKind::Compressor => 0.0,
            EffectKind::Delay => 2.0,
            EffectKind::Reverb => 0.7,
        });
        seconds.sum::<f64>() * f64::from(rate) * channels as f64 * size_of::<f32>() as f64
    }

    /// Allocates everything the chain will ever use; call it off the audio thread.
    pub fn new(rate: u32, channels: usize, effects: &[EffectSpec]) -> Result<Self, BuildError> {
        if rate == 0 || rate > MAX_SAMPLE_RATE {
            return Err(BuildError::SampleRate);
        }
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(BuildError::Channels);
        }
        if effects.len() > MAX_EFFECTS {
            return Err(BuildError::TooManyEffects);
        }
        let bytes = Self::line_bytes(rate, channels, effects.iter().map(|e| e.kind));
        let rate = f64::from(rate);
        if bytes > MAX_LINE_BYTES {
            return Err(BuildError::TooMuchMemory);
        }
        let switch_frames = (SWITCH_SECONDS * rate).round().max(1.0) as u32;
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(effects.len())
            .map_err(|_| BuildError::OutOfMemory)?;
        for spec in effects {
            let params = Params::new(spec);
            slots.push(Slot {
                effect: Effect::new(spec.kind, rate, channels, &params)?,
                params,
                moved: false,
                on: spec.on,
                faded: if spec.on { switch_frames } else { 0 },
            });
        }
        let mut chain = Chain {
            slots,
            channels,
            rate,
            glide_ticks: glide_ticks(rate),
            switch_frames,
            phase: 0,
            block: filled(channels, [0.0; TICK_FRAMES])?,
            before: filled(channels, [0.0; TICK_FRAMES])?,
            faults: 0,
            ended: false,
            since_end: 0,
            quiet: 0,
            held: 0,
            state: ChainState::new(),
            follows: None,
            #[cfg(test)]
            panics: false,
        };
        chain.held = chain.longest_delay();
        Ok(chain)
    }

    fn longest_delay(&self) -> u64 {
        let playing = self.slots.iter().filter(|s| s.on || s.faded > 0);
        // One after another, so their delays add up.
        let (count, held) = playing.fold((0, 0), |(n, held), s| {
            (n + 1, held + s.effect.longest_delay() as u64)
        });
        let least = if count == 0 {
            0
        } else {
            (QUIET_SECONDS * self.rate).ceil() as u64
        };
        held.max(least)
    }

    /// Once a tick: an effect that went out, or whose delay got shorter, may just have handed sound to
    /// the ones after it, so the quiet before that no longer counts.
    fn update_held(&mut self) {
        let held = self.longest_delay();
        if held < self.held {
            self.quiet = 0;
        }
        self.held = held;
    }

    /// Moves a parameter (its number is its place in [`EffectKind::params`]) to `value`, held to its
    /// range, over 50 ms from the next tick (a cut-off frequency going low takes up to 250 ms). False when there is no such effect or parameter.
    pub fn set(&mut self, effect: usize, param: usize, value: f32) -> bool {
        let Some(slot) = self.slots.get_mut(effect) else {
            return false;
        };
        slot.params.aim(param, value, self.glide_ticks)
    }

    /// Fades an effect in or out over 5 ms. One that was all the way out comes in empty, on the values
    /// last set. False when there is no such effect.
    pub fn set_on(&mut self, effect: usize, on: bool) -> bool {
        let Some(slot) = self.slots.get_mut(effect) else {
            return false;
        };
        if on && slot.faded == 0 {
            slot.restart();
            slot.effect.begin_softly(self.switch_frames);
        }
        slot.on = on;
        self.held = self.held.max(self.longest_delay());
        true
    }

    /// The chain, still empty, comes in on a sound that is under way: its delay lines record it from
    /// silence up, over 5 ms, so that no echo begins with a step.
    pub fn begin_softly(&mut self) {
        for slot in &mut self.slots {
            slot.effect.begin_softly(self.switch_frames);
        }
    }

    /// How far its compressors hold the sound down, as it plays.
    pub fn state(&self) -> ChainState {
        self.state.clone()
    }

    /// It will take the place of the chain of `state` in the middle of a sound. `places`: where each
    /// of its effects is in that one, if it is. Its compressors go on from the reduction they have
    /// there when it comes in ([`Chain::take_over`]): afresh, they would let the sound through
    /// at full level for as long as their attack. Off the audio thread.
    pub fn follow(&mut self, state: ChainState, places: [Option<u8>; MAX_EFFECTS]) {
        self.follows = Some((state, places));
    }

    /// It comes in now, in place of the chain it follows, if any.
    pub fn take_over(&mut self) {
        let Some((state, places)) = &self.follows else {
            return;
        };
        for (slot, place) in self.slots.iter_mut().zip(places) {
            if let (Effect::Compressor(e), Some(place)) = (&mut slot.effect, place) {
                e.hold(state.load(usize::from(*place)));
            }
        }
    }

    fn tell_state(&self) {
        for (place, slot) in self.slots.iter().enumerate() {
            if let Effect::Compressor(e) = &slot.effect {
                let plays = slot.on || slot.faded > 0;
                self.state
                    .store(place, if plays { e.held() } else { LET_GO });
            }
        }
    }

    /// The input is over: what [`Chain::process`] is given from now on is silence.
    pub fn end_input(&mut self) {
        if !self.ended {
            self.ended = true;
            self.since_end = 0;
            self.quiet = 0;
        }
    }

    /// The input goes on after all ([`Chain::end_input`] taken back): what the effects hold rings on
    /// under it.
    pub fn resume_input(&mut self) {
        self.ended = false;
    }

    /// Frames processed since the input ended (0 while it goes on).
    pub fn tail_frames(&self) -> u64 {
        if self.ended { self.since_end } else { 0 }
    }

    /// Frames to the next tick, at most [`TICK_FRAMES`]. A caller that asks [`Chain::is_quiet`]
    /// only on a tick gets an answer that does not depend on its block size.
    pub fn frames_to_tick(&self) -> usize {
        TICK_FRAMES - self.phase
    }

    /// Whether the tail is over: the input has ended, and since then the output has stayed under
    /// -90 dB for longer than the effects can hold sound back (counted afresh when one goes out or its
    /// delay gets shorter), or [`MAX_TAIL_SECONDS`] have passed
    /// (a tail that still sounds then is the caller's to fade).
    pub fn is_quiet(&self) -> bool {
        self.ended
            && (self.quiet > self.held
                || self.since_end as f64 >= f64::from(MAX_TAIL_SECONDS) * self.rate)
    }

    /// Back to the start of a voice: no sound held, every parameter on its last set value, the input
    /// not ended. The fault count stays.
    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.restart();
            slot.faded = if slot.on { self.switch_frames } else { 0 };
        }
        self.phase = 0;
        self.ended = false;
        self.since_end = 0;
        self.quiet = 0;
        self.held = self.longest_delay();
    }

    /// Samples found not to be finite numbers since the chain was built. One in the input is replaced
    /// by silence before any effect sees it; one from an effect resets that effect, and its input is
    /// heard instead until the tick or the block ends.
    pub fn faults(&self) -> u64 {
        self.faults
    }

    /// Processes `frames` frames in place. Channel `c` is at `planar[c * stride..][..frames]`. Channels
    /// or frames missing from `planar` are left out.
    pub fn process(&mut self, planar: &mut [f32], stride: usize, frames: usize) {
        #[cfg(test)]
        if self.panics {
            panic!("injected effect fault");
        }
        let frames = frames.min(stride);
        let mut done = 0;
        while done < frames {
            if self.phase == 0 {
                self.slots.iter_mut().for_each(Slot::tick);
                self.update_held();
            }
            let n = (TICK_FRAMES - self.phase).min(frames - done);
            // Only the `n` frames in hand are touched: a tick cut into many parts by commands costs
            // little more than a whole one.
            let mut from = planar.chunks(stride);
            for to in &mut self.block {
                let to = to.get_mut(..n).unwrap_or_default();
                let from = from.next().and_then(|c| c.get(done..)).unwrap_or_default();
                let have = from.len().min(to.len());
                let (now, missing) = to.split_at_mut(have);
                now.iter_mut().zip(from).for_each(|(to, x)| *to = *x);
                missing.fill(0.0);
            }
            self.run(n);
            for (from, to) in self.block.iter().zip(planar.chunks_mut(stride)) {
                for (x, to) in from.iter().zip(to.iter_mut().skip(done)).take(n) {
                    *to = *x;
                }
            }
            self.phase = (self.phase + n) % TICK_FRAMES;
            done += n;
        }
        self.tell_state();
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Makes the first effect give samples that are not numbers (it must be an equaliser with a
    /// filter on), or the next [`Chain::process`] panic.
    #[cfg(test)]
    pub(crate) fn sabotage(&mut self, how: Sabotage) {
        match how {
            Sabotage::Panic => self.panics = true,
            Sabotage::NotFinite => {
                if let Some(Effect::Eq(e)) = self.slots.first_mut().map(|s| &mut s.effect) {
                    e.poison();
                }
            }
        }
    }

    /// `n` frames of [`Chain::block`], all within one tick.
    fn run(&mut self, n: usize) {
        self.faults = self.faults.saturating_add(hold(&mut self.block, n));
        for slot in &mut self.slots {
            if !slot.on && slot.faded == 0 {
                continue;
            }
            copy(&mut self.before, &self.block, n);
            slot.effect.process(&mut self.block, n);
            let bad = hold(&mut self.block, n);
            if bad > 0 {
                self.faults = self.faults.saturating_add(bad);
                slot.effect.clear();
                slot.effect.begin_softly(self.switch_frames);
                copy(&mut self.block, &self.before, n);
            }
            slot.crossfade(&mut self.block, &self.before, n, self.switch_frames);
        }
        if self.ended {
            self.since_end = self.since_end.saturating_add(n as u64);
            let last_loud = self
                .block
                .iter()
                .filter_map(|c| c.iter().take(n).rposition(|x| x.abs() >= QUIET))
                .max();
            self.quiet = match last_loud {
                Some(at) => (n - 1 - at) as u64,
                None => self.quiet.saturating_add(n as u64),
            };
        }
    }
}

impl Slot {
    fn tick(&mut self) {
        if !self.on && self.faded == 0 {
            return;
        }
        let moved = self.params.tick();
        if moved || self.moved {
            self.effect.aim(&self.params);
        }
        self.moved = moved;
        self.effect.tick();
    }

    /// Empty, on the values last set.
    fn restart(&mut self) {
        self.params.snap();
        self.moved = false;
        self.effect.jump(&self.params);
        self.effect.clear();
    }

    /// Mixes the effect's input back in while the effect comes in or goes out.
    fn crossfade(&mut self, block: &mut [Channel], before: &[Channel], n: usize, length: u32) {
        let goal = if self.on { length } else { 0 };
        if self.faded == goal {
            return;
        }
        let start = self.faded;
        for (wet, dry) in block.iter_mut().zip(before) {
            self.faded = start;
            for (wet, dry) in wet.iter_mut().zip(dry).take(n) {
                self.faded = if self.on {
                    (self.faded + 1).min(length)
                } else {
                    self.faded.saturating_sub(1)
                };
                *wet = match self.faded {
                    0 => *dry,
                    at if at == length => *wet,
                    at => dry + (*wet - dry) * (at as f32 / length as f32),
                };
            }
        }
    }
}

/// The first `n` frames of each channel.
fn copy(to: &mut [Channel], from: &[Channel], n: usize) {
    for (to, from) in to.iter_mut().zip(from) {
        to.iter_mut().zip(from).take(n).for_each(|(to, x)| *to = *x);
    }
}

/// Of the first `n` frames, holds every sample to ±[`OUTPUT_LIMIT`]; one that is not finite becomes silence and is counted.
fn hold(block: &mut [Channel], n: usize) -> u64 {
    let mut bad = 0;
    for x in block.iter_mut().flat_map(|c| c.iter_mut().take(n)) {
        let ok = x.is_finite();
        bad += u32::from(!ok);
        *x = if ok {
            x.clamp(-OUTPUT_LIMIT, OUTPUT_LIMIT)
        } else {
            0.0
        };
    }
    u64::from(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No setting makes an effect lose control, so the fault is planted in the filter's state.
    #[test]
    fn an_effect_that_goes_wrong_is_reset_and_the_sound_goes_on() {
        let mut eq = EffectSpec::new(EffectKind::Eq);
        let on = EffectKind::Eq.param("high_pass.on").unwrap();
        assert!(eq.set(on, 1.0));
        let mut chain = Chain::new(48_000, 1, &[eq]).unwrap();
        let mut healthy = Chain::new(48_000, 1, &[eq]).unwrap();
        if let Effect::Eq(e) = &mut chain.slots[0].effect {
            e.poison();
        }
        let mut heard = [0.25f32; TICK_FRAMES];
        chain.process(&mut heard, TICK_FRAMES, TICK_FRAMES);
        assert_eq!(chain.faults(), TICK_FRAMES as u64);
        assert_eq!(heard, [0.25; TICK_FRAMES], "its input is heard instead");
        // From there it is as good as new.
        let (mut a, mut b) = ([0.5f32; TICK_FRAMES], [0.5f32; TICK_FRAMES]);
        chain.process(&mut a, TICK_FRAMES, TICK_FRAMES);
        healthy.process(&mut b, TICK_FRAMES, TICK_FRAMES);
        assert_eq!(a, b);
        assert_eq!(chain.faults(), TICK_FRAMES as u64);
    }
}
