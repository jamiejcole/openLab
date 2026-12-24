// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects on a voice (and, by the same crossfades and faults, on an output: `outputs.rs`): the chain it plays through before its levels, what the control thread sends
//! to it, and what the mixer tells about it. The effects themselves are in [`crate::effects`].
//!
//! The control thread builds a chain ([`VoiceEffects::new`]), has it admitted by the mixer it is for
//! ([`MixerController::admit_effects`], which holds the budget), and hands it over with a
//! [`VoiceStart`] or an [`EffectCommand::Replace`]. The box comes back on the return queue, and
//! freeing it there gives its share of the budget back.
//!
//! [`MixerController::admit_effects`]: crate::MixerController::admit_effects
//! [`VoiceStart`]: crate::VoiceStart

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::effects::{
    BuildError, Chain, ChainState, EffectKind, EffectSpec, MAX_EFFECTS, MAX_TAIL_SECONDS,
};
use crate::gain::{Curve, Fade, Param, Shapes};
use crate::guests::GUEST_EFFECTS_BUDGET;

use super::commands::Outbox;
use super::{OutputPlace, SampleTime, Shared, VoiceId};

/// The processor time one mixer's effects may take together, in millionths of one core: 30 %. A
/// block then still has room for the voices themselves and for a burst of new effects while the
/// tails they push out fade (`tests/cpu_budget.rs` measures both). At 48 kHz it is, on stereo
/// voices, 48 reverbs, or 21 chains of an equaliser, a compressor and a reverb. A mixer whose device
/// asks for blocks of less than 48 frames has less ([`MixerController::effects_budget`]).
///
/// [`MixerController::effects_budget`]: crate::MixerController::effects_budget
pub const EFFECTS_BUDGET: u64 = 300_000;

/// Slots of the voice pool kept free of tails, so that a new voice seldom has to cut one short:
/// this many, or a quarter of a small pool.
const FREE_SLOTS: usize = 8;

/// A tail still sounding this long before [`MAX_TAIL_SECONDS`] is faded out, over half of it.
const TAIL_FADE_SECONDS: u64 = 1;

/// Nanoseconds of one core per frame, everything moving, on the 2.1 GHz Xeon it was measured on:
/// what an effect costs whatever the width, and for each channel.
fn frame_cost(kind: EffectKind, channels: u64) -> u64 {
    match kind {
        EffectKind::Eq => 55 * channels,
        EffectKind::Compressor => 45 + 6 * channels,
        // Many of them together wait on memory: more than one alone shows.
        EffectKind::Delay => 20 + 14 * channels,
        // One network for each pair of channels.
        EffectKind::Reverb => 130 * channels.div_ceil(2),
    }
}

/// The shortest blocks that have the whole budget, in frames. In shorter ones the voices that
/// start together, their effects out of the processor's caches, take too much of their first block:
/// blocks of 32 frames have two thirds of it, blocks of 16 one third.
const WHOLE_BUDGET_BLOCK: u64 = 48;

/// [`EFFECTS_BUDGET`], or the guests' own, at a block size.
fn budget(guest: bool, block: u64) -> u64 {
    let whole = if guest {
        GUEST_EFFECTS_BUDGET
    } else {
        EFFECTS_BUDGET
    };
    whole * block.min(WHOLE_BUDGET_BLOCK) / WHOLE_BUDGET_BLOCK
}

/// Frames of a callback before there was one.
const USUAL_BLOCK: u64 = 512;

/// An effect chain for one voice, built and not yet admitted to a mixer. Building it allocates (delay
/// lines of seconds): not on a thread that has to answer soon.
pub struct VoiceEffects {
    chain: Chain,
    rate: u32,
    cost: u64,
}

impl VoiceEffects {
    /// `rate` is the rate of the mixer it will play in, `channels` those of the voice.
    pub fn new(rate: u32, channels: u16, effects: &[EffectSpec]) -> Result<Self, BuildError> {
        let chain = Chain::new(rate, usize::from(channels), effects)?;
        // Bypassed effects count: they can be switched on at any time.
        let each = effects
            .iter()
            .map(|e| frame_cost(e.kind, u64::from(channels)));
        let per_frame: u64 = each.sum();
        Ok(VoiceEffects {
            chain,
            rate,
            cost: (per_frame * u64::from(rate)).div_ceil(1000),
        })
    }

    /// What it takes of [`EFFECTS_BUDGET`].
    pub fn cost(&self) -> u64 {
        self.cost
    }

    /// It goes on from the chain of `state` ([`Chain::follow`]).
    pub fn follow(&mut self, state: ChainState, places: [Option<u8>; MAX_EFFECTS]) {
        self.chain.follow(state, places);
    }
}

/// Why a mixer does not take a chain. The voice can play without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectsRefused {
    /// It would go over the budget ([`EFFECTS_BUDGET`], less in short blocks): it costs `cost`, and `free` is left (tails that would
    /// make way for it counted as free).
    Budget { cost: u64, free: u64 },
    /// Built for another sample rate than the mixer's.
    SampleRate,
}

impl fmt::Display for EffectsRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EffectsRefused::Budget { .. } => "too many effects are playing at once",
            EffectsRefused::SampleRate => "the effects were built for another sample rate",
        })
    }
}

impl std::error::Error for EffectsRefused {}

/// A chain with its share of one mixer's budget, held until this is dropped. Only that mixer plays
/// it.
pub struct AdmittedEffects {
    chain: Chain,
    rate: u32,
    cost: u64,
    /// Its share is of the guests' budget.
    guest: bool,
    shared: Arc<Shared>,
}

impl AdmittedEffects {
    pub(crate) fn admit(
        effects: VoiceEffects,
        guest: bool,
        replaces: u64,
        rate: u32,
        shared: &Arc<Shared>,
    ) -> Result<Box<Self>, EffectsRefused> {
        if effects.rate != rate {
            return Err(EffectsRefused::SampleRate);
        }
        let load = &shared.effects;
        let part = load.part(guest);
        let VoiceEffects { chain, cost, .. } = effects;
        // Only the control thread adds to `held`. A tail counted here and over by the time the
        // chain arrives leaves more room, not less.
        let making_way = part
            .ringing
            .load(Ordering::Acquire)
            .saturating_add(replaces);
        let playing = load.held(guest).saturating_sub(making_way);
        let free = load.budget(guest).saturating_sub(playing);
        if cost > free {
            return Err(EffectsRefused::Budget { cost, free });
        }
        part.held.fetch_add(cost, Ordering::AcqRel);
        Ok(Box::new(AdmittedEffects {
            chain,
            rate,
            cost,
            guest,
            shared: Arc::clone(shared),
        }))
    }

    /// What it takes of [`EFFECTS_BUDGET`].
    pub fn cost(&self) -> u64 {
        self.cost
    }

    /// See [`Chain::state`].
    pub fn state(&self) -> ChainState {
        self.chain.state()
    }

    /// Whether a voice of `channels` channels in the mixer of `shared` can play through it.
    fn fits(&self, channels: usize, shared: &Arc<Shared>) -> bool {
        self.chain.channels() == channels && Arc::ptr_eq(&self.shared, shared)
    }
}

impl Drop for AdmittedEffects {
    fn drop(&mut self) {
        (self.shared.effects.part(self.guest))
            .held
            .fetch_sub(self.cost, Ordering::AcqRel);
    }
}

impl fmt::Debug for AdmittedEffects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmittedEffects")
            .field("cost", &self.cost)
            .finish_non_exhaustive()
    }
}

/// One value of an [`EffectCommand::Set`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectParam {
    /// The effect's place in the chain.
    pub effect: u8,
    /// The parameter's place in [`EffectKind::params`].
    pub param: u8,
    pub value: f32,
}

/// What the control thread sends to a voice's effects ([`MixerController::send_effects`]), dated and
/// ordered with every other command. Ignored for a voice that is not in the mixer.
///
/// [`MixerController::send_effects`]: crate::MixerController::send_effects
#[derive(Debug)]
pub enum EffectCommand {
    /// Stops the voice and lets its effects ring: its sound fades out over `fade` (the de-zipper
    /// when 0) *before* the effects, and the voice is over there, [`Event::VoiceFinished`] with
    /// [`FinishReason::Stopped`]. What the effects still hold rings on at the voice's levels, as
    /// after the sound's own end, until it is quiet: [`EffectEvent::TailEnded`]. A paused voice is
    /// over at once and its echoes ring on. A voice without effects stops as by
    /// [`CommandKind::StopVoice`].
    ///
    /// `StopVoice` is the hard stop: its fade is on what is heard, and nothing rings after it. It
    /// also ends a voice that is only ringing.
    ///
    /// [`Event::VoiceFinished`]: crate::Event::VoiceFinished
    /// [`FinishReason::Stopped`]: crate::FinishReason::Stopped
    /// [`CommandKind::StopVoice`]: crate::CommandKind::StopVoice
    Release { voice: VoiceId, fade: Fade },
    /// The voice plays through these effects from now on (none: dry), crossfading over the
    /// de-zipper from what it played through. The new chain starts empty, so what the old one
    /// held fades with it; its compressors go on from the ones it follows
    /// ([`VoiceEffects::follow`]). A voice that waits for its effects
    /// ([`VoiceStart::effects_within`]) comes in with these, or dry, over the same time. One that comes during such a crossfade waits for its end (the latest
    /// wins). A voice that is only ringing keeps its effects, but lets `None` take them out.
    Replace {
        voice: VoiceId,
        effects: Option<Box<AdmittedEffects>>,
    },
    /// Moves parameters together. Each takes 50 ms to its new value from the voice's next tick (64
    /// frames), so values sent every 50 ms or sooner join up into one movement: how a Fade cue
    /// moves them. On the voice's start sample they hold from its first frame. An effect or
    /// parameter that is not there is passed over.
    Set {
        voice: VoiceId,
        values: Box<[EffectParam]>,
    },
    /// Takes one effect in or out of the chain (bypass) over 5 ms; it keeps its place and cost.
    SetOn {
        voice: VoiceId,
        effect: u8,
        on: bool,
    },
}

impl EffectCommand {
    pub fn voice(&self) -> VoiceId {
        match self {
            EffectCommand::Release { voice, .. }
            | EffectCommand::Replace { voice, .. }
            | EffectCommand::Set { voice, .. }
            | EffectCommand::SetOn { voice, .. } => *voice,
        }
    }
}

/// What the mixer tells about effects ([`MixerController::poll_effect_event`]).
///
/// [`MixerController::poll_effect_event`]: crate::MixerController::poll_effect_event
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectEvent {
    /// A voice that was finished and ringing is silent from `at` on, and gone: its effects went
    /// quiet, a hard stop ended them, or a new voice needed the room.
    TailEnded { voice: VoiceId, at: SampleTime },
    /// The voice's effects panicked, gave a sample that is not a number, or were not made for it
    /// (other channels, another mixer). They are taken out for good and the voice plays on dry.
    Faulted { voice: VoiceId, at: SampleTime },
    /// The same of the effects of an output: what plays through it goes on without.
    OutputFaulted { output: OutputPlace, at: SampleTime },
}

/// What one part of a mixer's effects cost: the guests', or everybody else's.
#[derive(Debug, Default)]
struct Costs {
    /// The cost of every admitted chain not yet freed.
    held: AtomicU64,
    /// The part of it that is on voices that only ring.
    ringing: AtomicU64,
}

/// What the effects of a mixer cost, for the control thread's gate, and which voices only ring.
#[derive(Debug, Default)]
pub(crate) struct EffectLoad {
    others: Costs,
    guests: Costs,
    /// Pool slots before the guests'.
    show_voices: usize,
    /// The frames of the last two callbacks, the latest in the low half.
    calls: AtomicU64,
    /// Bit `k`: effects on outputs of patch `k` sound.
    outputs: AtomicU64,
    /// Per pool slot: whether its voice only rings, and which one that is.
    slots: Box<[(AtomicBool, AtomicU64)]>,
}

impl EffectLoad {
    /// For a pool of `voices`, those from `show_voices` on the guests'.
    pub(super) fn new(voices: usize, show_voices: usize) -> Self {
        EffectLoad {
            show_voices,
            slots: (0..voices).map(|_| Default::default()).collect(),
            ..Self::default()
        }
    }

    fn part(&self, guest: bool) -> &Costs {
        if guest { &self.guests } else { &self.others }
    }

    /// A callback of `frames` frames begins (on the audio thread).
    pub(super) fn called(&self, frames: usize) {
        let before = self.calls.load(Ordering::Relaxed) << 32;
        let frames = u64::from(u32::try_from(frames).unwrap_or(u32::MAX));
        self.calls.store(before | frames, Ordering::Relaxed);
    }

    /// The stream was opened again, with blocks of `frames` from here on.
    pub(crate) fn expect(&self, frames: u32) {
        let frames = u64::from(frames);
        self.calls.store(frames << 32 | frames, Ordering::Relaxed);
    }

    pub(super) fn note_outputs(&self, sounding: u64) {
        self.outputs.store(sounding, Ordering::Release);
    }

    pub(crate) fn sounding_patches(&self) -> u64 {
        self.outputs.load(Ordering::Acquire)
    }

    /// The stream's block size: the longer of the last two callbacks, as a host's buffer may be
    /// rendered in a long and a short part.
    ///
    /// Always the present one, so a device opened again with another block size changes the budget.
    fn block(&self) -> u64 {
        let calls = self.calls.load(Ordering::Relaxed);
        match (calls >> 32).max(calls & u64::from(u32::MAX)) {
            0 => USUAL_BLOCK,
            frames => frames,
        }
    }

    /// What effects may cost at the stream's present block size, whoever else has some.
    pub(super) fn whole(&self) -> u64 {
        budget(false, self.block())
    }

    /// What the guests' effects, or the others', may cost at the stream's present block size: the
    /// guests' no more than the others leave free.
    pub(crate) fn budget(&self, guest: bool) -> u64 {
        let block = self.block();
        if !guest {
            return budget(false, block);
        }
        budget(true, block).min(budget(false, block).saturating_sub(self.playing(false)))
    }

    /// What is held for voices that do more than ring.
    pub(crate) fn playing(&self, guest: bool) -> u64 {
        let part = self.part(guest);
        let ringing = part.ringing.load(Ordering::Acquire);
        self.held(guest).saturating_sub(ringing)
    }

    pub(super) fn ring(&self, slot: usize, voice: VoiceId, cost: u64) {
        let part = self.part(slot >= self.show_voices);
        part.ringing.fetch_add(cost, Ordering::AcqRel);
        if let Some((on, id)) = self.slots.get(slot) {
            id.store(voice.0, Ordering::Relaxed);
            on.store(true, Ordering::Release);
        }
    }

    pub(super) fn quiet(&self, slot: usize, cost: u64) {
        let part = self.part(slot >= self.show_voices);
        part.ringing.fetch_sub(cost, Ordering::AcqRel);
        if let Some((on, _)) = self.slots.get(slot) {
            on.store(false, Ordering::Release);
        }
    }

    pub(crate) fn held(&self, guest: bool) -> u64 {
        self.part(guest).held.load(Ordering::Acquire)
    }

    pub(crate) fn ringing(&self) -> impl Iterator<Item = VoiceId> + '_ {
        // A slot changing hands meanwhile gives the id of the voice about to ring there.
        self.slots
            .iter()
            .filter(|(on, _)| on.load(Ordering::Acquire))
            .map(|(_, id)| VoiceId(id.load(Ordering::Relaxed)))
    }
}

/// Slots a pool of `voices` keeps free of tails.
pub(super) fn free_slots(voices: usize) -> usize {
    FREE_SLOTS.min(voices / 4)
}

/// A voice's planar sound (`stride` frames per channel) and what is needed to run effects on it.
pub(super) struct Sound<'a> {
    pub(super) planar: &'a mut [f32],
    pub(super) stride: usize,
    pub(super) channels: usize,
    /// Room for a second copy of `planar`.
    pub(super) twin: &'a mut [f32],
    pub(super) gain: &'a mut [f32],
    pub(super) shapes: &'a mut Shapes,
}

/// A chain in a voice.
struct Insert {
    fx: Box<AdmittedEffects>,
    /// 1.0, but for a tail that has to end while it still sounds.
    level: Param,
    /// `level` is on its way to silence.
    ending: bool,
    /// The chain's fault count when it came in.
    faults: u64,
    /// It is on an output, not on a voice.
    open: Option<Open>,
}

/// A chain on an output has no voice to say when its sound begins and ends: it goes by the input.
/// Everything is judged on the chain's own ticks and on the first sample that is not 0, so no
/// block size moves it.
#[derive(Clone, Copy)]
struct Open {
    /// It is empty and costs nothing until a sample comes that is not 0.
    asleep: bool,
    /// Such a sample came since the last tick.
    heard: bool,
}

impl Insert {
    /// `fx` comes in on this sample.
    fn new(mut fx: Box<AdmittedEffects>) -> Self {
        fx.chain.take_over();
        let faults = fx.chain.faults();
        Insert {
            fx,
            level: Param::new(1.0),
            ending: false,
            faults,
            open: None,
        }
    }

    /// Empty again, and waiting for sound.
    fn sleep(&mut self) {
        self.fx.chain.reset();
        self.level.set(1.0);
        self.ending = false;
        if let Some(open) = &mut self.open {
            *open = Open {
                asleep: true,
                heard: false,
            };
        }
    }

    /// [`Self::run`] on an output.
    fn run_open(
        &mut self,
        planar: &mut [f32],
        stride: usize,
        len: usize,
        gain: &mut [f32],
        shapes: &mut Shapes,
    ) {
        let rate = u64::from(self.fx.rate);
        let channels = self.fx.chain.channels();
        let mut at = 0;
        while at < len {
            let part = planar.get_mut(at..).unwrap_or_default();
            let n = self.fx.chain.frames_to_tick().min(len - at);
            let asleep = self.open.is_some_and(|o| o.asleep);
            let ahead = if asleep { len - at } else { n };
            let sound = first_sound(part, stride, channels, ahead);
            if asleep {
                let Some(first) = sound else { return };
                // From this frame on, as a chain just made.
                self.open = Some(Open {
                    asleep: false,
                    heard: true,
                });
                at += first;
                continue;
            }
            if let Some(open) = self.open.as_mut().filter(|_| sound.is_some()) {
                open.heard = true;
            }
            self.play(part, stride, n, gain, shapes);
            at += n;
            if self.fx.chain.frames_to_tick() != crate::effects::TICK_FRAMES {
                continue;
            }
            if let Some(open) = self.open.as_mut().filter(|o| o.heard) {
                open.heard = false;
                self.fx.chain.resume_input();
                if std::mem::take(&mut self.ending) {
                    let back = super::dezip_frames(self.fx.rate);
                    self.level.ramp_to(1.0, back, Curve::Linear);
                }
                continue;
            }
            self.fx.chain.end_input();
            if self.fx.chain.is_quiet() {
                self.sleep();
            } else {
                self.limit_tail(rate);
            }
        }
    }

    /// `n` frames through the chain and its level.
    fn play(
        &mut self,
        part: &mut [f32],
        stride: usize,
        n: usize,
        gain: &mut [f32],
        shapes: &mut Shapes,
    ) {
        self.fx.chain.process(part, stride, n);
        if self.level.steady() != Some(1.0)
            && let Some(gain) = gain.get_mut(..n)
        {
            self.level.fill(gain, shapes);
            for c in part.chunks_mut(stride) {
                c.iter_mut().zip(gain.iter()).for_each(|(x, g)| *x *= g);
            }
        }
    }

    /// Starts to fade a tail that has sounded for nearly as long as one may.
    fn limit_tail(&mut self, rate: u64) {
        let last = u64::from(MAX_TAIL_SECONDS).saturating_sub(TAIL_FADE_SECONDS) * rate;
        if !self.ending && self.fx.chain.tail_frames() >= last {
            self.ending = true;
            let fade = (TAIL_FADE_SECONDS * rate / 2).max(1);
            self.level.ramp_to(0.0, fade, Curve::Linear);
        }
    }

    /// Runs `len` frames of `planar`, the sound going into it over from frame `end` on. Returns the
    /// frame from which the tail is over (looked at on the chain's ticks only, so that no block
    /// size moves it) and stops there, the frames after it being silence. In a crossfade
    /// (`fading`) it is not asked and runs on. A panic is an `Err`: the frames it did not get
    /// to are still dry.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        planar: &mut [f32],
        stride: usize,
        len: usize,
        end: Option<usize>,
        fading: bool,
        gain: &mut [f32],
        shapes: &mut Shapes,
    ) -> Result<Option<usize>, ()> {
        catch_unwind(AssertUnwindSafe(|| {
            self.run_unguarded(planar, stride, len, end, fading, gain, shapes)
        }))
        .map_err(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_unguarded(
        &mut self,
        planar: &mut [f32],
        stride: usize,
        len: usize,
        end: Option<usize>,
        fading: bool,
        gain: &mut [f32],
        shapes: &mut Shapes,
    ) -> Option<usize> {
        if self.open.is_some() {
            self.run_open(planar, stride, len, gain, shapes);
            return None;
        }
        let rate = u64::from(self.fx.rate);
        let mut at = 0;
        while at < len {
            let over = end.is_some_and(|e| at >= e);
            let n = match end {
                Some(e) if !over => len.min(e) - at,
                Some(_) => self.fx.chain.frames_to_tick().min(len - at),
                None => len - at,
            };
            if over {
                self.fx.chain.end_input();
            }
            let part = planar.get_mut(at..).unwrap_or_default();
            self.play(part, stride, n, gain, shapes);
            at += n;
            if over && self.fx.chain.frames_to_tick() == crate::effects::TICK_FRAMES {
                if !fading && self.fx.chain.is_quiet() {
                    return Some(at);
                }
                self.limit_tail(rate);
            }
        }
        None
    }

    fn faulted(&self) -> bool {
        self.fx.chain.faults() != self.faults
    }
}

/// The first of `n` frames of `planar` where a channel is not silent.
fn first_sound(planar: &[f32], stride: usize, channels: usize, n: usize) -> Option<usize> {
    let loud = |c: &[f32]| c.iter().take(n).position(|x| *x != 0.0);
    planar.chunks(stride).take(channels).filter_map(loud).min()
}

/// The effects of one voice slot, or of one output. Without any, [`Inserts::active`] is all that a render asks.
pub(super) struct Inserts {
    now: Option<Insert>,
    /// Crossfaded out of into `now` (either may be none: dry), `done` of `len` frames so far;
    /// `len` 0 when there is no crossfade.
    old: Option<Insert>,
    done: u64,
    len: u64,
    /// A replacement that came during the crossfade.
    next: Option<Option<Box<AdmittedEffects>>>,
    /// Nothing sounds in them any more though the voice goes on: it is paused.
    pub(super) idle: bool,
    /// They are on an output ([`Open`]).
    open: bool,
}

impl Inserts {
    /// Those of an output.
    pub(super) const fn of_output() -> Self {
        let mut inserts = Self::new();
        inserts.open = true;
        inserts
    }

    /// Whether nothing sounds in the effects of an output, so that they need not run while
    /// nothing comes.
    pub(super) fn rests(&self) -> bool {
        self.len == 0
            && self
                .now
                .as_ref()
                .is_none_or(|i| i.open.is_some_and(|o| o.asleep))
    }

    pub(super) fn sleep(&mut self) {
        if let Some(now) = &mut self.now {
            now.sleep();
        }
    }

    /// Those of an output are empty at once, on what was last sent for them.
    pub(super) fn cut(&mut self, outbox: &mut Outbox) {
        if let Some(old) = self.old.take() {
            outbox.give_back_effects(old.fx);
        }
        (self.done, self.len) = (0, 0);
        if let Some(next) = self.next.take() {
            if let Some(now) = self.now.take() {
                outbox.give_back_effects(now.fx);
            }
            self.now = next.map(|fx| self.insert(fx));
        }
        if let Some(now) = &mut self.now {
            now.sleep();
        }
    }

    fn insert(&self, fx: Box<AdmittedEffects>) -> Insert {
        let mut insert = Insert::new(fx);
        insert.open = self.open.then_some(Open {
            asleep: false,
            heard: false,
        });
        insert
    }

    pub(super) const fn new() -> Self {
        Inserts {
            open: false,
            now: None,
            old: None,
            done: 0,
            len: 0,
            next: None,
            idle: false,
        }
    }

    /// Whether the voice's sound goes through here: an effect chain, or a crossfade from or to one.
    pub(super) fn active(&self) -> bool {
        self.now.is_some() || self.len > 0
    }

    /// What they take of the budget once a crossfade is over.
    pub(super) fn cost(&self) -> u64 {
        match &self.next {
            Some(next) => next.as_ref().map_or(0, |fx| fx.cost),
            None => self.now.as_ref().map_or(0, |i| i.fx.cost),
        }
    }

    /// Hands everything back.
    pub(super) fn clear(&mut self, outbox: &mut Outbox) {
        for i in [self.now.take(), self.old.take()].into_iter().flatten() {
            outbox.give_back_effects(i.fx);
        }
        if let Some(fx) = self.next.take().flatten() {
            outbox.give_back_effects(fx);
        }
        (self.done, self.len, self.idle) = (0, 0, false);
    }

    /// Puts `fx` in place of what is there: at once where nothing of the voice is heard (`silent`),
    /// else over `fade` frames. False when it was not made for this voice: it then plays dry.
    pub(super) fn replace(
        &mut self,
        fx: Option<Box<AdmittedEffects>>,
        channels: usize,
        silent: bool,
        fade: u64,
        outbox: &mut Outbox,
    ) -> bool {
        let fits = fx
            .as_ref()
            .is_none_or(|fx| fx.fits(channels, &outbox.shared));
        let fx = if fits {
            fx
        } else {
            if let Some(fx) = fx {
                outbox.give_back_effects(fx);
            }
            None
        };
        if silent {
            let idle = self.idle;
            self.clear(outbox);
            self.now = fx.map(|fx| self.insert(fx));
            if let Some(now) = self.now.as_mut().filter(|i| i.open.is_some()) {
                now.sleep();
            }
            self.idle = idle;
        } else if self.len > 0 {
            if let Some(Some(waited)) = self.next.replace(fx) {
                outbox.give_back_effects(waited);
            }
        } else {
            self.begin(fx, fade);
        }
        fits
    }

    /// Starts the crossfade to `fx`, on a voice that sounds. None is under way.
    fn begin(&mut self, fx: Option<Box<AdmittedEffects>>, fade: u64) {
        self.old = self.now.take();
        self.now = fx.map(|mut fx| {
            fx.chain.begin_softly();
            self.insert(fx)
        });
        self.done = 0;
        self.len = if self.now.is_some() || self.old.is_some() {
            fade
        } else {
            0
        };
    }

    /// The voice is over and only rings: a chain waiting to come in would have nothing to play.
    pub(super) fn ring(&mut self, outbox: &mut Outbox) {
        if let Some(fx) = self.next.take_if(|n| n.is_some()).flatten() {
            outbox.give_back_effects(fx);
        }
    }

    /// The chain commands act on: the latest one sent.
    fn latest(&mut self) -> Option<&mut Chain> {
        match &mut self.next {
            Some(next) => next.as_mut().map(|fx| &mut fx.chain),
            None => self.now.as_mut().map(|i| &mut i.fx.chain),
        }
    }

    /// `fresh`: nothing of the voice has been heard through them, so the values hold at once.
    pub(super) fn set(&mut self, values: &[EffectParam], fresh: bool) {
        let Some(chain) = self.latest() else { return };
        for v in values {
            chain.set(usize::from(v.effect), usize::from(v.param), v.value);
        }
        if fresh {
            chain.reset();
            chain.take_over();
        }
    }

    pub(super) fn set_on(&mut self, effect: u8, on: bool, fresh: bool) {
        let Some(chain) = self.latest() else { return };
        chain.set_on(usize::from(effect), on);
        if fresh {
            chain.reset();
            chain.take_over();
        }
    }

    #[cfg(test)]
    pub(super) fn sabotage(&mut self, how: crate::effects::Sabotage) {
        if let Some(chain) = self.latest() {
            chain.sabotage(how);
        }
    }

    /// The voice plays on after a pause: over what still rings, or, when that had died away, as new.
    pub(super) fn resume(&mut self, dezip: u64) {
        let idle = std::mem::take(&mut self.idle);
        for i in [&mut self.now, &mut self.old].into_iter().flatten() {
            i.ending = false;
            if idle {
                i.fx.chain.reset();
                i.level.set(1.0);
            } else {
                i.fx.chain.resume_input();
                if i.level.steady() != Some(1.0) {
                    i.level.ramp_to(1.0, dezip, Curve::Linear);
                }
            }
        }
    }

    /// Runs `len` frames through the effects in place. From frame `end` on the voice brings no more
    /// sound (its frames there are silence). Returns the frame from which nothing sounds any
    /// more, and whether effects faulted: those are out, or fade out over `fade` frames.
    pub(super) fn run(
        &mut self,
        s: Sound<'_>,
        len: usize,
        end: Option<usize>,
        fade: u64,
        outbox: &mut Outbox,
    ) -> (Option<usize>, bool) {
        let mut faulted = false;
        let mut at = 0;
        // A crossfade ends on its own frame, wherever the segment ends: what waits for it follows.
        while at < len {
            let left = usize::try_from(self.len.saturating_sub(self.done)).unwrap_or(usize::MAX);
            let n = if left == 0 {
                len - at
            } else {
                left.min(len - at)
            };
            let part = Sound {
                planar: s.planar.get_mut(at..).unwrap_or_default(),
                twin: &mut *s.twin,
                gain: &mut *s.gain,
                shapes: &mut *s.shapes,
                ..s
            };
            // Beyond this part there is none yet.
            let end = end.map(|e| e.saturating_sub(at)).filter(|&e| e <= n);
            let (over, bad) = if left == 0 {
                self.run_now(part, n, end, false, outbox)
            } else {
                self.run_crossfade(part, n, end, fade, outbox)
            };
            faulted |= bad;
            // The chain silenced what was not a number, so it can still be faded out of.
            if self.now.as_ref().is_some_and(Insert::faulted) {
                if let Some(old) = self.old.take() {
                    outbox.give_back_effects(old.fx);
                }
                self.begin(None, fade);
                faulted = true;
            }
            if let Some(over) = over {
                return (Some(at + over), faulted);
            }
            at += n;
        }
        (None, faulted)
    }

    /// `n` frames through `now`, or dry. The flag: it panicked, and is out.
    fn run_now(
        &mut self,
        s: Sound<'_>,
        n: usize,
        end: Option<usize>,
        fading: bool,
        outbox: &mut Outbox,
    ) -> (Option<usize>, bool) {
        let Some(mut now) = self.now.take() else {
            return (end, false);
        };
        if let Ok(over) = now.run(s.planar, s.stride, n, end, fading, s.gain, s.shapes) {
            self.now = Some(now);
            return (over, false);
        }
        outbox.give_back_effects(now.fx);
        // It may have left some of its tail there.
        let silent = end.unwrap_or(n);
        for c in s.planar.chunks_mut(s.stride).take(s.channels) {
            c.get_mut(silent..n).unwrap_or_default().fill(0.0);
        }
        (end, true)
    }

    /// `n` frames, at most what is left of the crossfade from `old` to `now`.
    fn run_crossfade(
        &mut self,
        s: Sound<'_>,
        n: usize,
        end: Option<usize>,
        fade: u64,
        outbox: &mut Outbox,
    ) -> (Option<usize>, bool) {
        let Sound {
            planar,
            stride,
            channels,
            twin,
            gain,
            shapes,
        } = s;
        let (from, to) = (planar.chunks(stride), twin.chunks_mut(stride));
        for (from, to) in from.zip(to).take(channels) {
            if let (Some(from), Some(to)) = (from.get(..n), to.get_mut(..n)) {
                to.copy_from_slice(from);
            }
        }
        let mut faulted = false;
        if let Some(mut old) = self.old.take() {
            if old.run(twin, stride, n, end, true, gain, shapes).is_ok() {
                self.old = Some(old);
            } else {
                outbox.give_back_effects(old.fx);
                faulted = true;
            }
        }
        let now = Sound {
            planar: &mut *planar,
            stride,
            channels,
            twin: &mut *twin,
            gain,
            shapes,
        };
        let (_, bad) = self.run_now(now, n, end, true, outbox);
        faulted |= bad;
        let pairs = planar.chunks_mut(stride).zip(twin.chunks(stride));
        for (new, old) in pairs.take(channels) {
            for (j, (new, old)) in new.iter_mut().zip(old).take(n).enumerate() {
                let g = (self.done + j as u64 + 1) as f32 / self.len as f32;
                *new = old + (*new - old) * g;
            }
        }
        self.done += n as u64;
        if self.done < self.len {
            return (None, faulted);
        }
        self.len = 0;
        if let Some(old) = self.old.take() {
            outbox.give_back_effects(old.fx);
        }
        if end.is_some() {
            self.ring(outbox);
        }
        if let Some(next) = self.next.take() {
            self.begin(next, fade);
        }
        // A tail with no effects left is over here; one with some says so in its next frames.
        let over = end.filter(|_| !self.active()).map(|_| n);
        (over, faulted)
    }
}
